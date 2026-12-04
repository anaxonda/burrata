//! Deadline and ownership for the crash-safe shutdown coordinator.
//!
//! The event-loop coordinator owns ExitAttempt. Workers can report results but
//! must never receive the attempt, profile lock, or a clean-publication permit.

use std::{
    sync::{mpsc, Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(crate) const EXIT_BUDGET: Duration = Duration::from_secs(5);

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
    restore_owner: Option<Uuid>,
}

#[derive(Default)]
struct Ingress {
    state: Mutex<IngressState>,
    drained: Condvar,
}

#[derive(Clone)]
pub(crate) struct ExitFence {
    session: Uuid,
    ingress: Arc<Ingress>,
}

#[derive(Default)]
pub(crate) enum ExitRequestGate {
    #[default]
    Idle,
    Waiting,
    Ready(i32),
    Released,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExitRequest {
    Begin,
    Wait,
    Allow,
}

impl ExitRequestGate {
    pub(crate) fn request(&mut self, code: Option<i32>) -> ExitRequest {
        match *self {
            Self::Idle => {
                *self = Self::Waiting;
                ExitRequest::Begin
            }
            Self::Ready(expected) if code == Some(expected) => {
                *self = Self::Released;
                ExitRequest::Allow
            }
            _ => ExitRequest::Wait,
        }
    }

    pub(crate) fn ready(&mut self, code: i32) {
        if matches!(self, Self::Waiting) {
            *self = Self::Ready(code);
        }
    }
}

pub(crate) struct IngressPermit<'a> {
    fence: &'a ExitFence,
}

/// Reversible pre-grant Restore closure. After adoption, dropping the
/// predecessor's Restore job cannot reopen playback ingress.
pub(crate) struct QuiescedRestoreIngress {
    fence: ExitFence,
    owner: Uuid,
}

impl QuiescedRestoreIngress {
    pub(crate) fn wait(&self, deadline: Instant) -> Result<(), ExitFailure> {
        self.fence.wait_for_ingress(deadline, Some(self.owner))
    }

    pub(crate) fn adopt(self) -> Result<ExitAttempt, ExitFailure> {
        let fence = self.fence.clone();
        {
            let mut state = fence
                .ingress
                .state
                .lock()
                .map_err(|_| ExitFailure::IngressClosed)?;
            if state.restore_owner != Some(self.owner) || !state.closed || state.active != 0 {
                return Err(ExitFailure::IngressClosed);
            }
            state.restore_owner = None;
        }
        Ok(ExitAttempt {
            fence,
            witness_attempt: None,
            deadline: Instant::now() + EXIT_BUDGET,
        })
    }
}

impl Drop for QuiescedRestoreIngress {
    fn drop(&mut self) {
        let mut state = self
            .fence
            .ingress
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.restore_owner == Some(self.owner) {
            state.restore_owner = None;
            state.closed = false;
            self.fence.ingress.drained.notify_all();
        }
    }
}

/// Remains owned by the caller which holds the profile's armed marker token.
pub(crate) struct ExitAttempt {
    fence: ExitFence,
    witness_attempt: Option<Uuid>,
    deadline: Instant,
}

/// Ingress is closed and all admitted mutations have finished. This hands
/// off checkpoint work only. Clean publication remains coordinator-owned.
pub(crate) struct DrainedIngress {
    session: Uuid,
    witness_attempt: Option<Uuid>,
    deadline: Instant,
}

impl DrainedIngress {
    pub(crate) fn session(&self) -> Uuid {
        self.session
    }

    pub(crate) fn witness_attempt(&self) -> Option<Uuid> {
        self.witness_attempt
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(crate) fn check_deadline(&self) -> Result<(), ExitFailure> {
        remaining(self.deadline, Instant::now()).map(|_| ())
    }
}

/// Private result from the worker which drains the serialized checkpoint
/// writer and completes required shutdown work. A no-op is successful only
/// when the previous authoritative pair is already verified durable.
pub(crate) struct ExitWork {
    pub(crate) session: Uuid,
    pub(crate) witness_attempt: Option<Uuid>,
    pub(crate) checkpoint_committed: bool,
    pub(crate) shutdown_complete: bool,
    pub(crate) prepared_digest: Option<[u8; 32]>,
}

impl ExitFence {
    pub(crate) fn new(session: Uuid) -> Self {
        Self {
            session,
            ingress: Arc::default(),
        }
    }

    pub(crate) fn try_enter(&self) -> Result<IngressPermit<'_>, ExitFailure> {
        let mut state = self
            .ingress
            .state
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        if state.closed {
            return Err(ExitFailure::IngressClosed);
        }
        state.active += 1;
        Ok(IngressPermit { fence: self })
    }

    pub(crate) fn quiesce_restore(
        &self,
        owner: Uuid,
    ) -> Result<QuiescedRestoreIngress, ExitFailure> {
        let mut state = self
            .ingress
            .state
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        if owner.is_nil() || state.closed {
            return Err(ExitFailure::IngressClosed);
        }
        state.closed = true;
        state.restore_owner = Some(owner);
        Ok(QuiescedRestoreIngress {
            fence: self.clone(),
            owner,
        })
    }

    fn wait_for_ingress(&self, deadline: Instant, owner: Option<Uuid>) -> Result<(), ExitFailure> {
        let mut state = self
            .ingress
            .state
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        loop {
            let budget = remaining(deadline, Instant::now())?;
            if !state.closed || state.restore_owner != owner {
                return Err(ExitFailure::IngressClosed);
            }
            if state.active == 0 {
                return Ok(());
            }
            state = self
                .ingress
                .drained
                .wait_timeout(state, budget)
                .map_err(|_| ExitFailure::IngressClosed)?
                .0;
        }
    }

    pub(crate) fn begin(&self, session: Uuid) -> Result<ExitAttempt, ExitFailure> {
        self.begin_at(session, Instant::now())
    }

    pub(crate) fn begin_current(&self) -> Result<ExitAttempt, ExitFailure> {
        self.begin(self.session)
    }

    pub(crate) fn owns_drain(&self, drained: &DrainedIngress) -> bool {
        self.session == drained.session
    }

    fn begin_at(&self, session: Uuid, started: Instant) -> Result<ExitAttempt, ExitFailure> {
        if session != self.session {
            return Err(ExitFailure::WrongSession);
        }
        let mut state = self
            .ingress
            .state
            .lock()
            .map_err(|_| ExitFailure::IngressClosed)?;
        if state.closed {
            return Err(ExitFailure::IngressClosed);
        }
        state.closed = true;
        Ok(ExitAttempt {
            fence: self.clone(),
            witness_attempt: None,
            deadline: started + EXIT_BUDGET,
        })
    }
}

impl Drop for IngressPermit<'_> {
    fn drop(&mut self) {
        let mut state = self
            .fence
            .ingress
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.active -= 1;
        if state.active == 0 {
            self.fence.ingress.drained.notify_all();
        }
    }
}

