//! Deadline and ownership for the crash-safe shutdown coordinator.
//!
//! The event-loop coordinator owns ExitAttempt. Workers can report results but
//! must never receive the attempt, profile lock, or a clean-publication permit.

use std::{
    sync::{mpsc, Condvar, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const EXIT_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExitFailure {
    WrongSession,
    IngressClosed,
    Timeout,
    Checkpoint,
    Shutdown,
    WorkerLost,
    Marker,
}

#[derive(Default)]
struct IngressState {
    closed: bool,
    active: usize,
}

pub(crate) struct ExitFence {
    session: Uuid,
    ingress: Mutex<IngressState>,
    drained: Condvar,
}

pub(crate) struct IngressPermit<'a> {
    fence: &'a ExitFence,
}

/// Remains owned by the caller which holds the profile's armed marker token.
pub(crate) struct ExitAttempt<'a> {
    fence: &'a ExitFence,
    deadline: Instant,
}

/// Ingress is closed and all admitted mutations have finished. This hands
/// off checkpoint work only. Clean publication remains coordinator-owned.
pub(crate) struct DrainedIngress {
    session: Uuid,
    deadline: Instant,
}

impl DrainedIngress {
    pub(crate) fn check_deadline(&self) -> Result<(), ExitFailure> {
        remaining(self.deadline, Instant::now()).map(|_| ())
    }
}

/// Private result from the worker which drains the serialized checkpoint
/// writer and completes required shutdown work. A no-op is successful only
/// when the previous authoritative pair is already verified durable.
pub(crate) struct ExitWork {
    pub(crate) session: Uuid,
    pub(crate) checkpoint_committed: bool,
    pub(crate) shutdown_complete: bool,
}

impl ExitFence {
    pub(crate) fn new(session: Uuid) -> Self {
        Self {
            session,
            ingress: Mutex::default(),
            drained: Condvar::new(),
        }
    }

    pub(crate) fn try_enter(&self) -> Result<IngressPermit<'_>, ExitFailure> {
        let mut state = self
            .ingress
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        if state.closed {
            return Err(ExitFailure::IngressClosed);
        }
        state.active += 1;
        Ok(IngressPermit { fence: self })
    }

    pub(crate) fn begin(&self, session: Uuid) -> Result<ExitAttempt<'_>, ExitFailure> {
        self.begin_at(session, Instant::now())
    }

    pub(crate) fn begin_current(&self) -> Result<ExitAttempt<'_>, ExitFailure> {
        self.begin(self.session)
    }

    pub(crate) fn owns_drain(&self, drained: &DrainedIngress) -> bool {
        self.session == drained.session
    }

    fn begin_at(&self, session: Uuid, started: Instant) -> Result<ExitAttempt<'_>, ExitFailure> {
        if session != self.session {
            return Err(ExitFailure::WrongSession);
        }
        let mut state = self
            .ingress
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        if state.closed {
            return Err(ExitFailure::IngressClosed);
        }
        state.closed = true;
        Ok(ExitAttempt {
            fence: self,
            deadline: started + EXIT_BUDGET,
        })
    }
}

impl Drop for IngressPermit<'_> {
    fn drop(&mut self) {
        let mut state = self
            .fence
            .ingress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.active -= 1;
        if state.active == 0 {
            self.fence.drained.notify_all();
        }
    }
}

fn remaining(deadline: Instant, now: Instant) -> Result<Duration, ExitFailure> {
    deadline
        .checked_duration_since(now)
        .filter(|value| !value.is_zero())
        .ok_or(ExitFailure::Timeout)
}

