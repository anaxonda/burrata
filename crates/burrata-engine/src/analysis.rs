//! Serial local analysis and recoverable tag refreshes for registered assets.
use burrata_core::{event_sink::EventSink, models::LocalAsset};
use burrata_providers::media;
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

pub const VERSION: &str = media::ANALYSIS_VERSION;

struct AnalysisWorkItem {
    asset_id: String,
    force: bool,
}

/// Narrow app-side policy seam: whether automatic metadata-retag analysis is
/// currently allowed (the restore review gate lives in the app).
pub trait AnalysisHost: Send + Sync + 'static {
    fn automatic_analysis_allowed(&self, store: &Store) -> bool;
}

pub struct AnalysisManager {
    host: Arc<dyn AnalysisHost>,
    store: Arc<Store>,
    pending: Arc<Mutex<HashSet<String>>>,
    sender: Mutex<Option<mpsc::UnboundedSender<AnalysisWorkItem>>>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AnalysisManager {
    /// Tracks queued or being analysed by this process.
    pub fn pending_count(&self) -> usize {
        self.pending.lock().map_or(0, |pending| pending.len())
    }

    pub fn new(events: Arc<dyn EventSink>, store: Arc<Store>, host: Arc<dyn AnalysisHost>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded_channel::<AnalysisWorkItem>();
        let pending = Arc::new(Mutex::new(HashSet::new()));
        let worker_store = store.clone();
        let worker_pending = pending.clone();
        let worker_host = host.clone();
        let worker = burrata_core::rt::spawn(async move {
            let perf_trace = std::env::var_os("BURRATA_PERF_TRACE").is_some();
            let mut item_index = 0usize;
            while let Some(item) = receiver.recv().await {
                let id = item.asset_id;
                item_index += 1;
                let lookup_started = std::time::Instant::now();
                let _guard = media::lock_asset_retag(&id).await;
                let asset = worker_store.get_asset_by_id(&id).ok().flatten();
                if perf_trace {
                    eprintln!(
                        "[perf] analysis.worker lookup item={} lookup=asset_id found={} elapsed_ms={}",
                        item_index,
                        asset.is_some(),
                        lookup_started.elapsed().as_millis()
                    );
                }
                if let Some(asset) = asset {
                    // Legacy analysis can embed tags, including when forced.
                    // The restore review controls this work category before
                    // any legacy queue item is allowed to run.
                    if !worker_host.automatic_analysis_allowed(&worker_store) {
                        emit_paused(events.as_ref(), &id);
                        if let Ok(mut pending) = worker_pending.lock() {
                            pending.remove(&id);
                        }
                        continue;
                    }
                    // Hold the per-profile lease across analysis and any
                    // embedded tag write so backup restore cannot race it.
                    let _library_write = match worker_store.try_library_write() {
                        Ok(permit) => permit,
                        Err(_) => {
                            if let Ok(mut pending) = worker_pending.lock() {
                                pending.remove(&id);
                            }
                            continue;
                        }
                    };
                    let input_hash = asset.hash.clone();
                    let _ = worker_store.save_analysis_record(
                        &id,
                        &input_hash,
                        VERSION,
                        "running",
                        &json!({}),
                    );
                    emit_running(events.as_ref(), &id);
                    let result = async {
                        let settings = worker_store.settings()?;
                        let analysis_started = std::time::Instant::now();
                        let updated_result = media::analyze_locked_asset(
                            &_guard,
                            &asset,
                            &settings,
                            item.force,
                            &crate::key_analyzer::native(),
                        )
                        .await;
                        if perf_trace {
                            eprintln!(
                                "[perf] analysis.worker media item={} outcome={} elapsed_ms={}",
                                item_index,
                                if updated_result.is_ok() {
                                    "ok"
                                } else {
                                    "error"
                                },
                                analysis_started.elapsed().as_millis()
                            );
                        }
                        let updated = updated_result?;
                        worker_store.save_analyzed_asset(
                            &updated,
                            &input_hash,
                            VERSION,
                            &analysis_payload(&updated),
                        )?;
                        if let Some(id) = updated.track.provenance["retagJournalId"].as_str() {
                            let _ = media::acknowledge_retag_journal(&settings, id);
                        }
                        Ok::<LocalAsset, String>(updated)
                    }
                    .await;
                    match result {
                        Ok(updated) => {
                            emit_completed(events.as_ref(), &id, &updated);
                        }
                        Err(error) => {
                            let _ = worker_store.save_analysis_record(
                                &id,
                                &input_hash,
                                VERSION,
                                "failed",
                                &json!({"error":error}),
                            );
                            emit_failed(events.as_ref(), &id, &error);
                        }
                    }
                }
                if let Ok(mut pending) = worker_pending.lock() {
                    pending.remove(&id);
                }
            }
        });
        Self {
            host,
            store,
            pending,
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
        }
    }

    pub async fn shutdown(&self) {
        self.sender.lock().unwrap_or_else(|p| p.into_inner()).take();
        let worker = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }

    pub fn queue(&self, asset_ids: Option<Vec<String>>, force: bool) -> Result<usize, String> {
        if !self.host.automatic_analysis_allowed(&self.store) {
            return Ok(0);
        }
        let perf_trace = std::env::var_os("BURRATA_PERF_TRACE").is_some();
        let queue_started = std::time::Instant::now();
        let assets_started = std::time::Instant::now();
        let assets = if let Some(ids) = asset_ids.as_ref().filter(|ids| ids.len() > 200) {
            let unique_ids = ids.iter().cloned().collect::<HashSet<_>>();
            let mut candidates = Vec::new();
            for chunk in unique_ids.into_iter().collect::<Vec<_>>().chunks(200) {
                candidates.extend(self.store.list_analysis_queue_assets(
                    Some(chunk),
                    force,
                    VERSION,
                )?);
            }
            candidates.sort_by(|left, right| right.rowid.cmp(&left.rowid));
            candidates
        } else {
            self.store
                .list_analysis_queue_assets(asset_ids.as_deref(), force, VERSION)?
        };
        let assets_elapsed = assets_started.elapsed();
        let asset_count = assets.len();
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| "Analysis queue lock unavailable")?;
        let mut count = 0;
        for asset in assets {
            if pending.contains(&asset.id) {
                continue;
            }
            let Some(hydrated) = self.store.get_asset_by_id(&asset.id)? else {
                continue;
            };
            let manual_fields = &hydrated.track.provenance["manualFields"];
            let bpm_manual = manual_fields["bpm"] == true;
            let key_manual = manual_fields["key"] == true;
            if !force
                && (hydrated.track.bpm.is_some() || bpm_manual)
                && (hydrated
                    .track
                    .key
                    .as_deref()
                    .is_some_and(|key| !key.trim().is_empty())
                    || key_manual)
            {
                continue;
            }
            if !std::path::Path::new(&hydrated.path).is_file() {
                continue;
            }
            self.store.save_analysis_record(
                &hydrated.id,
                &hydrated.hash,
                VERSION,
                "queued",
                &json!({}),
            )?;
            pending.insert(hydrated.id.clone());
            if self
                .sender
                .lock()
                .map_err(|_| "Analysis queue unavailable")?
                .as_ref()
                .ok_or("Analysis stopped")?
                .send(AnalysisWorkItem {
                    asset_id: hydrated.id.clone(),
                    force,
                })
                .is_err()
            {
                pending.remove(&hydrated.id);
                return Err("Analysis worker is not running".into());
            }
            count += 1;
        }
        if perf_trace {
            eprintln!(
                "[perf] analysis.queue candidate_assets={} candidate_query_ms={} queued={} total_ms={}",
                asset_count,
                assets_elapsed.as_millis(),
                count,
                queue_started.elapsed().as_millis()
            );
        }
        Ok(count)
    }