fn remaining(deadline: Instant, now: Instant) -> Result<Duration, ExitFailure> {
    deadline
        .checked_duration_since(now)
        .filter(|value| !value.is_zero())
        .ok_or(ExitFailure::Timeout)
}

impl ExitAttempt {
    pub(crate) fn bind_witness(
        &mut self,
        session: Uuid,
        attempt: Uuid,
        deadline: Instant,
    ) -> Result<(), ExitFailure> {
        if session != self.fence.session || attempt.is_nil() || self.witness_attempt.is_some() {
            return Err(ExitFailure::WrongSession);
        }
        let deadline = self.deadline.min(deadline);
        remaining(deadline, Instant::now())?;
        self.deadline = deadline;
        self.witness_attempt = Some(attempt);
        Ok(())
    }

    pub(crate) fn drain_for_checkpoint(self) -> Result<DrainedIngress, ExitFailure> {
        self.drained()
    }

    fn drained(&self) -> Result<DrainedIngress, ExitFailure> {
        self.fence.wait_for_ingress(self.deadline, None)?;
        Ok(DrainedIngress {
            session: self.fence.session,
            witness_attempt: self.witness_attempt,
            deadline: self.deadline,
        })
    }

    pub(crate) fn coordinate(
        self,
        start_work: impl FnOnce(DrainedIngress) -> Result<mpsc::Receiver<ExitWork>, ExitFailure>,
        publisher: impl FnOnce(Uuid, Instant, Option<[u8; 32]>) -> Result<(), ExitFailure>,
    ) -> Result<(), ExitFailure> {
        let drained = self.drained()?;
        drained.check_deadline()?;
        self.finish(start_work(drained)?, publisher)
    }

