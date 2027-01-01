//! Scheduling for the desktop artist and album lists. The worker polls every two seconds.
use std::time::{Duration, Instant};

pub(super) const POLL: Duration = Duration::from_secs(2);
const BULK_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct RefreshSchedule {
    dirty_polls: u8,
    next_allowed: Option<Instant>,
    previous_failure: bool,
}

impl RefreshSchedule {
    pub(super) fn due(&mut self, now: Instant, dirty: bool, starting_playback: bool) -> bool {
        if !dirty {
            self.dirty_polls = 0;
            self.previous_failure = false;
            return false;
        }
        self.dirty_polls = self.dirty_polls.saturating_add(1);
        self.dirty_polls >= 2 && !starting_playback && self.next_allowed.is_none_or(|at| now >= at)
    }

    pub(super) fn finished(&mut self, now: Instant, failed: bool) {
        // Another writer can invalidate the worker's SQLite snapshot. Give
        // the first failed refresh one retry after two more dirty polls.
        // Continued failures and successful bulk updates keep the usual limit.
        let retry = failed && !self.previous_failure;
        self.dirty_polls = 0;
        self.next_allowed = (!retry).then_some(now + BULK_INTERVAL);
        self.previous_failure = failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_rebuild_can_retry_after_two_dirty_polls() {
        let mut schedule = RefreshSchedule::default();
        let start = Instant::now();
        assert!(!schedule.due(start, true, false));
        assert!(schedule.due(start + POLL, true, false));
        schedule.finished(start + POLL, true);
        assert!(!schedule.due(start + POLL * 2, true, false));
        assert!(schedule.due(start + POLL * 3, true, false));
    }

    #[test]
    fn successful_and_repeated_failed_attempts_keep_the_bulk_interval() {
        for outcomes in [[true, true], [true, false], [false, false]] {
            let mut schedule = RefreshSchedule::default();
            let start = Instant::now();
            schedule.finished(start, outcomes[0]);
            let second = start + BULK_INTERVAL;
            schedule.finished(second, outcomes[1]);
            for i in 1..10 {
                assert!(!schedule.due(second + POLL * i, true, false));
            }
            assert!(schedule.due(second + BULK_INTERVAL, true, false));
        }
    }

    #[test]
    fn publishing_a_new_list_rearms_one_short_retry() {
        let mut schedule = RefreshSchedule::default();
        let start = Instant::now();
        schedule.finished(start, true);
        schedule.finished(start + POLL * 2, false);
        let next = start + POLL * 2 + BULK_INTERVAL;
        schedule.finished(next, true);
        assert!(!schedule.due(next + POLL, true, false));
        assert!(schedule.due(next + POLL * 2, true, false));
    }

    #[test]
    fn retry_remains_debounced_and_yields_to_playback_startup() {
        let mut schedule = RefreshSchedule::default();
        let start = Instant::now();
        schedule.finished(start, true);
        assert!(!schedule.due(start + POLL, true, false));
        assert!(!schedule.due(start + POLL * 2, false, false));
        assert!(!schedule.due(start + POLL * 3, true, false));
        assert!(!schedule.due(start + POLL * 4, true, true));
        assert!(schedule.due(start + POLL * 5, true, false));
    }
}
