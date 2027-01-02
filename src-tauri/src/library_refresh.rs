//! Scheduling for the desktop artist and album lists. The worker polls every two seconds.
use std::time::{Duration, Instant};

pub(super) const POLL: Duration = Duration::from_secs(2);
const BULK_INTERVAL: Duration = Duration::from_secs(20);
/// A database that stays busy is tried ever less often, down to this.
const LONGEST_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// While enrichment works through the playlists, its own changes alone do not
/// bring a rebuild more often than this. Anything else does, as always.
const ENRICHING_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct RefreshSchedule {
    dirty_polls: u8,
    next_allowed: Option<Instant>,
    previous_failure: bool,
    failures: u32,
    built: Option<Instant>,
}

impl RefreshSchedule {
    /// Whether a change that enrichment alone made, during its pass, waits.
    pub(super) fn waits(&self, now: Instant, only_enrichment: bool) -> bool {
        only_enrichment && self.built.is_some_and(|at| now < at + ENRICHING_INTERVAL)
    }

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
        if !failed {
            self.failures = 0;
            self.built = Some(now);
        }
        let interval = (BULK_INTERVAL * (1 << self.failures.min(4))).min(LONGEST_INTERVAL);
        if failed && !retry {
            self.failures = self.failures.saturating_add(1);
        }
        self.next_allowed = (!retry).then_some(now + interval);
        self.previous_failure = failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrichment_alone_rebuilds_at_most_every_five_minutes() {
        let mut schedule = RefreshSchedule::default();
        let start = Instant::now();
        assert!(!schedule.waits(start, true), "the first is not held back");
        schedule.finished(start, false);
        let minute = start + Duration::from_secs(60);
        assert!(schedule.waits(minute, true));
        // The user's change, or the end of the pass, is not held back.
        assert!(!schedule.waits(minute, false));
        assert!(!schedule.waits(start + ENRICHING_INTERVAL, true));
    }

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

    #[test]
    fn a_busy_database_is_tried_ever_less_often_until_it_settles() {
        let mut schedule = RefreshSchedule::default();
        let mut now = Instant::now();
        let mut attempts = 0;
        let end = now + Duration::from_secs(3600);
        while now < end {
            now += POLL;
            if schedule.due(now, true, false) {
                attempts += 1;
                schedule.finished(now, true);
            }
        }
        assert!(attempts <= 20, "{attempts} rebuild attempts in an hour");
        // One rebuild that works puts the usual pace back.
        for _ in 0..40 {
            now += POLL;
            schedule.due(now, false, false);
        }
        schedule.due(now + POLL, true, false);
        schedule.finished(now + POLL * 2, false);
        assert!(!schedule.due(now + POLL * 2 + BULK_INTERVAL - POLL, true, false));
        assert!(schedule.due(now + POLL * 2 + BULK_INTERVAL, true, false));
    }
}