    fn finish(
        self,
        result: mpsc::Receiver<ExitWork>,
        publisher: impl FnOnce(Uuid, Instant, Option<[u8; 32]>) -> Result<(), ExitFailure>,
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
        publisher: impl FnOnce(Uuid, Instant, Option<[u8; 32]>) -> Result<(), ExitFailure>,
    ) -> Result<(), ExitFailure> {
        remaining(self.deadline, now)?;
        if work.session != self.fence.session || work.witness_attempt != self.witness_attempt {
            return Err(ExitFailure::WrongSession);
        }
        {
            let state = self
                .fence
                .ingress
                .state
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
        if self.witness_attempt.is_some() && work.prepared_digest.is_none() {
            return Err(ExitFailure::Marker);
        }
        publisher(work.session, self.deadline, work.prepared_digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(session: Uuid) -> ExitWork {
        ExitWork {
            session,
            witness_attempt: None,
            checkpoint_committed: true,
            shutdown_complete: true,
            prepared_digest: None,
        }
    }

    #[test]
    fn witness_binding_cannot_extend_or_repeat_and_late_worker_cannot_publish() {
        let session = Uuid::new_v4();
        let witness = Uuid::new_v4();
        let now = Instant::now();
        let fence = ExitFence::new(session);
        let mut exit = fence.begin_at(session, now).unwrap();
        let cutoff = now + EXIT_BUDGET / 2;
        exit.bind_witness(session, witness, cutoff).unwrap();
        assert_eq!(exit.deadline, cutoff);
        assert_eq!(
            exit.bind_witness(session, Uuid::new_v4(), now + EXIT_BUDGET),
            Err(ExitFailure::WrongSession)
        );
        assert_eq!(
            exit.finish_at(work(session), now, |_, _, _| panic!("unbound worker")),
            Err(ExitFailure::WrongSession)
        );
        let second_fence = ExitFence::new(session);
        let mut exit = second_fence.begin_at(session, now).unwrap();
        exit.bind_witness(session, witness, cutoff).unwrap();
        let bound = ExitWork {
            witness_attempt: Some(witness),
            ..work(session)
        };
        assert_eq!(
            exit.finish_at(bound, cutoff, |_, _, _| panic!("late worker")),
            Err(ExitFailure::Timeout)
        );
    }

    #[test]
    fn restore_quiescence_reopens_only_before_adoption() {
        let fence = ExitFence::new(Uuid::new_v4());
        let active = fence.try_enter().unwrap();
        let owner = Uuid::new_v4();
        let rejected = fence.quiesce_restore(owner).unwrap();
        assert!(fence.try_enter().is_err());
        assert!(rejected.adopt().is_err());
        assert!(fence.try_enter().is_ok());
        drop(active);

        let abandoned = fence.quiesce_restore(owner).unwrap();
        abandoned.wait(Instant::now() + EXIT_BUDGET).unwrap();
        drop(abandoned);
        assert!(fence.try_enter().is_ok());

        let held = fence.quiesce_restore(owner).unwrap();
        held.wait(Instant::now() + EXIT_BUDGET).unwrap();
        let attempt = held.adopt().unwrap();
        assert!(fence.try_enter().is_err());
        assert!(attempt.drain_for_checkpoint().is_ok());
        assert!(fence.try_enter().is_err());
    }

    #[test]
    fn repeated_exit_requests_wait_for_one_evaluated_release() {
        let mut gate = ExitRequestGate::default();
        assert_eq!(gate.request(None), ExitRequest::Begin);
        assert_eq!(gate.request(Some(0)), ExitRequest::Wait);
        assert_eq!(gate.request(None), ExitRequest::Wait);
        gate.ready(0);
        assert_eq!(gate.request(None), ExitRequest::Wait);
        assert_eq!(gate.request(Some(0)), ExitRequest::Allow);
        assert_eq!(gate.request(Some(0)), ExitRequest::Wait);
    }

    #[test]
    fn drained_worker_gets_session_and_reports_both_outcomes_before_publication() {
        let session = Uuid::new_v4();
        let fence = ExitFence::new(session);
        let attempt = fence.begin_current().unwrap();
        assert_eq!(
            attempt.coordinate(
                |drained| {
                    assert_eq!(drained.session(), session);
                    let (send, receive) = mpsc::channel();
                    send.send(work(session)).unwrap();
                    Ok(receive)
                },
                |observed, deadline, _| {
                    assert_eq!(observed, session);
                    assert!(Instant::now() < deadline);
                    Ok(())
                }
            ),
            Ok(())
        );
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
            exit.finish_at(work(session), now, |_, _, _| panic!("active ingress")),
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
            expired.finish(receive, |_, _, _| panic!("late publication")),
            Err(ExitFailure::Timeout)
        );

        let fence = ExitFence::new(session);
        let exit = fence.begin_at(session, now).unwrap();
        assert_eq!(
            exit.finish_at(work(session), now + EXIT_BUDGET, |_, _, _| panic!(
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
                |_| panic!("worker dispatched after timeout"),
                |_, _, _| panic!("clean")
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
                exit.finish_at(result, now, |_, _, _| panic!("failed work cannot clean")),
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
                |owner, deadline, _| {
                    assert_eq!(owner, session);
                    assert_eq!(deadline, now + EXIT_BUDGET);
                    Err(ExitFailure::Marker)
                }
            ),
            Err(ExitFailure::Marker)
        );
    }
}
