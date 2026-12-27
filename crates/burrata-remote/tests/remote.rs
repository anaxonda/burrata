//! Pairing, certificate pinning, calls, events and the audio proxy against a
//! real in-process daemon on its TLS listener (self-signed certificate).
use burrata_core::{
    event_sink::EventSink,
    models::{LocalAsset, Track},
};
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_remote::{
    client::RemoteError, pairing::PairingPayload, pin::probe_fingerprint, proxy::AudioProxy,
    Connection, Fingerprint, RemoteClient,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};

struct Server {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    address: String,
    fingerprint: Fingerprint,
    loopback: reqwest::Client,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    let daemon = start(config).await.unwrap();
    let address = format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port());
    let fingerprint = Fingerprint::parse(daemon.tls_fingerprint.as_ref().unwrap()).unwrap();
    Server {
        dir,
        daemon,
        address,
        fingerprint,
        loopback: reqwest::Client::new(),
    }
}

impl Server {
    async fn invitation(&self, role: &str) -> Value {
        let response = self
            .loopback
            .post(format!("http://{}/v1/web/invitations", self.daemon.addr))
            .bearer_auth(&self.daemon.tokens.full)
            .json(&json!({"role": role}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        response.json().await.unwrap()
    }

    async fn pair(&self) -> (RemoteClient, String) {
        let code = self.invitation("owner").await["code"]
            .as_str()
            .unwrap()
            .to_owned();
        let device = RemoteClient::pair(&self.address, Some(self.fingerprint), &code, "Test app")
            .await
            .unwrap();
        let client = RemoteClient::new(&Connection {
            address: self.address.clone(),
            fingerprint: Some(self.fingerprint),
            token: device.token.clone(),
        })
        .unwrap();
        (client, device.device_id)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_link_parses_and_pairing_returns_a_token_that_calls_tools() {
    let server = server().await;
    let invitation = server.invitation("owner").await;
    let link = invitation["appLink"]
        .as_str()
        .expect("owner invitations carry an app link");
    let payload = PairingPayload::parse(link).unwrap();
    assert_eq!(payload.fingerprint, Some(server.fingerprint));
    assert!(!payload.addresses.is_empty());
    assert!(payload
        .addresses
        .iter()
        .all(|a| a.starts_with("https://") || a.starts_with("http://127.0.0.1")));
    assert_eq!(payload.code, invitation["code"].as_str().unwrap());
    // The printed fingerprint is the pinned certificate.
    assert_eq!(
        invitation["fingerprint"].as_str().unwrap(),
        server.fingerprint.to_string()
    );
    // Guest invitations never carry an app link.
    assert!(server.invitation("guest").await["appLink"].is_null());

    // The probe shows what the daemon presents (what the app asks the user to confirm).
    let port = server.daemon.network_addr.unwrap().port();
    let probed = tokio::task::spawn_blocking(move || probe_fingerprint("127.0.0.1", port))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(probed, server.fingerprint);

    let device = RemoteClient::pair(
        &server.address,
        Some(payload.fingerprint.unwrap()),
        &payload.code,
        "Test app",
    )
    .await
    .unwrap();
    assert!(device.token.starts_with("brt_"), "{device:?}");
    assert_eq!(device.tier, "control");
    assert!(device.name.starts_with("Test app"));
    assert!(!format!("{device:?}").contains(&device.token));
    let client = RemoteClient::new(&Connection {
        address: server.address.clone(),
        fingerprint: Some(server.fingerprint),
        token: device.token.clone(),
    })
    .unwrap();
    let stats = client.call_tool("library_stats", json!({})).await.unwrap();
    assert!(stats.is_object(), "{stats}");
    // The code was single use.
    let again = RemoteClient::pair(
        &server.address,
        Some(server.fingerprint),
        &payload.code,
        "x",
    )
    .await;
    assert!(
        matches!(again, Err(RemoteError::Daemon { ref code, .. }) if code == "INVALID_CODE"),
        "{again:?}"
    );
    server.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_pin_wrong_code_guest_code_and_a_bad_token_are_refused() {
    let server = server().await;
    let wrong = Fingerprint([7; 32]);
    let code = server.invitation("owner").await["code"]
        .as_str()
        .unwrap()
        .to_owned();
    // Wrong pin: the TLS handshake fails before anything (the code) is sent.
    assert_eq!(
        RemoteClient::pair(&server.address, Some(wrong), &code, "x")
            .await
            .unwrap_err(),
        RemoteError::PinMismatch
    );
    // ...and the code is still good for the right pin.
    let wrong_code =
        RemoteClient::pair(&server.address, Some(server.fingerprint), "ZZZZZZZZ", "x").await;
    assert!(
        matches!(wrong_code, Err(RemoteError::Daemon { ref code, .. }) if code == "INVALID_CODE")
    );
    RemoteClient::pair(&server.address, Some(server.fingerprint), &code, "x")
        .await
        .unwrap();
    // https needs a pin at all.
    assert!(matches!(
        RemoteClient::pair(&server.address, None, &code, "x").await,
        Err(RemoteError::Invalid(_))
    ));
    // Guest codes are for browsers.
    let guest = server.invitation("guest").await["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let refused = RemoteClient::pair(&server.address, Some(server.fingerprint), &guest, "x").await;
    assert!(
        matches!(refused, Err(RemoteError::Daemon { ref code, .. }) if code == "GUEST_CODE"),
        "{refused:?}"
    );

    // A paired client with a wrong pin never sends its token; a revoked or bad token is Unauthorized.
    let (client, device_id) = server.pair().await;
    let pinned_wrong = RemoteClient::new(&Connection {
        address: server.address.clone(),
        fingerprint: Some(wrong),
        token: "brt_token".into(),
    })
    .unwrap();
    assert_eq!(
        pinned_wrong
            .call_tool("library_stats", json!({}))
            .await
            .unwrap_err(),
        RemoteError::PinMismatch
    );
    let bad = RemoteClient::new(&Connection {
        address: server.address.clone(),
        fingerprint: Some(server.fingerprint),
        token: "brt_notatoken".into(),
    })
    .unwrap();
    assert_eq!(
        bad.call_tool("library_stats", json!({})).await.unwrap_err(),
        RemoteError::Unauthorized
    );
    server.daemon.devices.revoke(&device_id).unwrap();
    assert_eq!(
        client
            .call_tool("library_stats", json!({}))
            .await
            .unwrap_err(),
        RemoteError::Unauthorized
    );
    server.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_are_limited_to_daemon_api_paths_and_methods() {
    let server = server().await;
    let (client, _) = server.pair().await;
    for target in [
        "/etc/passwd",
        "/v1/../automation/call",
        "//evil.example/v1/x",
        "/v1/call#x",
        "/v1/ca ll",
        "http://evil.example/v1/call",
    ] {
        assert!(
            matches!(
                client.fetch("GET", target, None).await,
                Err(RemoteError::Invalid(_))
            ),
            "{target}"
        );
    }
    assert!(matches!(
        client.fetch("DELETE", "/v1/tools", None).await,
        Err(RemoteError::Invalid(_))
    ));
    let tools = client.fetch("GET", "/v1/tools", None).await.unwrap();
    assert_eq!(tools.status, 200);
    // Plain http is only for loopback and https always needs a pin.
    assert!(matches!(
        RemoteClient::new(&Connection {
            address: "http://10.0.0.2:7878".into(),
            fingerprint: None,
            token: "t".into()
        }),
        Err(RemoteError::Invalid(_))
    ));
    assert!(matches!(
        RemoteClient::new(&Connection {
            address: "https://10.0.0.2:7878".into(),
            fingerprint: None,
            token: "t".into()
        }),
        Err(RemoteError::Invalid(_))
    ));
    server.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_arrive_over_the_pinned_stream() {
    let server = server().await;
    let (client, _) = server.pair().await;
    let mut stream = client.events("library-changed", Some(0)).await.unwrap();
    server
        .daemon
        .bus
        .emit_json("library-changed", json!({"title": "kept"}));
    let event = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = stream.next().await.unwrap().expect("stream stays open");
            if event.data.contains("kept") {
                return event;
            }
        }
    })
    .await
    .expect("event within 10 s");
    let parsed: Value = serde_json::from_str(&event.data).unwrap();
    assert_eq!(parsed["name"], "library-changed");
    server.daemon.shutdown().await;
}

fn fake_flac(len: usize) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    bytes.extend((0..len - 4).map(|i| (i % 251) as u8));
    bytes
}

fn seed(server: &Server, id: &str, bytes: &[u8], codec: &str) {
    let path = server.dir.path().join(format!("{id}.bin"));
    std::fs::write(&path, bytes).unwrap();
    let path = path.to_string_lossy().into_owned();
    let track = Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        source_url: format!("local:{id}"),
        title: "Tone".into(),
        artist: "Maker".into(),
        duration_seconds: Some(2.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    let store = &server.daemon.service.ctx.store;
    store.save_track(&track).unwrap();
    store
        .save_asset(&LocalAsset {
            id: format!("asset-{id}"),
            recording_id: track.id.clone(),
            path,
            hash: format!("{:x}", Sha256::digest(bytes)),
            source_codec: codec.into(),
            final_codec: codec.into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(2.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loopback_proxy_streams_ranges_and_refuses_everything_else() {
    let server = server().await;
    let (client, _) = server.pair().await;
    let bytes = fake_flac(10_000);
    seed(&server, "t1", &bytes, "flac");
    let proxy = AudioProxy::start(Arc::new(client)).await.unwrap();
    let http = reqwest::Client::new();
    let url = proxy.url_for("/v1/stream/local:t1").unwrap();
    assert!(url.starts_with("http://127.0.0.1:") && url.contains("/remote-audio/"));
    assert!(!url.contains("brt_"));

    let head = http.head(&url).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-length"], "10000");
    let ranged = http
        .get(&url)
        .header("range", "bytes=100-199")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), 206);
    assert_eq!(ranged.headers()["content-range"], "bytes 100-199/10000");
    assert_eq!(ranged.bytes().await.unwrap().as_ref(), &bytes[100..200]);
    let whole = http.get(&url).send().await.unwrap();
    assert_eq!(whole.bytes().await.unwrap().as_ref(), bytes.as_slice());

    // Without the secret, with another method, or for a non-audio path: refused.
    let bare = format!(
        "http://{}/v1/stream/local:t1",
        url.split('/').nth(2).unwrap()
    );
    assert_eq!(http.get(&bare).send().await.unwrap().status(), 404);
    assert_eq!(http.post(&url).send().await.unwrap().status(), 405);
    assert!(proxy.url_for("/v1/call").is_err());
    assert!(proxy.url_for("/v1/stream/../call").is_err());
    let call = format!("{}/v1/call", proxy.base());
    assert_eq!(http.get(&call).send().await.unwrap().status(), 404);
    // Missing track: the daemon's 404 reaches the decoder.
    let missing = proxy.url_for("/v1/stream/local:nope").unwrap();
    assert_eq!(http.get(&missing).send().await.unwrap().status(), 404);
    server.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn burrata_daemon_pair_prints_a_link_the_app_can_redeem() {
    let server = server().await;
    let data_dir = server.dir.path().join("data");
    let printed = tokio::task::spawn_blocking(move || {
        burrata_daemon::admin::run_web_command(&data_dir, "pair", &[])
    })
    .await
    .unwrap()
    .unwrap();
    // One link, not two: the https link carries the pin and the code.
    assert_eq!(
        printed.matches("burrata://").count() + printed.matches("#pair=").count(),
        1,
        "{printed}"
    );
    assert!(!printed.contains("Burrata app (Settings"), "{printed}");
    // The pasted block (as a user copies it) parses to a payload that pairs.
    let payload = PairingPayload::parse(&printed).unwrap();
    // Paired at the link's own address: under a host name the server may already serve its CA-issued
    // certificate, and then the link carries that one's pin instead of the self-signed one's.
    assert!(payload.fingerprint.is_some());
    let device = RemoteClient::pair(
        &payload.addresses[0],
        payload.fingerprint,
        &payload.code,
        "Test app",
    )
    .await
    .unwrap();
    assert!(device.token.starts_with("brt_"));
    server.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_reports_server_versions_and_refuses_an_incompatible_pair() {
    use burrata_core::api_version::{ClientInfo, Compatibility, CONTRACT_VERSION};
    let server = server().await;
    let (client, _) = server.pair().await;
    // A call records the server's real identity; no placeholder version.
    client.call_tool("library_stats", json!({})).await.unwrap();
    let info = client.server_info().expect("the server identified itself");
    assert_ne!(info.app_version, "0.1.0");
    assert_eq!(info.contract_version, CONTRACT_VERSION);
    // Same contract, different build: a soft warning, calls still work.
    let (different, _) = server.pair().await;
    let different = different.with_client_info(ClientInfo {
        app_version: "9.9.9".into(),
        build_id: "other".into(),
        contract_version: CONTRACT_VERSION,
    });
    different
        .call_tool("library_stats", json!({}))
        .await
        .unwrap();
    assert!(matches!(
        different.compatibility(),
        Compatibility::Warning(_)
    ));
    // A client contract above the server's: update needed, with both versions.
    let (newer, _) = server.pair().await;
    let newer = newer.with_client_info(ClientInfo {
        app_version: "9.9.9".into(),
        build_id: "other".into(),
        contract_version: CONTRACT_VERSION + 1,
    });
    let error = newer
        .call_tool("library_stats", json!({}))
        .await
        .unwrap_err();
    let RemoteError::UpdateNeeded(message) = error else {
        panic!("expected an update-needed error, got {error:?}")
    };
    assert!(message.starts_with("Update needed"), "{message}");
    assert!(
        message.contains(&info.app_version) && message.contains("9.9.9"),
        "{message}"
    );
}
