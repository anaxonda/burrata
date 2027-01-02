//! Background work the desktop app does on its library without being asked. A player that stands
//! in for the app does it too. Started by the program, once in a process (the enrichment runner
//! keeps its queue for the process's life); a server and `start` alone do none of it.
use burrata_service::{library_refresh, ServiceCtx};
use burrata_store::storage::{self, Store};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

/// Well after the start, as in the app: the first listings come first.
const SETTLED: Duration = Duration::from_secs(10);

fn library_changed(ctx: &ServiceCtx) {
    let _ = ctx.emit_event(
        "automation-library-changed",
        json!({"at": chrono::Utc::now().to_rfc3339()}),
    );
}

pub(crate) fn start(ctx: &ServiceCtx, data_dir: PathBuf) -> Vec<JoinHandle<()>> {
    if let Some(discovery) = ctx.discovery.clone() {
        // Catalog enrichment of YouTube rows without artist or album.
        let told = ctx.clone();
        burrata_providers::youtube_enrichment_runner::start(
            ctx.store.clone(),
            discovery,
            Arc::new(move || library_changed(&told)),
        );
    }
    if let Some(remote) = &ctx.remote_playlists {
        let told = ctx.clone();
        remote.set_change_notifier(Arc::new(move || library_changed(&told)));
    }
    // Lists are rebuilt in the background, and until then the previous ones are served.
    storage::library::SERVE_PREVIOUS_ENTITIES.store(true, Ordering::Relaxed);
    vec![
        tokio::spawn(rebuild_lists(ctx.clone(), data_dir)),
        tokio::spawn(settle(ctx.clone())),
    ]
}

/// The once-a-start work.
async fn settle(ctx: ServiceCtx) {
    tokio::time::sleep(SETTLED).await;
    let work = ctx.clone();
    let _ = tokio::task::spawn_blocking(move || {
        match work.store.repair_managed_downloads_membership() {
            Ok(added) if added > 0 => library_changed(&work),
            Ok(_) => {}
            Err(error) => eprintln!("Managed Downloads repair failed: {error}"),
        }
        burrata_providers::source_preparation::schedule_saved(work.acquisition.clone());
        let budget = Duration::from_millis(1500);
        let threshold = storage::WAL_STARTUP_CHECKPOINT_THRESHOLD;
        if let Err(error) = work.store.checkpoint_wal_if_large(threshold, budget) {
            eprintln!("Library WAL startup checkpoint: {error}");
        }
        if let Err(error) = work.history.checkpoint_wal_if_large(threshold, budget) {
            eprintln!("History WAL startup checkpoint: {error}");
        }
    })
    .await;
}

/// Rebuilds the artist and album lists when they are out of date, on its own connection so that
/// no command waits behind it.
async fn rebuild_lists(ctx: ServiceCtx, data_dir: PathBuf) {
    let database = data_dir.join("burrata.sqlite");
    let mut schedule = library_refresh::RefreshSchedule::default();
    let mut own: Option<Arc<Store>> = None;
    loop {
        tokio::time::sleep(library_refresh::POLL).await;
        let starting = ctx.playback.as_ref().is_some_and(|playback| {
            let snapshot = playback.snapshot();
            let status = snapshot["status"].as_str().unwrap_or_default();
            status == "resolving"
                || (status == "buffering" && snapshot["diagnostics"]["firstAudioMs"].is_null())
        });
        let store = ctx.store.clone();
        let change = tokio::task::spawn_blocking(move || store.library_entities_change())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(0);
        let now = Instant::now();
        let only_enrichment = change == 2 && burrata_service::playlist_enrichment::pass_active();
        if !schedule.due(now, change != 0, starting) || schedule.waits(now, only_enrichment) {
            continue;
        }
        if own.is_none() {
            let path = database.clone();
            own = tokio::task::spawn_blocking(move || {
                burrata_engine::storage_open::open_store_alongside(&path).map(Arc::new)
            })
            .await
            .ok()
            .and_then(Result::ok);
        }
        let Some(worker) = own.clone() else { continue };
        let rebuilt = tokio::task::spawn_blocking(move || {
            let rebuilt = worker.refresh_library_entities_if_dirty();
            worker.release_read_snapshots();
            rebuilt
        })
        .await;
        schedule.finished(Instant::now(), matches!(&rebuilt, Ok(Err(_))));
        match rebuilt {
            Ok(Ok(true)) => {
                let _ = ctx.emit_event("library-entities-refreshed", ());
            }
            // They stay marked as outdated, so the next round tries again.
            Ok(Err(error)) => eprintln!("Artist and album lists not rebuilt yet: {error}"),
            _ => {}
        }
    }
}
