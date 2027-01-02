//! When a guest was last served here, so that an app closed to the background does not quit
//! under someone listening.
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A guest's player may hold a whole song and ask for nothing until the next one.
const LISTENING: Duration = Duration::from_secs(10 * 60);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn note() {
    *LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
}

/// A guest or party guest was here recently enough to still be listening.
pub fn listening() -> bool {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some_and(|last| last.elapsed() < LISTENING)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_guest_just_served_counts_as_listening() {
        super::note();
        assert!(super::listening());
    }
}