    pub fn status(&self) -> Result<Vec<Value>, String> {
        let mut seen = HashSet::new();
        Ok(self
            .store
            .list_analysis_records()?
            .into_iter()
            .filter(|record| seen.insert(record["assetId"].as_str().unwrap_or_default().to_owned()))
            .collect())
    }

    pub fn status_for_assets(&self, asset_ids: &[String]) -> Result<Vec<Value>, String> {
        let mut seen = HashSet::new();
        Ok(self
            .store
            .list_analysis_records_for_assets(asset_ids)?
            .into_iter()
            .filter(|record| seen.insert(record["assetId"].as_str().unwrap_or_default().to_owned()))
            .collect())
    }
}

fn emit_paused(events: &dyn EventSink, id: &str) {
    events.emit_json(
        "analysis-progress",
        json!({"assetId":id,"status":"paused","message":"Automatic analysis is paused pending restore review."}),
    );
}

fn emit_running(events: &dyn EventSink, id: &str) {
    events.emit_json(
        "analysis-progress",
        json!({"assetId":id,"status":"running"}),
    );
}

fn emit_completed(events: &dyn EventSink, id: &str, updated: &LocalAsset) {
    events.emit_json(
        "library-updated",
        serde_json::to_value(&updated.track).unwrap_or(Value::Null),
    );
    events.emit_json(
        "analysis-progress",
        json!({"assetId":id,"status":"completed","bpm":updated.track.bpm,"key":updated.track.key}),
    );
}

