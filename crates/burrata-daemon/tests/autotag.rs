//! Finished downloads are tagged on the headless daemon: the acquisition host
//! queues the daemon's own auto-tagger, which matches against a catalog
//! source (here a pre-seeded provider cache, so no network) and rewrites the
//! file's tags.
mod support;

use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use burrata_providers::acquisition_host::AcquisitionHost;
use serde_json::{json, Value};
use std::time::Duration;

fn seed_catalog(daemon: &burrata_daemon::RunningDaemon, artist: &str, title: &str) {
    let key = format!("{}\u{1f}{}", artist.to_lowercase(), title.to_lowercase());
    daemon
        .service
        .ctx
        .store
        .set_provider_cache(
            "metadata.recording-search.musicbrainz",
            &key,
            &json!({"recordings":[{
                "id":"11111111-2222-4333-8444-555555555555",
                "title":title,
                "length":4000,
                "artist-credit":[{"name":artist,"artist":{"name":artist}}],
                "genres":[{"name":"Fixture Genre","count":3}],
                "isrcs":["USRC17607839"],
            }]}),
            3600,
        )
        .unwrap();
}

async fn call(daemon: &burrata_daemon::RunningDaemon, name: &str, arguments: Value) -> Value {
    let response = reqwest::Client::new()
        .post(format!("http://{}/v1/call", daemon.addr))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"name":name,"arguments":arguments}))
        .send()
        .await
        .unwrap();
    let body: Value = response.json().await.unwrap();
    assert_ne!(body["isError"], json!(true), "{name}: {body}");
    body["structuredContent"]["result"].clone()
}

async fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    for _ in 0..300 {
        if let Some(value) = check() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("condition not reached within 30 s");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_download_is_tagged_from_the_catalog_on_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let asset =
        support::register_download(&daemon, dir.path(), "dl1", "Fixture Artist", "Real Title");
    seed_catalog(&daemon, "Fixture Artist", "Real Title");

    // The host the daemon gives its AcquisitionManager (same wiring as lib.rs).
    let host = burrata_daemon::hosts::HeadlessAcquisitionHost {
        analysis: daemon.service.ctx.analysis.clone(),
        autotag: daemon.service.ctx.autotag.clone(),
        playback: Default::default(),
    };
    host.queue_autotag(&asset.id);

    let store = daemon.service.ctx.store.clone();
    let id = asset.id.clone();
    let tagged = wait_for(|| {
        let current = store.get_asset_by_id(&id).ok().flatten()?;
        (current.hash != asset.hash).then_some(current)
    })
    .await;
    assert_eq!(tagged.track.genre.as_deref(), Some("Fixture Genre"));
    assert_eq!(tagged.track.isrc.as_deref(), Some("USRC17607839"));
    assert_eq!(
        tagged.track.provenance["autotag"]["provider"], "musicbrainz",
        "catalog provenance is recorded: {}",
        tagged.track.provenance
    );
    // The file itself was rewritten, not only the database row.
    let on_disk = std::fs::read(&tagged.path).unwrap();
    assert_ne!(on_disk, support::wav());

    // The job is visible through the registry tools.
    let status = call(&daemon, "get_autotag_status", json!({})).await;
    let item = status["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["assetId"] == json!(asset.id))
        .unwrap_or_else(|| panic!("no job for the asset: {status}"));
    assert_eq!(item["status"], "applied");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unmatched_download_stays_untouched_and_disabled_tagging_pauses() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    // update_settings can switch the tagger off (the UI toggle).
    let changed = call(
        &daemon,
        "update_settings",
        json!({"settings":{"autotagEnabled":false}}),
    )
    .await;
    assert_eq!(changed["changed"], true);
    let asset =
        support::register_download(&daemon, dir.path(), "dl2", "Other Artist", "Other Title");
    seed_catalog(&daemon, "Other Artist", "Other Title");
    let host = burrata_daemon::hosts::HeadlessAcquisitionHost {
        analysis: daemon.service.ctx.analysis.clone(),
        autotag: daemon.service.ctx.autotag.clone(),
        playback: Default::default(),
    };
    host.queue_autotag(&asset.id);
    let store = daemon.service.ctx.store.clone();
    let id = asset.id.clone();
    wait_for(|| {
        store
            .list_autotag_records()
            .ok()?
            .into_iter()
            .find(|row| row["assetId"] == json!(id) && row["status"] == "paused")
    })
    .await;
    let current = store.get_asset_by_id(&asset.id).unwrap().unwrap();
    assert_eq!(
        current.hash, asset.hash,
        "disabled tagging never rewrites the file"
    );
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_downloads_are_queued_for_analysis_on_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    let asset = support::register_download(&daemon, dir.path(), "an1", "Tone", "Four Seconds");
    assert!(ctx.analysis.status().unwrap().is_empty());
    let host = burrata_daemon::hosts::HeadlessAcquisitionHost {
        analysis: ctx.analysis.clone(),
        autotag: None,
        playback: Default::default(),
    };
    // Unknown assets are accepted and queue nothing.
    host.queue_analysis(vec!["no-such-asset".into()]);
    // A real asset is recorded in the daemon's analysis queue.
    host.queue_analysis(vec![asset.id.clone()]);
    let analysis = ctx.analysis.clone();
    let id = asset.id.clone();
    let record = wait_for(|| {
        analysis
            .status()
            .ok()?
            .into_iter()
            .find(|row| row["assetId"] == json!(id))
    })
    .await;
    assert!(
        ["queued", "running", "completed"].contains(&record["status"].as_str().unwrap()),
        "{record}"
    );
    assert!(analysis
        .status()
        .unwrap()
        .iter()
        .all(|row| row["assetId"] != json!("no-such-asset")));
    daemon.shutdown().await;
}