impl ExitAttempt<'_> {
    fn wait_for_ingress(&self) -> Result<(), ExitFailure> {
        let mut state = self
            .fence
            .ingress
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        loop {
            let budget = remaining(self.deadline, Instant::now())?;
            if state.active == 0 {
                return Ok(());
            }
            state = self
                .fence
                .drained
                .wait_timeout(state, budget)
                .map_err(|_| ExitFailure::IngressClosed)?
                .0;
        }
    }

    pub(crate) fn drain_for_checkpoint(self) -> Result<DrainedIngress, ExitFailure> {
        self.wait_for_ingress()?;
        Ok(DrainedIngress {
            session: self.fence.session,
            deadline: self.deadline,
        })
    }

    pub(crate) fn coordinate(
        self,
        start_work: impl FnOnce() -> Result<mpsc::Receiver<ExitWork>, ExitFailure>,
        publisher: impl FnOnce(Uuid, Instant) -> Result<(), ExitFailure>,
    ) -> Result<(), ExitFailure> {
        self.wait_for_ingress()?;
        remaining(self.deadline, Instant::now())?;
        // start_work only dispatches the worker and returns its receiver.
        self.finish(start_work()?, publisher)
    }

    fn finish(
        self,
        result: mpsc::Receiver<ExitWork>,
        publisher: impl FnOnce(Uuid, Instant) -> Result<(), ExitFailure>,
    ) -> Result<(), ExitFailure> {
        let budget = remaining(self.deadline, Instant::now())?;
        let work = result.recv_timeout(budget).map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => ExitFailure::Timeout,
            mpsc::RecvTimeoutError::Disconnected => ExitFailure::WorkerLost,
        })?;
        self.finish_at(work, Instant::now(), publisher)
    }

    // The publisher is only available on the coordinator side. Its contract
    // requires atomic publication with a cutoff: success is durably visible
    // before deadline, and expiry/failure cannot publish clean afterward.
    // The existing synchronous marker writer is not a bounded publisher.
    fn finish_at(
        self,
        work: ExitWork,
        now: Instant,
        publisher: impl FnOnce(Uuid, Instant) -> Result<(), ExitFailure>,
    ) -> Result<(), ExitFailure> {
        remaining(self.deadline, now)?;
        if work.session != self.fence.session {
            return Err(ExitFailure::WrongSession);
        }
        {
            let state = self
                .fence
                .ingress
                .lock()
                .map_err(|_| ExitFailure::IngressClosed)?;
            if state.active != 0 {
                return Err(ExitFailure::IngressClosed);
            }
        }
        if !work.checkpoint_committed {
            return Err(ExitFailure::Checkpoint);
        }
        if !work.shutdown_complete {
            return Err(ExitFailure::Shutdown);
        }
        publisher(work.session, self.deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(session: Uuid) -> ExitWork {
        ExitWork {
            session,
            checkpoint_committed: true,
            shutdown_complete: true,
        }
    }

    #[test]
    fn ingress_cannot_enter_after_fence_and_existing_work_must_drain() {
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let active = fence.try_enter().unwrap();
        let now = Instant::now();
        let exit = fence.begin_at(session, now).unwrap();
        assert!(matches!(fence.try_enter(), Err(ExitFailure::IngressClosed)));
        assert_eq!(
            exit.finish_at(work(session), now, |_, _| panic!("active ingress")),
            Err(ExitFailure::IngressClosed)
        );
        drop(active);
        assert!(matches!(
            fence.begin(session),
            Err(ExitFailure::IngressClosed)
        ));
        assert!(fence.try_enter().is_err());
    }

    #[test]
    fn timeout_and_late_worker_never_receive_clean_authority() {
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let now = Instant::now();
        let exit = fence.begin_at(session, now).unwrap();
        let (send, receive) = mpsc::channel();
        // Expired before reading even a successful late result.
        send.send(work(session)).unwrap();
        let expired = ExitAttempt {
            deadline: now,
            ..exit
        };
        assert_eq!(
            expired.finish(receive, |_, _| panic!("late publication")),
            Err(ExitFailure::Timeout)
        );

        let fence = ExitFence::new(session);
        let exit = fence.begin_at(session, now).unwrap();
        assert_eq!(
            exit.finish_at(work(session), now + EXIT_BUDGET, |_, _| panic!(
                "cutoff is exclusive"
            )),
            Err(ExitFailure::Timeout)
        );
    }

    #[test]
    fn expired_ingress_drain_never_dispatches_checkpoint_work() {
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let _active = fence.try_enter().unwrap();
        let now = Instant::now();
        let exit = fence.begin_at(session, now).unwrap();
        let expired = ExitAttempt {
            deadline: now,
            ..exit
        };
        assert_eq!(
            expired.coordinate(
                || panic!("worker dispatched after timeout"),
                |_, _| panic!("clean")
            ),
            Err(ExitFailure::Timeout)
        );
    }

    #[test]
    fn stale_worker_checkpoint_failure_and_shutdown_failure_cannot_clean() {
        let session = Uuid::new_v4();
        let other = Uuid::new_v4();
        let now = Instant::now();
        for (result, expected) in [
            (work(other), ExitFailure::WrongSession),
            (
                ExitWork {
                    checkpoint_committed: false,
                    ..work(session)
                },
                ExitFailure::Checkpoint,
            ),
            (
                ExitWork {
                    shutdown_complete: false,
                    ..work(session)
                },
                ExitFailure::Shutdown,
            ),
        ] {
            let fence = ExitFence::new(session);
            let exit = fence.begin_at(session, now).unwrap();
            assert_eq!(
                exit.finish_at(result, now, |_, _| panic!("failed work cannot clean")),
                Err(expected)
            );
        }
    }

    #[test]
    fn successful_worker_grants_current_owner_the_original_deadline() {
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let now = Instant::now();
        let exit = fence.begin_at(session, now).unwrap();
        assert_eq!(
            exit.finish_at(
                work(session),
                now + Duration::from_secs(4),
                |owner, deadline| {
                    assert_eq!(owner, session);
                    assert_eq!(deadline, now + EXIT_BUDGET);
                    Err(ExitFailure::Marker)
                }
            ),
            Err(ExitFailure::Marker)
        );
    }
}
