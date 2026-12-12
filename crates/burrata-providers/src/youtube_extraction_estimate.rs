//! Per-machine estimate of how long a clean YouTube extraction takes, learned
//! from recent successes and timeout lower bounds, so attempt budgets scale with the actual extractor
//! (one-file binaries under load take several seconds) instead of fixed caps.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

/// P90 assumed before any extraction has been measured.
pub const DEFAULT_P90: Duration = Duration::from_secs(8);
/// Number of recent extraction observations kept.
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

    // A deadline is a lower bound, not a fast completion. Short child
    // budgets must never train the estimator downward or evict slow runs.
    fn censored(&mut self, elapsed: Duration) {
        if elapsed >= self.p90() {
            self.record(elapsed.min(Duration::from_secs(30)));
        }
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

/// Lives inside the uncached extraction future. The parent timeout can
/// drop that future before the subprocess reports its own timeout.
pub(crate) struct Observation {
    started: tokio::time::Instant,
    deadline: tokio::time::Instant,
    cancel: tokio::sync::watch::Receiver<bool>,
    success: bool,
}

impl Observation {
    pub fn start(
        deadline: tokio::time::Instant,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        Self {
            started: tokio::time::Instant::now(),
            deadline,
            cancel,
            success: false,
        }
    }

    pub fn complete(&mut self) {
        self.success = true;
    }

    fn apply(&self, window: &mut DurationWindow) {
        if *self.cancel.borrow() {
            return;
        }
        if self.success {
            window.record(self.started.elapsed());
        } else if tokio::time::Instant::now() >= self.deadline {
            window.censored(self.deadline.saturating_duration_since(self.started));
        }
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        if !cfg!(test) {
            if let Ok(mut window) = WINDOW.lock() {
                self.apply(&mut window);
            }
        }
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

    #[tokio::test(start_paused = true)]
    async fn timeout_lower_bounds_age_out_and_cancellation_never_trains() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let mut window = DurationWindow::default();
        for _ in 0..WINDOW_LEN {
            window.record(Duration::from_secs(4));
        }
        for _ in 0..3 {
            let observation = Observation::start(
                tokio::time::Instant::now() + Duration::from_secs(12),
                rx.clone(),
            );
            tokio::time::advance(Duration::from_secs(12)).await;
            observation.apply(&mut window);
        }
        assert_eq!(window.p90(), Duration::from_secs(12));
        for _ in 0..WINDOW_LEN {
            window.censored(Duration::from_secs(2));
        }
        assert_eq!(window.p90(), Duration::from_secs(12));
        tx.send_replace(true);
        for _ in 0..WINDOW_LEN {
            let observation = Observation::start(
                tokio::time::Instant::now() + Duration::from_secs(20),
                rx.clone(),
            );
            tokio::time::advance(Duration::from_secs(20)).await;
            observation.apply(&mut window);
        }
        assert_eq!(window.p90(), Duration::from_secs(12));
        for _ in 0..WINDOW_LEN {
            window.record(Duration::from_secs(5));
        }
        assert_eq!(window.p90(), Duration::from_secs(5));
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
