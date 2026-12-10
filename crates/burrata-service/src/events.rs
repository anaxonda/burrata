//! In-process event bus: an [`EventSink`] that numbers every event, keeps a
//! small replay ring, tees to an optional downstream sink (the Tauri emitter
//! in the app, so the UI sees exactly the events it always did) and fans out
//! to any number of subscribers (SSE / WebSocket, see [`crate::events_http`]).
//!
//! Backpressure: each subscriber has a bounded buffer
//! ([`SUBSCRIBER_BUFFER`]). A subscriber that falls behind loses its oldest
//! events and receives one [`BusMessage::Lagged`] marker with the count; the
//! producer never blocks.

use burrata_core::event_sink::EventSink;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Events kept for `since=` replay.
pub const REPLAY_RING: usize = 1024;
/// Per-subscriber buffer; overflow drops the oldest events.
pub const SUBSCRIBER_BUFFER: usize = 256;

/// One published event. `seq` starts at 1 and is monotonic per bus.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusEvent {
    pub seq: u64,
    pub name: String,
    pub payload: Value,
    pub at_unix_ms: i64,
}

/// What a subscriber receives.
#[derive(Debug, Clone, PartialEq)]
pub enum BusMessage {
    Event(Arc<BusEvent>),
    /// `dropped` events were lost (slow subscriber, or `since` older than the
    /// replay ring). Resume with `since=resume_since` to replay what the ring
    /// still holds.
    Lagged {
        dropped: u64,
        resume_since: u64,
    },
}

impl BusMessage {
    /// Wire JSON. Events: `{seq,name,payload,atUnixMs}`. The marker has the
    /// same shape with `name:"lagged"` and `seq:0` (markers are outside the
    /// sequence); its payload is `{dropped,resumeSince}`.
    pub fn to_json(&self) -> Value {
        match self {
            BusMessage::Event(event) => serde_json::to_value(event.as_ref()).unwrap_or(Value::Null),
            BusMessage::Lagged {
                dropped,
                resume_since,
            } => json!({
                "seq": 0,
                "name": "lagged",
                "payload": {"dropped": dropped, "resumeSince": resume_since},
                "atUnixMs": now_ms(),
            }),
        }
    }
    /// SSE `id` for the message (events only; the marker must not move
    /// `Last-Event-ID`).
    pub fn seq(&self) -> Option<u64> {
        match self {
            BusMessage::Event(event) => Some(event.seq),
            BusMessage::Lagged { .. } => None,
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// `names=a,b` filter: exact names, or `prefix*`. Empty = everything.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NameFilter {
    exact: HashSet<String>,
    prefixes: Vec<String>,
}

impl NameFilter {
    pub fn parse(names: Option<&str>) -> Self {
        let mut filter = Self::default();
        for name in names.unwrap_or("").split(',').map(str::trim) {
            if name.is_empty() {
                continue;
            }
            match name.strip_suffix('*') {
                Some(prefix) => filter.prefixes.push(prefix.to_string()),
                None => {
                    filter.exact.insert(name.to_string());
                }
            }
        }
        filter
    }
    pub fn matches(&self, name: &str) -> bool {
        (self.exact.is_empty() && self.prefixes.is_empty())
            || self.exact.contains(name)
            || self.prefixes.iter().any(|p| name.starts_with(p.as_str()))
    }
}

struct Inner {
    last_seq: u64,
    ring: VecDeque<Arc<BusEvent>>,
}

pub struct EventBus {
    inner: Mutex<Inner>,
    tx: broadcast::Sender<Arc<BusEvent>>,
    tee: Option<Arc<dyn EventSink>>,
}

impl EventBus {
    /// `tee` receives every event with the same name and payload, in order,
    /// exactly as if it had been emitted on it directly.
    pub fn new(tee: Option<Arc<dyn EventSink>>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(SUBSCRIBER_BUFFER);
        Arc::new(Self {
            inner: Mutex::new(Inner {
                last_seq: 0,
                ring: VecDeque::with_capacity(REPLAY_RING),
            }),
            tx,
            tee,
        })
    }

    pub fn last_seq(&self) -> u64 {
        self.inner.lock().map(|i| i.last_seq).unwrap_or(0)
    }

    fn publish(&self, name: &str, payload: &Value) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.last_seq += 1;
        let event = Arc::new(BusEvent {
            seq: inner.last_seq,
            name: name.to_string(),
            payload: payload.clone(),
            at_unix_ms: now_ms(),
        });
        if inner.ring.len() == REPLAY_RING {
            inner.ring.pop_front();
        }
        inner.ring.push_back(event.clone());
        // Sent under the lock so subscribe()'s ring snapshot and receiver
        // line up with no gap or duplicate. Errors only mean "no receivers".
        let _ = self.tx.send(event);
    }

    /// Subscribe. With `since`, events with `seq > since` still in the ring
    /// are replayed first (preceded by a `Lagged` marker when some were
    /// already evicted); without it only new events are delivered.
    pub fn subscribe(&self, since: Option<u64>, filter: NameFilter) -> Subscription {
        let (replay, gap, rx) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rx = self.tx.subscribe();
            let mut replay = VecDeque::new();
            let mut gap = None;
            if let Some(since) = since.filter(|s| *s < inner.last_seq) {
                let oldest = inner.ring.front().map_or(inner.last_seq + 1, |e| e.seq);
                if oldest > since + 1 {
                    gap = Some(oldest - since - 1);
                }
                replay = inner
                    .ring
                    .iter()
                    .filter(|e| e.seq > since)
                    .cloned()
                    .collect();
            }
            (replay, gap, rx)
        };
        let resume = since.unwrap_or(0);
        let mut pending = VecDeque::new();
        if let Some(dropped) = gap {
            pending.push_back(BusMessage::Lagged {
                dropped,
                resume_since: resume,
            });
        }
        let last_replayed = replay.back().map(|e| e.seq);
        pending.extend(
            replay
                .into_iter()
                .filter(|e| filter.matches(&e.name))
                .map(BusMessage::Event),
        );
        Subscription {
            pending,
            rx,
            filter,
            // Live events already covered by the replay snapshot are skipped.
            skip_through: last_replayed.unwrap_or(0),
            last_seen: last_replayed.unwrap_or(resume),
        }
    }
}

