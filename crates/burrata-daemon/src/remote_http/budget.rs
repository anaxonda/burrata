//! Shared across clones of one remote service. Only opaque device IDs are retained.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(10);
const MAX_ACTIVE: usize = 4;
const MAX_IDS: usize = 1024;

struct Usage {
    start: Instant,
    calls: usize,
    network: usize,
    active: Arc<()>,
}

#[derive(Default)]
pub(super) struct Budgets(Mutex<HashMap<String, Usage>>);

impl Budgets {
    // The returned reference counts an active call until completion or cancellation.
    pub(super) fn admit(&self, id: &str, network: bool, now: Instant) -> Option<Arc<()>> {
        let mut map = self.0.lock().ok()?;
        if map.len() >= MAX_IDS && !map.contains_key(id) {
            map.retain(|_, u| {
                now.duration_since(u.start) < WINDOW || Arc::strong_count(&u.active) > 1
            });
            if map.len() >= MAX_IDS {
                return None;
            }
        }
        let u = map.entry(id.to_owned()).or_insert_with(|| Usage {
            start: now,
            calls: 0,
            network: 0,
            active: Arc::new(()),
        });
        if now.duration_since(u.start) >= WINDOW {
            u.start = now;
            u.calls = 0;
            u.network = 0;
        }
        if Arc::strong_count(&u.active) > MAX_ACTIVE
            || u.calls >= 60
            || (network && u.network >= 10)
        {
            return None;
        }
        u.calls += 1;
        u.network += usize::from(network);
        Some(u.active.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_budget_isolated_windows_and_cancellation() {
        let b = Budgets::default();
        let t = Instant::now();
        for _ in 0..10 {
            b.admit("one", true, t).unwrap();
        }
        assert!(b.admit("one", true, t).is_none());
        b.admit("two", true, t).unwrap();
        for _ in 0..50 {
            b.admit("one", false, t).unwrap();
        }
        assert!(b.admit("one", false, t).is_none());
        let mut held: Vec<_> = (0..4)
            .map(|_| b.admit("one", true, t + WINDOW).unwrap())
            .collect();
        assert!(b.admit("one", false, t + WINDOW * 2).is_none());
        held.pop();
        b.admit("one", false, t + WINDOW * 2).unwrap();
    }
}
