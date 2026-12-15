//! Headless setup: music folder through `update_settings`, remote management
//! enabled from the server side, and the file credential store.
use burrata_daemon::{start, DaemonConfig};
use serde_json::{json, Value};

async fn call(base: &str, token: &str, name: &str, arguments: Value) -> Value {
    reqwest::Client::new()
        .post(format!("{base}/v1/call"))
        .bearer_auth(token)
        .json(&json!({"name":name,"arguments":arguments}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn daemon(
    configure: impl FnOnce(&mut DaemonConfig),
) -> (burrata_daemon::RunningDaemon, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    configure(&mut config);
    (start(config).await.unwrap(), dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_daemon_sets_a_validated_music_directory() {
    let (daemon, dir) = daemon(|config| config.remote_manage = true).await;
    let base = format!("http://{}", daemon.addr);
    let token = daemon.tokens.full.clone();
    // A fresh headless daemon has no folder picker: it starts with a working default
    // under its data directory instead of refusing every download.
    let default = daemon.service.ctx.store.settings().unwrap().music_directory;
    let expected_default = std::fs::canonicalize(dir.path().join("data").join("music")).unwrap();
    assert_eq!(std::path::Path::new(&default), expected_default.as_path());
    assert!(expected_default.is_dir());
    let music = dir.path().join("chosen-library");
    std::fs::create_dir_all(&music).unwrap();
    let canonical = std::fs::canonicalize(&music).unwrap();

    let dry = call(
        &base,
        &token,
        "update_settings",
        json!({"settings":{"musicDirectory":music.to_str().unwrap()},"dryRun":true}),
    )
    .await;
    assert_eq!(dry["isError"], false, "{dry}");
    assert_eq!(
        daemon.service.ctx.store.settings().unwrap().music_directory,
        default,
        "a dry run changes nothing"
    );

    let set = call(
        &base,
        &token,
        "update_settings",
        json!({"settings":{"musicDirectory":music.to_str().unwrap()}}),
    )
    .await;
    assert_eq!(set["isError"], false, "{set}");
    assert_eq!(
        daemon.service.ctx.store.settings().unwrap().music_directory,
        canonical.to_str().unwrap()
    );
    assert_eq!(std::fs::read_dir(&music).unwrap().count(), 0);

    for bad in ["relative", "/definitely/not/here", "/"] {
        let refused = call(
            &base,
            &token,
            "update_settings",
            json!({"settings":{"musicDirectory":bad}}),
        )
        .await;
        assert_eq!(refused["isError"], true, "{bad}: {refused}");
    }
    let tool = call(
        &base,
        &token,
        "update_settings",
        json!({"settings":{"ytDlpPath":"/bin/true"}}),
    )
    .await;
    assert_eq!(tool["isError"], true, "{tool}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_manage_on_the_server_turns_the_manage_switch_on() {
    let (off, _dir) = daemon(|_| {}).await;
    let base = format!("http://{}", off.addr);
    let denied = call(
        &base,
        &off.tokens.full,
        "update_settings",
        json!({"settings":{"theme":"light"}}),
    )
    .await;
    assert_eq!(denied["isError"], true, "{denied}");
    assert!(
        denied.to_string().contains("manage permission is disabled"),
        "{denied}"
    );
    off.shutdown().await;

    let (on, _dir) = daemon(|config| config.remote_manage = true).await;
    let base = format!("http://{}", on.addr);
    let allowed = call(
        &base,
        &on.tokens.full,
        "update_settings",
        json!({"settings":{"theme":"light"}}),
    )
    .await;
    assert_eq!(allowed["isError"], false, "{allowed}");
    on.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secrets_file_keeps_connector_credentials_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = dir.path().join("vault").join("creds.enc");
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.remote_manage = true;
    config.secrets_file = Some(secrets.clone());
    let daemon = start(config).await.unwrap();
    let base = format!("http://{}", daemon.addr);
    let needle = format!("{}-{}", "lidarr", "value-9f3a");
    let secret = needle.as_str();
    let saved = call(
        &base,
        &daemon.tokens.full,
        "save_library_connectors",
        json!({"lidarrApiKey":secret}),
    )
    .await;
    // The credential must have gone to the file store, never to the OS keyring.
    assert!(secrets.is_file(), "{saved}");
    let raw = std::fs::read(&secrets).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains(secret));
    assert!(!saved.to_string().contains(secret));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secrets).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let key = dir.path().join("vault").join("creds.enc.key");
        assert_eq!(
            std::fs::metadata(key).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    daemon.shutdown().await;
}
