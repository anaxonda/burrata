//! The web mappers consume these exact responses from an empty, offline profile.
use burrata_daemon::{start, DaemonConfig};
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_profile_results_match_the_web_recordings() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.speakers = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    let recorded: Value = serde_json::from_str(include_str!(
        "../../burrata-service/data/recorded-results.json"
    ))
    .unwrap();
    for (tool, args) in [
        ("get_autotag_status", json!({"limit": 10})),
        ("analysis_status", json!({"limit": 10})),
        ("list_track_bookmarks", json!({})),
        ("list_download_watches", json!({})),
        ("public_spotify_duration_repair_running", json!({})),
        ("get_backup_job", json!({})),
        ("list_deleted_collections", json!({})),
        ("get_relocate_assets_undo", json!({})),
        (
            "list_remote_playlist_bindings",
            json!({"provider":"spotify"}),
        ),
    ] {
        let actual = burrata_service::handlers::call(&daemon.service.ctx, tool, args)
            .await
            .unwrap_or_else(|e| panic!("{tool}: {}", e.code.as_str()));
        assert_eq!(actual, recorded["results"][tool], "{tool}");
    }
    daemon.shutdown().await;
}