impl EventSink for EventBus {
    fn emit_json(&self, event: &str, payload: Value) {
        self.publish(event, &payload);
        if let Some(tee) = &self.tee {
            tee.emit_json(event, payload);
        }
    }

    fn try_emit_json(&self, event: &str, payload: Value) -> Result<(), String> {
        self.publish(event, &payload);
        match &self.tee {
            Some(tee) => tee.try_emit_json(event, payload),
            None => Ok(()),
        }
    }
}

pub struct Subscription {
    pending: VecDeque<BusMessage>,
    rx: broadcast::Receiver<Arc<BusEvent>>,
    filter: NameFilter,
    skip_through: u64,
    last_seen: u64,
}

impl Subscription {
    /// Next message, or `None` when the bus is gone.
    pub async fn next(&mut self) -> Option<BusMessage> {
        if let Some(message) = self.pending.pop_front() {
            return Some(message);
        }
        loop {
            match self.rx.recv().await {
                Ok(event) => {
                    self.last_seen = event.seq;
                    if event.seq <= self.skip_through || !self.filter.matches(&event.name) {
                        continue;
                    }
                    return Some(BusMessage::Event(event));
                }
                Err(broadcast::error::RecvError::Lagged(dropped)) => {
                    return Some(BusMessage::Lagged {
                        dropped,
                        resume_since: self.last_seen,
                    })
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, Value)>>);
    impl EventSink for Recorder {
        fn emit_json(&self, event: &str, payload: Value) {
            self.0.lock().unwrap().push((event.to_string(), payload));
        }
    }

    async fn next(sub: &mut Subscription) -> BusMessage {
        tokio::time::timeout(Duration::from_secs(2), sub.next())
            .await
            .expect("timed out")
            .expect("bus closed")
    }

    fn event(message: BusMessage) -> Arc<BusEvent> {
        match message {
            BusMessage::Event(e) => e,
            other => panic!("expected event, got {other:?}"),
        }
    }

    #[test]
    fn tee_receives_identical_names_and_payloads_in_order() {
        let recorder = Arc::new(Recorder::default());
        let bus = EventBus::new(Some(recorder.clone()));
        let cases = vec![
            (
                "playback-state",
                json!({"a": [1, 2, {"b": null}], "s": "é\n"}),
            ),
            ("download-updated", json!({"id": "j1", "progress": 0.5})),
            ("empty", Value::Null),
        ];
        for (name, payload) in &cases {
            bus.emit_json(name, payload.clone());
        }
        burrata_core::event_sink::emit(bus.as_ref(), "typed", &json!({"x": 1}));
        let got = recorder.0.lock().unwrap().clone();
        let mut want: Vec<(String, Value)> =
            cases.into_iter().map(|(n, p)| (n.to_string(), p)).collect();
        want.push(("typed".into(), json!({"x": 1})));
        assert_eq!(got, want);
        // Byte-identical serialization.
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g.1.to_string(), w.1.to_string());
        }
    }

    #[test]
    fn try_emit_reports_the_tee_result() {
        struct Failing;
        impl EventSink for Failing {
            fn emit_json(&self, _: &str, _: Value) {}
            fn try_emit_json(&self, _: &str, _: Value) -> Result<(), String> {
                Err("no window".into())
            }
        }
        let bus = EventBus::new(Some(Arc::new(Failing)));
        assert_eq!(bus.try_emit_json("e", json!(1)), Err("no window".into()));
        assert_eq!(bus.last_seq(), 1, "event still published to subscribers");
        assert_eq!(EventBus::new(None).try_emit_json("e", json!(1)), Ok(()));
    }

