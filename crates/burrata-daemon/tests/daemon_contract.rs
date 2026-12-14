//! Runs the shared surface contract against an in-process daemon (temp data
//! dir, seeded store, no playback engine).
mod contract;

use burrata_core::models::Track;
use burrata_daemon::{start, DaemonConfig};
use contract::{Target, SEEDED_ARTIST, SEEDED_TITLE};

pub fn seeded_track() -> Track {
    Track {
        id: "local:contract-1".into(),
        provider: "local".into(),
        provider_id: "contract-1".into(),
        source_url: "https://example.test/contract-1".into(),
        title: SEEDED_TITLE.into(),
        artist: SEEDED_ARTIST.into(),
        duration_seconds: Some(200.0),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_satisfies_the_surface_contract() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .save_track(&seeded_track())
        .unwrap();
    let target = Target {
        base: format!("http://{}", daemon.addr),
        full_token: daemon.tokens.full.clone(),
        read_token: daemon.tokens.read_only.clone(),
        headless: true,
    };
    contract::run(&target).await;
    daemon.shutdown().await;
    assert!(!dir.path().join("automation.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_files_match_the_apps_format() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    for (name, token) in [
        ("automation.json", daemon.tokens.full.clone()),
        ("automation-read.json", daemon.tokens.read_only.clone()),
    ] {
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(name)).unwrap()).unwrap();
        assert_eq!(file["token"], token);
        assert_eq!(
            file["url"],
            format!("http://127.0.0.1:{}/automation", daemon.addr.port())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name} is owner-only");
        }
    }
    assert_ne!(daemon.tokens.full, daemon.tokens.read_only);
    daemon.shutdown().await;
}

#[tokio::test]
async fn non_loopback_listen_needs_allow_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    let error = start(config.clone()).await.err().expect("refused");
    assert!(error.contains("--allow-network"), "{error}");
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    let daemon = start(config).await.unwrap();
    daemon.shutdown().await;
}

#[tokio::test]
async fn second_daemon_on_the_same_data_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let first = start(config.clone()).await.unwrap();
    let error = start(config).await.err().expect("locked");
    assert!(error.contains("already uses"), "{error}");
    first.shutdown().await;
}
