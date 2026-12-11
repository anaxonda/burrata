//! Per-machine estimate of how long a clean YouTube extraction takes, learned
//! from recent successes, so attempt budgets scale with the actual extractor
//! (one-file binaries under load take several seconds) instead of fixed caps.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

/// P90 assumed before any extraction has been measured.
pub const DEFAULT_P90: Duration = Duration::from_secs(8);
/// Number of recent successful extraction durations kept.
pub const WINDOW_LEN: usize = 20;
/// Smallest budget for one YouTube extraction attempt.
pub const MIN_ATTEMPT_CAP: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct DurationWindow(VecDeque<Duration>);

impl DurationWindow {
    pub fn record(&mut self, duration: Duration) {
        if self.0.len() == WINDOW_LEN {
            self.0.pop_front();
        }
        self.0.push_back(duration);
    }

    pub fn p90(&self) -> Duration {
        if self.0.is_empty() {
            return DEFAULT_P90;
        }
        let mut sorted: Vec<Duration> = self.0.iter().copied().collect();
        sorted.sort();
        let rank = (sorted.len() * 9).div_ceil(10).max(1);
        sorted[rank - 1]
    }
}

static WINDOW: Mutex<DurationWindow> = Mutex::new(DurationWindow(VecDeque::new()));

/// Record the duration of a successful YouTube extraction. Unit tests never
/// write the process-wide window, so parallel tests cannot change each
/// other's budgets.
pub fn record_success(duration: Duration) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut window) = WINDOW.lock() {
        window.record(duration);
    }
}

pub fn p90() -> Duration {
    #[cfg(test)]
    {
        return DEFAULT_P90;
    }
    #[cfg(not(test))]
    WINDOW
        .lock()
        .map(|window| window.p90())
        .unwrap_or(DEFAULT_P90)
}

/// Cap for one YouTube extraction attempt: `max(10 s, p90 * 1.5)`.
pub fn attempt_cap() -> Duration {
    cap_for(p90())
}

pub fn cap_for(p90: Duration) -> Duration {
    MIN_ATTEMPT_CAP.max(p90 * 3 / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_window_uses_the_default_and_a_ten_second_cap() {
        let window = DurationWindow::default();
        assert_eq!(window.p90(), Duration::from_secs(8));
        assert_eq!(cap_for(window.p90()), Duration::from_secs(12));
        assert_eq!(cap_for(Duration::from_secs(3)), MIN_ATTEMPT_CAP);
    }

    #[test]
    fn p90_tracks_recent_durations_and_forgets_old_ones() {
        let mut window = DurationWindow::default();
        for _ in 0..WINDOW_LEN {
            window.record(Duration::from_secs(4));
        }
        assert_eq!(window.p90(), Duration::from_secs(4));
        assert_eq!(cap_for(window.p90()), MIN_ATTEMPT_CAP);
        // Three slow outliers of twenty sit above the 90th percentile rank.
        for _ in 0..3 {
            window.record(Duration::from_secs(20));
        }
        assert_eq!(window.p90(), Duration::from_secs(20));
        assert_eq!(cap_for(window.p90()), Duration::from_secs(30));
        // Old samples fall out of the window.
        for _ in 0..WINDOW_LEN {
            window.record(Duration::from_secs(6));
        }
        assert_eq!(window.p90(), Duration::from_secs(6));
    }

    #[test]
    fn p90_of_ten_samples_is_the_ninth() {
        let mut window = DurationWindow::default();
        for seconds in 1..=10 {
            window.record(Duration::from_secs(seconds));
        }
        assert_eq!(window.p90(), Duration::from_secs(9));
    }
}
