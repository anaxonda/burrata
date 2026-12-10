//! Background driver for catalog enrichment of YouTube rows (item 54).
//!
//! Lookups are requested on play, add and import (`request`) and by a
//! low-priority sweep over the saved YouTube rows that still lack an artist or
//! album and have no enrichment record. The sweep is resumable (every checked
//! row gets a record, so a restart continues where it stopped), rate limited,
//! cancellable (`set_backfill_enabled(false)`) and pauses while playback is
//! resolving or buffering a source.
use crate::discovery::DiscoveryService;
use crate::storage::Store;
use crate::youtube_enrichment_apply::{enrich_track, Outcome};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;

const PREFERENCE: &str = "youtubeEnrichment.backfill.v1";
/// Wait after start so startup, restore and playback get the network first.
const START_DELAY: Duration = Duration::from_secs(90);
/// Minimum spacing between two lookups.
const LOOKUP_SPACING: Duration = Duration::from_secs(6);
/// Idle wait between sweeps once the backlog is exhausted.
const SWEEP_INTERVAL: Duration = Duration::from_secs(600);
const BATCH: usize = 25;
const QUEUE_LIMIT: usize = 200;

static SENDER: OnceLock<mpsc::UnboundedSender<String>> = OnceLock::new();

/// Ask for a lookup of this saved YouTube track. Cheap and non-blocking; a
/// no-op until the runner has started.
pub fn request(track_id: &str) {
    if let Some(sender) = SENDER.get() {
        let _ = sender.send(track_id.to_owned());
    }
}

/// Whether the one-time backfill sweep is enabled (default: yes).
pub fn backfill_enabled(store: &Store) -> bool {
    store
        .get_json_preference(PREFERENCE)
        .ok()
        .flatten()
        .is_none_or(|value| value["enabled"] != false)
}

pub fn set_backfill_enabled(store: &Store, enabled: bool) -> Result<(), String> {
    store.set_json_preference(PREFERENCE, &serde_json::json!({ "enabled": enabled }))
}

/// Start the runner once. `on_change` is called after a lookup changed a row.
pub fn start(
    store: Arc<Store>,
    discovery: Arc<DiscoveryService>,
    on_change: Arc<dyn Fn() + Send + Sync>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    if SENDER.set(sender).is_err() {
        return;
    }
    burrata_core::rt::spawn(run(store, discovery, on_change, receiver));
}

async fn pause_for_playback() {
    while crate::search_result_preparation::foreground_loading() {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn run(
    store: Arc<Store>,
    discovery: Arc<DiscoveryService>,
    on_change: Arc<dyn Fn() + Send + Sync>,
    mut receiver: mpsc::UnboundedReceiver<String>,
) {
    tokio::time::sleep(START_DELAY).await;
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut backlog: VecDeque<String> = VecDeque::new();
    let mut cursor = String::new();
    loop {
        while let Ok(id) = receiver.try_recv() {
            if queue.len() < QUEUE_LIMIT && !queue.contains(&id) {
                queue.push_back(id);
            }
        }
        let id = if let Some(id) = queue.pop_front() {
            id
        } else if let Some(id) = backlog.pop_front() {
            id
        } else {
            let fetched = if backfill_enabled(&store) {
                let store = store.clone();
                let after = cursor.clone();
                tokio::task::spawn_blocking(move || store.youtube_enrichment_backlog(&after, BATCH))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if let Some(last) = fetched.last() {
                cursor = last.id.clone();
                backlog.extend(
                    fetched
                        .iter()
                        .filter(|track| crate::youtube_enrichment::needs_enrichment(track))
                        .map(|track| track.id.clone()),
                );
                continue;
            }
            // Nothing left: start over after a pause, or when asked.
            cursor.clear();
            tokio::select! {
                _ = tokio::time::sleep(SWEEP_INTERVAL) => {}
                Some(id) = receiver.recv() => { queue.push_back(id); }
            }
            continue;
        };
        pause_for_playback().await;
        let store_for_lookup = store.clone();
        let outcome = enrich_track(&discovery, &store_for_lookup, &id, false).await;
        if matches!(outcome, Ok(Outcome::Applied(_)) | Ok(Outcome::Suggested(_))) {
            on_change();
        }
        tokio::time::sleep(LOOKUP_SPACING).await;
    }
}
