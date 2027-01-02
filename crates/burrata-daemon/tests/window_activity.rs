//! Which callers keep an idle player awake. One test: the time of the last use is the process's.
use burrata_daemon::{last_activity, start, tokens::Tier, DaemonConfig, RunningDaemon};
use reqwest::Client;
use serde_json::json;
use std::{path::Path, time::Duration};

async fn daemon(dir: &Path, window_access: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = window_access;
    start(config).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_authenticated_owner_keeps_the_player_awake() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = daemon(dir.path(), true).await;
    let base = format!("http://{}", daemon.addr);
    let http = Client::new();
    let (_, reader) = daemon.devices.create("made-up reader", Tier::Read).unwrap();
    let before = last_activity();
    tokio::time::sleep(Duration::from_millis(20)).await;
    for token in [None, Some("wrong"), Some(daemon.tokens.read_only.as_str())] {
        let mut request = http.get(format!("{base}/v1/tools"));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.unwrap();
        http.post(format!("{base}/v1/call"))
            .json(&json!({"name": "get_settings", "arguments": {}}))
            .send()
            .await
            .unwrap();
    }
    assert_eq!(last_activity(), before);
    let reply = http
        .get(format!("{base}/v1/tools"))
        .bearer_auth(&daemon.tokens.full)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert!(last_activity() > before);
    // A paired device of the owner counts as well.
    let seen = last_activity();
    tokio::time::sleep(Duration::from_millis(20)).await;
    http.post(format!("{base}/v1/call"))
        .bearer_auth(&reader)
        .json(&json!({"name": "get_settings", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert!(last_activity() > seen);
    daemon.shutdown().await;
}