    #[tokio::test]
    async fn fans_out_to_every_subscriber_with_monotonic_seq() {
        let bus = EventBus::new(None);
        let mut a = bus.subscribe(None, NameFilter::default());
        let mut b = bus.subscribe(None, NameFilter::default());
        bus.emit_json("one", json!({"n": 1}));
        bus.emit_json("two", json!({"n": 2}));
        for sub in [&mut a, &mut b] {
            let first = event(next(sub).await);
            let second = event(next(sub).await);
            assert_eq!((first.seq, first.name.as_str()), (1, "one"));
            assert_eq!((second.seq, second.payload.clone()), (2, json!({"n": 2})));
            assert!(second.at_unix_ms >= first.at_unix_ms && first.at_unix_ms > 0);
        }
        let wire = BusMessage::Event(Arc::new(BusEvent {
            seq: 7,
            name: "x".into(),
            payload: json!({"k": 1}),
            at_unix_ms: 5,
        }))
        .to_json();
        assert_eq!(
            wire,
            json!({"seq": 7, "name": "x", "payload": {"k": 1}, "atUnixMs": 5})
        );
    }

    #[tokio::test]
    async fn name_filter_exact_and_prefix() {
        let bus = EventBus::new(None);
        let mut sub = bus.subscribe(None, NameFilter::parse(Some("a, b ,dl-*")));
        for name in ["a", "x", "dl-1", "b", "dl", "y"] {
            bus.emit_json(name, json!(name));
        }
        let mut names = Vec::new();
        for _ in 0..3 {
            names.push(event(next(&mut sub).await).name.clone());
        }
        assert_eq!(names, ["a", "dl-1", "b"]);
        assert!(NameFilter::parse(None).matches("anything"));
        assert!(NameFilter::parse(Some(" , ")).matches("anything"));
    }

    #[tokio::test]
    async fn since_replays_from_the_ring_then_continues_live_without_duplicates() {
        let bus = EventBus::new(None);
        for n in 1..=5 {
            bus.emit_json("e", json!(n));
        }
        let mut sub = bus.subscribe(Some(2), NameFilter::default());
        bus.emit_json("e", json!(6));
        let seqs: Vec<u64> = {
            let mut v = Vec::new();
            for _ in 0..4 {
                v.push(event(next(&mut sub).await).seq);
            }
            v
        };
        assert_eq!(seqs, [3, 4, 5, 6]);
        // since at or beyond the head means nothing to replay.
        let mut head = bus.subscribe(Some(6), NameFilter::default());
        bus.emit_json("e", json!(7));
        assert_eq!(event(next(&mut head).await).seq, 7);
    }

    #[tokio::test]
    async fn since_older_than_the_ring_reports_the_gap() {
        let bus = EventBus::new(None);
        for n in 0..(REPLAY_RING + 10) {
            bus.emit_json("e", json!(n));
        }
        let mut sub = bus.subscribe(Some(0), NameFilter::default());
        // 1034 emitted, ring holds seq 11..=1034: seq 1..=10 are gone.
        assert_eq!(
            next(&mut sub).await,
            BusMessage::Lagged {
                dropped: 10,
                resume_since: 0
            }
        );
        assert_eq!(event(next(&mut sub).await).seq, 11);
    }

    #[tokio::test]
    async fn slow_subscriber_drops_oldest_and_gets_a_lagged_marker() {
        let bus = EventBus::new(None);
        let mut sub = bus.subscribe(None, NameFilter::default());
        let total = SUBSCRIBER_BUFFER + 50;
        for n in 0..total {
            bus.emit_json("e", json!(n));
        }
        match next(&mut sub).await {
            BusMessage::Lagged {
                dropped,
                resume_since,
            } => {
                assert_eq!(dropped, 50);
                assert_eq!(resume_since, 0);
            }
            other => panic!("expected lag marker, got {other:?}"),
        }
        // The newest events survive, oldest first.
        assert_eq!(event(next(&mut sub).await).seq, 51);
        let marker = BusMessage::Lagged {
            dropped: 3,
            resume_since: 9,
        }
        .to_json();
        assert_eq!(marker["name"], "lagged");
        assert_eq!(marker["payload"], json!({"dropped": 3, "resumeSince": 9}));
        assert_eq!(marker["seq"], 0);
    }

    #[tokio::test]
    async fn closed_bus_ends_the_subscription() {
        let bus = EventBus::new(None);
        let mut sub = bus.subscribe(None, NameFilter::default());
        drop(bus);
        assert!(sub.next().await.is_none());
    }
}
