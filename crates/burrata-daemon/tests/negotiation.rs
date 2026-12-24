//! Version negotiation, the guest tool policy and revocation of in-flight
//! streams and event connections, over the network (HTTPS) listener.
use burrata_core::{
    api_version::{
        ClientInfo, ServerInfo, CLIENT_HEADER, CONTRACT_VERSION, SERVER_HEADER, UPDATE_NEEDED_CODE,
    },
    models::{LocalAsset, Track},
};
use burrata_daemon::{start, tokens::Tier, DaemonConfig, RunningDaemon};
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

struct Net {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

async fn net() -> Net {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    let daemon = start(config).await.unwrap();
    let cert = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let client = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    Net {
        base: format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port()),
        dir,
        daemon,
        client,
    }
}

impl Net {
    async fn call(&self, token: &str, name: &str) -> Value {
        self.client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&json!({"name":name,"arguments":{}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

fn error_code(body: &Value) -> &str {
    body["structuredContent"]["error"]["code"]
        .as_str()
        .unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn every_response_carries_real_version_info_and_old_clients_are_refused() {
    let net = net().await;
    let token = net.daemon.devices.create("laptop", Tier::Read).unwrap().1;
    // An unauthenticated answer carries only the contract range, never the
    // exact app version or build.
    let anonymous = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let public = anonymous
        .headers()
        .get(SERVER_HEADER)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        public.contains("contract=") && public.contains("min-client="),
        "{public}"
    );
    assert!(!public.contains("build="), "{public}");
    assert!(public.contains("app=unknown"), "{public}");
    let authenticated = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(authenticated.status(), 200);
    let server = ServerInfo::parse(
        authenticated
            .headers()
            .get(SERVER_HEADER)
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .unwrap();
    assert_ne!(server.app_version, "0.1.0", "no placeholder version");
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/Cargo.toml"),
    )
    .unwrap();
    assert!(
        manifest.contains(&format!("version = \"{}\"", server.app_version)),
        "the daemon reports the app version"
    );
    assert!(!server.build_id.is_empty());
    assert_eq!(server.contract_version, CONTRACT_VERSION);

    // get_capabilities reports the same identity.
    let capabilities = net.call(&token, "get_capabilities").await;
    let reported = &capabilities["structuredContent"]["result"]["server"];
    assert_eq!(reported["appVersion"], json!(server.app_version));
    assert_eq!(reported["buildId"], json!(server.build_id));
    assert_eq!(reported["contractVersion"], json!(CONTRACT_VERSION));
    assert_eq!(
        reported["minClientContract"],
        json!(server.min_client_contract)
    );

    // A client below the minimum contract gets a clear refusal.
    let old = ClientInfo {
        app_version: "0.0.1".into(),
        build_id: "old".into(),
        contract_version: server.min_client_contract - 1,
    };
    let refused = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .bearer_auth(&token)
        .header(CLIENT_HEADER, old.header_value())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 426);
    assert!(refused.headers().contains_key(SERVER_HEADER));
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["error"]["code"], json!(UPDATE_NEEDED_CODE));
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("Update needed"), "{message}");
    assert!(message.contains(&server.app_version) && message.contains("0.0.1"));

    // A different build with the same contract is served (warning is client side).
    let different = ClientInfo {
        app_version: "9.9.9".into(),
        build_id: "other".into(),
        contract_version: CONTRACT_VERSION,
    };
    let served = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .bearer_auth(&token)
        .header(CLIENT_HEADER, different.header_value())
        .send()
        .await
        .unwrap();
    assert_eq!(served.status(), 200);
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_get_a_safe_settings_subset_and_no_server_private_tools() {
    let net = net().await;
    let guest = net
        .daemon
        .devices
        .create_expiring("guest-abc123", Tier::Read, None)
        .unwrap()
        .1;
    let reader = net.daemon.devices.create("kitchen", Tier::Read).unwrap().1;

    // get_settings: a guest sees only display preferences.
    let guest_settings = net.call(&guest, "get_settings").await;
    assert_eq!(guest_settings["isError"], json!(false), "{guest_settings}");
    let settings = guest_settings["structuredContent"]["result"]
        .as_object()
        .unwrap();
    assert!(settings.contains_key("theme"));
    for key in settings.keys() {
        assert!(
            burrata_daemon::remote::GUEST_SETTINGS_KEYS.contains(&key.as_str()),
            "{key}"
        );
    }
    let owner_settings = net.call(&reader, "get_settings").await;
    assert!(
        owner_settings["structuredContent"]["result"]
            .as_object()
            .unwrap()
            .len()
            > settings.len(),
        "a paired device still sees the full settings"
    );

    // Server-private reads are refused for guests, allowed for devices. (get_cached_track_album and
    // resolve_track_album are gated by the guest's named-track rule instead; see guest_access.)
    for tool in [
        "get_connections",
        "check_dependencies",
        "list_directory_roots",
        "list_saf_library_folders",
        "get_automation_audit",
        "list_backups",
        "catalog_artist_corroborate",
        "catalog_artist_suggestions",
        "match_artist_playback_sources",
        "list_artist_local_assets_page",
        "list_release_owned_tracks",
        "get_autotag_settings",
    ] {
        let denied = net.call(&guest, tool).await;
        assert_eq!(denied["isError"], json!(true), "{tool}");
        assert_eq!(
            error_code(&denied),
            "TOKEN_SCOPE_DENIED",
            "{tool}: {denied}"
        );
        let allowed = net.call(&reader, tool).await;
        assert_ne!(error_code(&allowed), "TOKEN_SCOPE_DENIED", "{tool}");
    }
    // This guest has no switch record, so nothing of the library is shared with it.
    assert_eq!(
        error_code(&net.call(&guest, "library_stats").await),
        "TOKEN_SCOPE_DENIED"
    );

    // Listings and capabilities hide them.
    for path in ["/v1/tools", "/v1/commands"] {
        let listing: Value = net
            .client
            .get(format!("{}{path}", net.base))
            .bearer_auth(&guest)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let names: Vec<&str> = listing["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"library_stats"));
        assert!(names.contains(&"catalog_search_identity_links"));
        assert!(!names.contains(&"catalog_artist_corroborate"));
        assert!(names.contains(&"catalog_artist_suggestions"));
        assert!(!names.contains(&"get_connections") && !names.contains(&"list_backups"));
    }
    let capabilities = net.call(&guest, "get_capabilities").await;
    let tools = capabilities["structuredContent"]["result"]["tools"]
        .as_array()
        .unwrap();
    assert!(tools.iter().all(|tool| {
        let name = tool["name"].as_str().unwrap();
        burrata_service::catalog::registry()
            .lookup(name)
            .is_some_and(burrata_daemon::remote::guest_allows)
    }));
    net.daemon.shutdown().await;
}

fn fake_flac(len: usize) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    bytes.resize(len, 0x5a);
    bytes
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_device_ends_its_open_stream_and_event_connection() {
    let net = net().await;
    let (info, token) = net.daemon.devices.create("tablet", Tier::Read).unwrap();

    // A track big enough that the socket buffers cannot hold all of it.
    let bytes = fake_flac(96 * 1024 * 1024);
    let file = net.dir.path().join("big.flac");
    std::fs::write(&file, &bytes).unwrap();
    let path = file.to_string_lossy().into_owned();
    let item = Track {
        id: "local:big".into(),
        provider: "local".into(),
        provider_id: "big".into(),
        source_url: "local:big".into(),
        title: "Big".into(),
        artist: "Artist".into(),
        duration_seconds: Some(600.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    let store = &net.daemon.service.ctx.store;
    store.save_track(&item).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-big".into(),
            recording_id: "local:big".into(),
            path,
            hash: format!("{:x}", Sha256::digest(&bytes)),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(600.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track: item,
        })
        .unwrap();

    // Open both connections and read a little from each.
    let stream_client = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(
            reqwest::Certificate::from_pem(
                &std::fs::read(net.dir.path().join("tls/cert.pem")).unwrap(),
            )
            .unwrap(),
        )
        .build()
        .unwrap();
    let response = stream_client
        .get(format!("{}/v1/stream/local:big", net.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut body = response.bytes_stream();
    let mut received = body.next().await.unwrap().unwrap().len();

    let events = stream_client
        .get(format!("{}/v1/events", net.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), 200);
    let mut sse = events.bytes_stream();

    // Revoke through the same store the CLI/admin API uses.
    net.daemon.devices.revoke(&info.id).unwrap();

    // The event stream ends promptly (not after the next heartbeat or never).
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match sse.next().await {
                None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the event connection must close on revoke");

    // The audio stream is cut short instead of finishing the track.
    let cut = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match body.next().await {
                None | Some(Err(_)) => break,
                Some(Ok(chunk)) => received += chunk.len(),
            }
        }
    })
    .await;
    assert!(cut.is_ok(), "the stream must stop on revoke");
    assert!(
        received < bytes.len(),
        "the stream was cut short ({received} of {} bytes)",
        bytes.len()
    );

    // New requests are refused too.
    let refused = net
        .client
        .get(format!("{}/v1/stream/local:big", net.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    net.daemon.shutdown().await;
}