fn emit_failed(events: &dyn EventSink, id: &str, error: &str) {
    events.emit_json(
        "analysis-progress",
        json!({"assetId":id,"status":"failed","error":error}),
    );
}

fn analysis_payload(asset: &LocalAsset) -> Value {
    json!({"bpm":asset.track.bpm,"key":asset.track.key,"bpmAnalysis":asset.track.provenance.get("bpmAnalysis"),"keyAnalysis":asset.track.provenance.get("keyAnalysis")})
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[derive(Default)]
    struct RecordingEventSink {
        events: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
    }

    impl RecordingEventSink {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn events(&self) -> Vec<(String, serde_json::Value)> {
            self.events.lock().unwrap().clone()
        }
    }

    impl EventSink for RecordingEventSink {
        fn emit_json(&self, event: &str, payload: serde_json::Value) {
            self.events
                .lock()
                .unwrap()
                .push((event.to_owned(), payload));
        }
    }

    #[tokio::test]
    async fn shutdown_waits_for_analysis_and_closes_admission() {
        struct Host;
        impl AnalysisHost for Host {
            fn automatic_analysis_allowed(&self, _: &Store) -> bool {
                true
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &tmp.path().join("analysis.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let manager = AnalysisManager::new(RecordingEventSink::new(), store, Arc::new(Host));
        let lock = media::lock_asset_retag("gate").await;
        manager
            .sender
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .send(AnalysisWorkItem {
                asset_id: "gate".into(),
                force: true,
            })
            .unwrap();
        let shutdown = manager.shutdown();
        tokio::pin!(shutdown);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut shutdown)
                .await
                .is_err()
        );
        drop(lock);
        shutdown.await;
        assert!(manager.sender.lock().unwrap().is_none());
    }
    #[test]
    fn progress_events_keep_names_and_payloads() {
        let sink = RecordingEventSink::new();
        emit_paused(sink.as_ref(), "a1");
        emit_running(sink.as_ref(), "a1");
        emit_failed(sink.as_ref(), "a1", "boom");
        let events = sink.events();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|(name, _)| name == "analysis-progress"));
        assert_eq!(events[0].1["status"], "paused");
        assert_eq!(
            events[0].1["message"],
            "Automatic analysis is paused pending restore review."
        );
        assert_eq!(events[1].1, json!({"assetId":"a1","status":"running"}));
        assert_eq!(
            events[2].1,
            json!({"assetId":"a1","status":"failed","error":"boom"})
        );
    }
}
