//! Small cancellation and deadline primitives shared by provider clients and
//! the playback source resolver.

use std::time::Duration;
use tokio::sync::watch;

/// Only an explicit true value cancels. A closed false channel has no more
/// updates, so keep this branch pending rather than turning closure into a
/// source failure or spinning on repeated receive errors.
pub async fn wait_for_cancellation(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            if *cancel.borrow() {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

/// Absolute monotonic deadline shared by every phase of one playback lookup.
/// Clones preserve the same instant; they never restart the startup budget.
#[derive(Clone, Copy, Debug)]
pub struct PlaybackDeadline(tokio::time::Instant);

impl PlaybackDeadline {
    pub fn after(budget: Duration) -> Self {
        Self(tokio::time::Instant::now() + budget)
    }

    pub fn at(instant: tokio::time::Instant) -> Self {
        Self(instant)
    }

    pub fn instant(self) -> tokio::time::Instant {
        self.0
    }

    pub fn remaining(self) -> Duration {
        self.0
            .saturating_duration_since(tokio::time::Instant::now())
    }

    pub fn cap(self, operation_limit: Duration) -> tokio::time::Instant {
        (tokio::time::Instant::now() + operation_limit).min(self.0)
    }
}

pub fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let decimal = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    };
    Some((decimal(start)?, decimal(end)?, decimal(total)?))
}
