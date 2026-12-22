//! Shared across clones of one remote service. Only opaque device IDs are retained.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(10);
const MAX_ACTIVE: usize = 8;
const MAX_IDS: usize = 1024;

struct Usage {
    start: Instant,
    calls: usize,
    network: usize,
    active: Arc<()>,
}

#[derive(Default)]
pub(super) struct Budgets {
    guests: Mutex<HashMap<String, Usage>>,
    active: Arc<()>,
    waiting: Arc<()>,
    window: Mutex<Option<(Instant, usize)>>,
}

pub(super) struct Slot {
    _guest: Arc<()>,
    _total: Arc<()>,
    guest_start: Instant,
    total_start: Instant,
    network: bool,
}

impl Budgets {
    // Late object-level refusals also cost no quota. Never credit a new window.
    pub(super) fn refund(&self, id: &str, slot: Slot) {
        let Ok(mut map) = self.guests.lock() else {
            return;
        };
        let Ok(mut window) = self.window.lock() else {
            return;
        };
        if let Some(u) = map.get_mut(id).filter(|u| u.start == slot.guest_start) {
            u.calls -= 1;
            u.network -= usize::from(slot.network);
        }
        if let Some(total) = window.as_mut().filter(|w| w.0 == slot.total_start) {
            total.1 -= 1;
        }
    }

    // Bound queued requests as well as work in flight. Dropping a request releases its slot.
    pub(super) async fn acquire(&self, id: &str, network: bool) -> Option<Slot> {
        let queued = self.waiting.clone();
        if Arc::strong_count(&queued) > 65 {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            if let Some(slot) = self.admit(id, network, Instant::now()) {
                return Some(slot);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // The returned reference counts an active call until completion or cancellation.
    pub(super) fn admit(&self, id: &str, network: bool, now: Instant) -> Option<Slot> {
        let mut map = self.guests.lock().ok()?;
        let mut window = self.window.lock().ok()?;
        let total = window.get_or_insert((now, 0));
        if now.duration_since(total.0) >= WINDOW {
            *total = (now, 0)
        }
        if total.1 >= 240 || Arc::strong_count(&self.active) > 32 {
            return None;
        }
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
            || (network && u.network >= 20)
        {
            return None;
        }
        u.calls += 1;
        u.network += usize::from(network);
        total.1 += 1;
        Some(Slot {
            _guest: u.active.clone(),
            _total: self.active.clone(),
            guest_start: u.start,
            total_start: total.0,
            network,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn guest_album_waits_for_search_and_total_concurrency_is_bounded() {
        let b = Budgets::default();
        let mut held = Vec::new();
        for guest in ["one", "two", "three", "four"] {
            for _ in 0..8 {
                held.push(b.acquire(guest, true).await.unwrap())
            }
        }
        assert!(b.admit("five", true, Instant::now()).is_none());
        let release = async {
            tokio::time::sleep(Duration::from_millis(35)).await;
            held.pop();
        };
        let (album, ()) = tokio::join!(b.acquire("four", true), release);
        assert!(album.is_some());
    }

    #[test]
    fn guest_budget_isolated_windows_and_cancellation() {
        let b = Budgets::default();
        let t = Instant::now();
        for _ in 0..30 {
            b.refund("one", b.admit("one", true, t).unwrap());
        }
        for _ in 0..20 {
            b.admit("one", true, t).unwrap();
        }
        assert!(b.admit("one", true, t).is_none());
        b.admit("two", true, t).unwrap();
        for _ in 0..40 {
            b.admit("one", false, t).unwrap();
        }
        assert!(b.admit("one", false, t).is_none());
        let mut held: Vec<_> = (0..MAX_ACTIVE)
            .map(|_| b.admit("one", true, t + WINDOW).unwrap())
            .collect();
        assert!(b.admit("one", false, t + WINDOW * 2).is_none());
        held.pop();
        b.admit("one", false, t + WINDOW * 2).unwrap();
    }
}
