//! A headless server (no embedded "Share on network" host) answers the pairing tools itself, so no shell
//! `burrata-daemon pair` is needed: an invitation with its code and QR text, the sharing status, and the paired devices.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use serde_json::{json, Value};

async fn full(
    daemon: &burrata_daemon::RunningDaemon,
    client: &reqwest::Client,
    name: &str,
    arguments: Value,
) -> Result<Value, Value> {
    let response = client
        .post(format!("http://{}/v1/call", daemon.addr))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"name": name, "arguments": arguments}))
        .send()
        .await
        .unwrap();
    let body: Value = response.json().await.unwrap();
    if body["isError"] == json!(true) {
        Err(body["structuredContent"]["error"].clone())
    } else {
        Ok(body["structuredContent"]["result"].clone())
    }
}

#[tokio::test]
async fn a_headless_server_creates_invitations_and_lists_devices_through_tools() {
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
    let client = reqwest::Client::new();

    // The sharing status answers (it was UNSUPPORTED on a headless server).
    let share = full(&daemon, &client, "get_network_share", json!({}))
        .await
        .unwrap();
    assert_eq!(share["running"], true);
    assert_eq!(share["headless"], true);
    assert_eq!(share["pairedDevices"], 0);

    // An owner invitation: a code, how long it lasts, and a QR to print.
    let invite = full(
        &daemon,
        &client,
        "create_share_invite",
        json!({"role": "owner"}),
    )
    .await
    .unwrap();
    assert_eq!(invite["role"], "owner");
    assert_eq!(invite["singleUse"], true);
    assert_eq!(invite["expiresInSeconds"], 300);
    let code = invite["code"].as_str().unwrap();
    assert!(!code.is_empty());
    assert_eq!(
        invite["display"].as_str().unwrap().replace([' ', '-'], ""),
        code
    );
    // A plain loopback test server has no certificate to pin: the field is present and null.
    assert!(invite.get("fingerprint").is_some());

    // A guest invitation too, reusable for longer.
    let guest = full(
        &daemon,
        &client,
        "create_share_invite",
        json!({"role": "guest"}),
    )
    .await
    .unwrap();
    assert_eq!(guest["role"], "guest");
    assert_eq!(guest["singleUse"], false);
    assert_eq!(guest["expiresInSeconds"], 3600);

    // Bad arguments are refused with a clear error, not UNSUPPORTED.
    let bad = full(
        &daemon,
        &client,
        "create_share_invite",
        json!({"role": "root"}),
    )
    .await
    .unwrap_err();
    assert_eq!(bad["code"], "INVALID_ARGUMENT");

    // The paired-device list answers on this host too (nothing is paired yet).
    let devices = full(&daemon, &client, "list_paired_devices", json!({}))
        .await
        .unwrap();
    assert_eq!(devices["total"], 0);
    assert_eq!(devices["items"], json!([]));
    daemon.shutdown().await;
}

#[tokio::test]
async fn library_pages_need_no_view_or_offset() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let client = reqwest::Client::new();
    for tool in ["list_tracks_page", "ui_list_tracks_page"] {
        let page = full(&daemon, &client, tool, json!({})).await.unwrap();
        assert_eq!(page["total"], 0, "{tool}");
    }
    // A page past the cap names the tool, the maximum and the value.
    let error = full(&daemon, &client, "list_playlists", json!({"limit": 500}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("list_playlists") && message.contains("500"),
        "{message}"
    );
    // delete_playlist is delete_collection under the name an agent guesses.
    let gone = full(
        &daemon,
        &client,
        "delete_playlist",
        json!({"collectionId": "nope"}),
    )
    .await
    .unwrap_err();
    assert_ne!(gone["code"], "UNKNOWN_TOOL");
    daemon.shutdown().await;
}
