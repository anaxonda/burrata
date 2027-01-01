//! Shared across clones of one remote service. Only opaque device IDs are retained.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(10);
const MAX_ACTIVE: usize = 8;
const MAX_WAITING: usize = 8;
const MAX_IDS: usize = 1024;

struct Usage {
    start: Instant,
    calls: usize,
    network: usize,
    active: Arc<()>,
    waiting: Arc<()>,
}

// Typing must not take a submitted search's quota, active slots or wait queue.
#[derive(Default)]
pub(super) struct GuestBudgets {
    pub(super) regular: Budgets,
    suggestions: Budgets,
}

impl GuestBudgets {
    pub(super) fn for_tool(&self, name: &str) -> &Budgets {
        if name == "catalog_artist_suggestions" {
            &self.suggestions
        } else {
            &self.regular
        }
    }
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
    refundable: bool,
}

impl Slot {
    pub(super) fn keep_charge(&mut self) {
        self.refundable = false;
    }
}

impl Budgets {
    // Credit refundable policy denials in their original quota windows.
    pub(super) fn refund(&self, id: &str, slot: Slot) {
        if !slot.refundable {
            return;
        }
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
        if let Some(slot) = self.admit(id, network, Instant::now()) {
            return Some(slot);
        }
        let queued = self.waiting.clone();
        let own = self.guests.lock().ok()?.get(id)?.waiting.clone();
        // Each count includes the stored reference. One guest cannot fill the shared queue.
        if Arc::strong_count(&queued) > 65 || Arc::strong_count(&own) > MAX_WAITING + 1 {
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
            waiting: Arc::new(()),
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
            refundable: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dispatched_network_read_keeps_its_guest_and_shared_charges() {
        let budget = Budgets::default();
        let now = Instant::now();
        let permission_refusal = budget.admit("guest", true, now).unwrap();
        budget.refund("guest", permission_refusal);
        let mut checked_page = budget.admit("guest", true, now).unwrap();
        checked_page.keep_charge();
        budget.refund("guest", checked_page);
        let guest = budget.guests.lock().unwrap();
        assert_eq!(guest["guest"].calls, 1);
        assert_eq!(guest["guest"].network, 1);
        assert_eq!(budget.window.lock().unwrap().as_ref().unwrap().1, 1);
    }

    #[test]
    fn typing_is_bounded_and_leaves_the_full_search_allowance() {
        let budgets = GuestBudgets::default();
        let now = Instant::now();
        let typing = budgets.for_tool("catalog_artist_suggestions");
        let search = budgets.for_tool("search_source");
        for _ in 0..20 {
            typing.admit("one", true, now).unwrap();
        }
        assert!(typing.admit("one", true, now).is_none());
        for _ in 0..20 {
            search.admit("one", true, now).unwrap();
        }
        assert!(search.admit("one", true, now).is_none());
        typing.admit("one", true, now + WINDOW).unwrap();
    }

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

    #[tokio::test]
    async fn one_guest_cannot_fill_the_waiting_queue() {
        let budgets = Arc::new(Budgets::default());
        let held: Vec<_> = (0..MAX_ACTIVE)
            .map(|_| budgets.admit("busy", false, Instant::now()).unwrap())
            .collect();
        let waiters: Vec<_> = (0..100)
            .map(|_| {
                let budgets = budgets.clone();
                tokio::spawn(async move { budgets.acquire("busy", false).await.is_some() })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(Arc::strong_count(&budgets.waiting) <= MAX_WAITING + 1);
        assert!(budgets.acquire("other", false).await.is_some());
        for waiter in waiters {
            assert!(!waiter.await.unwrap());
        }
        drop(held);
    }
}
