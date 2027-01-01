//! The network listener: HTTPS only with a pinned self-signed certificate,
//! device tokens by tier, remote-manage gating, two-step deletions,
//! catastrophic refusal, audit with token names and event stripping.
use burrata_core::event_sink::EventSink;
use burrata_core::models::Track;
use burrata_daemon::{
    service::PERMISSIONS_KEY, start, tls::fingerprint_of, tokens::Tier, DaemonConfig, RunningDaemon,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

struct Net {
    _dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

async fn net(remote_manage: bool) -> Net {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    config.remote_manage = remote_manage;
    let daemon = start(config).await.unwrap();
    // The user's own manage switch is a separate, local gate.
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    daemon
        .service
        .ctx
        .store
        .save_track(&burrata_core::models::Track {
            id: "local:remote-1".into(),
            provider: "local".into(),
            provider_id: "remote-1".into(),
            source_url: "https://example.test/remote-1".into(),
            title: "Remote Song".into(),
            artist: "Remote Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        })
        .unwrap();
    let cert = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let client = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let port = daemon.network_addr.unwrap().port();
    Net {
        base: format!("https://127.0.0.1:{port}"),
        _dir: dir,
        daemon,
        client,
    }
}

impl Net {
    fn mint(&self, name: &str, tier: Tier) -> String {
        self.daemon.devices.create(name, tier).unwrap().1
    }

    async fn call_body(&self, token: &str, body: Value) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            Err(body["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap()
                .to_owned())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }

    async fn call(&self, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
        self.call_body(token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn tool_names(&self, token: &str) -> Vec<String> {
        let listing: Value = self
            .client
            .get(format!("{}/v1/tools", self.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        listing["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_network_listener_is_https_only_and_pinned() {
    let net = net(false).await;
    // The fingerprint the daemon prints is the SHA-256 of the served cert.
    let der = {
        use rustls::pki_types::{pem::PemObject, CertificateDer};
        CertificateDer::from_pem_file(net._dir.path().join("tls/cert.pem")).unwrap()
    };
    let fingerprint = net.daemon.tls_fingerprint.clone().unwrap();
    assert_eq!(fingerprint, fingerprint_of(der.as_ref()));
    assert_eq!(
        burrata_daemon::tls::read_fingerprint(net._dir.path()).unwrap(),
        fingerprint
    );
    // HTTPS works; plain HTTP to the network port does not.
    let unauthenticated = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), 401);
    let plain = reqwest::Client::new()
        .get(format!(
            "http://127.0.0.1:{}/v1/tools",
            net.daemon.network_addr.unwrap().port()
        ))
        .bearer_auth(&net.daemon.tokens.full)
        .send()
        .await;
    assert!(plain.is_err(), "no plaintext on the network port");
    // A client that trusts a different certificate refuses the connection.
    let other = tempfile::tempdir().unwrap();
    let other_identity =
        burrata_daemon::tls::load_or_create(other.path(), vec!["127.0.0.1".into()]).unwrap();
    assert_ne!(other_identity.fingerprint, fingerprint);
    let stranger = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(
            reqwest::Certificate::from_pem(
                &std::fs::read(other.path().join("tls/cert.pem")).unwrap(),
            )
            .unwrap(),
        )
        .build()
        .unwrap();
    assert!(stranger
        .get(format!("{}/v1/tools", net.base))
        .send()
        .await
        .is_err());
    // The loopback discovery tokens do not work over the network; device
    // tokens do not work on the loopback listener.
    for token in [&net.daemon.tokens.full, &net.daemon.tokens.read_only] {
        let response = net
            .client
            .get(format!("{}/v1/tools", net.base))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "discovery token refused remotely");
    }
    let device = net.mint("tv", Tier::Read);
    assert_eq!(
        net.client
            .get(format!("{}/v1/tools", net.base))
            .bearer_auth(&device)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let local = reqwest::Client::new()
        .get(format!("http://{}/v1/tools", net.daemon.addr))
        .bearer_auth(&device)
        .send()
        .await
        .unwrap();
    // A paired device's bearer also works on the loopback listener (the browser companion on the
    // same phone uses it); its tier still limits what it may call.
    assert_eq!(local.status(), 200);
    let local_ok = reqwest::Client::new()
        .get(format!("http://{}/v1/tools", net.daemon.addr))
        .bearer_auth(&net.daemon.tokens.full)
        .send()
        .await
        .unwrap();
    assert_eq!(local_ok.status(), 200);
    // The token routes exist only on the loopback listener.
    let tokens_route = net
        .client
        .get(format!("{}/v1/tokens", net.base))
        .bearer_auth(&device)
        .send()
        .await
        .unwrap();
    assert_eq!(tokens_route.status(), 404);
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tiers_limit_what_a_device_token_can_call() {
    let net = net(true).await;
    let read = net.mint("read-device", Tier::Read);
    let control = net.mint("control-device", Tier::Control);
    let manage = net.mint("manage-device", Tier::Manage);
    // Listings follow the tier.
    let read_tools = net.tool_names(&read).await;
    let control_tools = net.tool_names(&control).await;
    let manage_tools = net.tool_names(&manage).await;
    assert!(read_tools.contains(&"library_stats".to_owned()));
    assert!(!read_tools.contains(&"pause_playback".to_owned()));
    assert!(control_tools.contains(&"pause_playback".to_owned()));
    assert!(!control_tools.contains(&"create_track_bookmark".to_owned()));
    assert!(manage_tools.contains(&"create_track_bookmark".to_owned()));
    // Calls follow it too.
    assert!(net.call(&read, "library_stats", json!({})).await.is_ok());
    assert_eq!(
        net.call(&read, "create_playlist", json!({"name":"x"}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert!(net
        .call(&control, "create_playlist", json!({"name":"From phone"}))
        .await
        .is_ok());
    assert_eq!(
        net.call(
            &control,
            "create_track_bookmark",
            json!({"trackId":"local:remote-1","positionSeconds":3})
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert!(net
        .call(
            &manage,
            "create_track_bookmark",
            json!({"trackId":"local:remote-1","positionSeconds":3})
        )
        .await
        .is_ok());
    // capabilities are narrowed to the caller.
    let capabilities = net
        .call(&control, "get_capabilities", json!({}))
        .await
        .unwrap();
    assert_eq!(capabilities["credentialScope"], "control");
    assert_eq!(capabilities["remote"], true);
    assert!(!capabilities["tools"]
        .to_string()
        .contains("create_track_bookmark"));
    // Network clients never see local paths or provenance, even when they
    // may call control tools.
    assert_eq!(
        net.call(
            &control,
            "query_tracks",
            json!({"query":"Remote","fields":["title","localPath"]})
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    // Revoking takes effect at once.
    let info = net
        .daemon
        .devices
        .list()
        .unwrap()
        .into_iter()
        .find(|info| info.name == "read-device")
        .unwrap();
    net.daemon.devices.revoke(&info.id).unwrap();
    let revoked = net
        .client
        .get(format!("{}/v1/tools", net.base))
        .bearer_auth(&read)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), 401);
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn paired_playback_and_playlist_editing_are_independent() {
    use burrata_daemon::{
        device_access::DevicePermissions,
        guest_access::{PlaybackAccess, PlaylistAccess},
    };

    let net = net(false).await;
    let (device, token) = net
        .daemon
        .devices
        .create("phone-switches", Tier::Control)
        .unwrap();
    let playback_calls = [
        ("playback_command", json!({"command":{"action":"pause"}})),
        ("set_pause_after", json!({"target":"clear"})),
    ];

    for (playback, edits) in [
        (PlaybackAccess::None, true),
        (PlaybackAccess::Queue, true),
        (PlaybackAccess::Full, false),
        (PlaybackAccess::Full, true),
    ] {
        let mut permissions = DevicePermissions::default();
        permissions.shared.playback = playback;
        if edits {
            permissions.shared.edit_playlists = PlaylistAccess::all();
        }
        net.daemon
            .devices
            .set_permissions(&device.id, permissions)
            .unwrap();

        let tools = net.tool_names(&token).await;
        let capabilities = net
            .call(&token, "get_capabilities", json!({}))
            .await
            .unwrap();
        let capability_tools = capabilities["tools"].as_array().unwrap();
        let is_visible = |name: &str, expected: bool| {
            assert_eq!(tools.iter().any(|tool| tool == name), expected, "{name}");
            assert_eq!(
                capability_tools.iter().any(|tool| tool["name"] == name),
                expected,
                "{name}"
            );
        };
        let full = playback == PlaybackAccess::Full;
        for (name, arguments) in &playback_calls {
            is_visible(name, full);
            let error = net.call(&token, name, arguments.clone()).await.unwrap_err();
            // An allowed call reaches the no-speakers daemon, which cannot play.
            assert_eq!(
                error,
                if full {
                    "UNSUPPORTED"
                } else {
                    "TOKEN_SCOPE_DENIED"
                },
                "{name}"
            );
        }
        for name in [
            "add_tracks_to_playlist",
            "append_playlist_entries",
            "move_playlist_entry",
            "rename_collection",
            "add_to_collection",
        ] {
            is_visible(name, edits);
        }
        for name in ["create_playlist", "create_collection"] {
            is_visible(name, edits);
            let created = net
                .call(
                    &token,
                    name,
                    json!({"name":format!("Playlist fixture {name} {playback:?}")}),
                )
                .await;
            if edits {
                assert!(created.is_ok(), "{name}: {created:?}");
            } else {
                assert_eq!(created.unwrap_err(), "TOKEN_SCOPE_DENIED", "{name}");
            }
        }
    }
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_manage_is_off_unless_configured() {
    let net = net(false).await;
    let manage = net.mint("manage-device", Tier::Manage);
    let admin = net.mint("admin-device", Tier::Admin);
    let arguments = json!({"trackId":"local:remote-1","positionSeconds":3});
    for token in [&manage, &admin] {
        assert_eq!(
            net.call(token, "create_track_bookmark", arguments.clone())
                .await
                .unwrap_err(),
            "REMOTE_FORBIDDEN"
        );
        assert!(!net
            .tool_names(token)
            .await
            .contains(&"create_track_bookmark".to_owned()));
        // Control tools remain available to those tiers.
        assert!(net.call(token, "library_stats", json!({})).await.is_ok());
    }
    // And deletions are refused outright, admin or not.
    assert_eq!(
        net.call(&admin, "remove_radio_station", json!({"stationId":"x"}))
            .await
            .unwrap_err(),
        "REMOTE_FORBIDDEN"
    );
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deletions_are_two_step_admin_only_and_catastrophic_actions_never_remote() {
    let net = net(true).await;
    let admin = net.mint("admin-device", Tier::Admin);
    let manage = net.mint("manage-device", Tier::Manage);
    let control = net.mint("control-device", Tier::Control);
    let stations = |net: &Net, token: String| {
        let url = format!("{}/v1/call", net.base);
        let client = net.client.clone();
        async move {
            let body: Value = client
                .post(url)
                .bearer_auth(token)
                .json(&json!({"name":"list_radio_stations","arguments":{}}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            body["structuredContent"]["result"]["stations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|station| station["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    let before = stations(&net, admin.clone()).await;
    let (victim, other) = (before[0].clone(), before[1].clone());
    let args = json!({"stationId":victim});

    // Lower tiers cannot delete remotely at all.
    for token in [&manage, &control] {
        assert_eq!(
            net.call(token, "remove_radio_station", args.clone())
                .await
                .unwrap_err(),
            "TOKEN_SCOPE_DENIED"
        );
    }
    // Step zero: no confirmation, nothing happens.
    assert_eq!(
        net.call(&admin, "remove_radio_station", args.clone())
            .await
            .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    assert_eq!(stations(&net, admin.clone()).await, before);
    // Step one: dryRun returns a confirmation token and changes nothing.
    let first = net
        .call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":args,"dryRun":true}),
        )
        .await
        .unwrap();
    assert_eq!(first["requiresConfirmation"], true);
    assert_eq!(first["expiresInSeconds"], 120);
    let confirmation = first["confirmationToken"].as_str().unwrap().to_owned();
    assert_eq!(stations(&net, admin.clone()).await, before);
    // Bound to the arguments: a different station is refused (and the token
    // is spent doing so).
    assert_eq!(
        net.call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":{"stationId":other},"confirmationToken":confirmation}),
        )
        .await
        .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    assert_eq!(stations(&net, admin.clone()).await, before);
    // Bound to the token: another admin token cannot use it.
    let second = net
        .call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":{"stationId":victim},"dryRun":true}),
        )
        .await
        .unwrap();
    let confirmation = second["confirmationToken"].as_str().unwrap().to_owned();
    let admin2 = net.mint("admin-two", Tier::Admin);
    assert_eq!(
        net.call_body(
            &admin2,
            json!({"name":"remove_radio_station","arguments":{"stationId":victim},"confirmationToken":confirmation}),
        )
        .await
        .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    // Step two with a fresh token deletes; a replay is refused.
    let third = net
        .call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":{"stationId":victim},"dryRun":true}),
        )
        .await
        .unwrap();
    let confirmation = third["confirmationToken"].as_str().unwrap().to_owned();
    let deleted = net
        .call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":{"stationId":victim},"confirmationToken":confirmation}),
        )
        .await;
    assert!(deleted.is_ok(), "{deleted:?}");
    assert!(!stations(&net, admin.clone()).await.contains(&victim));
    assert_eq!(
        net.call_body(
            &admin,
            json!({"name":"remove_radio_station","arguments":{"stationId":other},"confirmationToken":confirmation}),
        )
        .await
        .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    // Malformed confirmation values are typed errors.
    let (status, body) = {
        let response = net
            .client
            .post(format!("{}/v1/call", net.base))
            .bearer_auth(&admin)
            .json(&json!({"name":"library_stats","confirmationToken":5}))
            .send()
            .await
            .unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    };
    assert_eq!(status, 200);
    assert_eq!(
        body["structuredContent"]["error"]["code"],
        "INVALID_ARGUMENT"
    );

    // Catastrophic actions: refused for every tier, with or without
    // confirmation, whether or not this build has such a command.
    for token in [&admin, &manage, &control] {
        for name in [
            "factory_reset",
            "wipe_library",
            "delete_all_downloads",
            "remove_account",
        ] {
            assert_eq!(
                net.call_body(
                    token,
                    json!({"name":name,"arguments":{},"confirmationToken":"cfm_x"}),
                )
                .await
                .unwrap_err(),
                "REMOTE_FORBIDDEN",
                "{name}"
            );
        }
    }
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_remote_call_is_audited_with_the_token_name() {
    let net = net(true).await;
    let control = net.mint("living-room-tablet", Tier::Control);
    net.call(&control, "library_stats", json!({}))
        .await
        .unwrap();
    net.call(&control, "create_playlist", json!({"name":"Audited"}))
        .await
        .unwrap();
    net.call(
        &control,
        "create_track_bookmark",
        json!({"trackId":"local:remote-1","positionSeconds":1}),
    )
    .await
    .unwrap_err();
    // The audit tool shows them, with names, to a remote reader.
    let audit = net
        .call(&control, "get_automation_audit", json!({"limit":50}))
        .await
        .unwrap();
    let remote = audit["remote"].as_array().unwrap();
    for (tool, outcome) in [
        ("library_stats", "OK"),
        ("create_playlist", "OK"),
        ("create_track_bookmark", "TOKEN_SCOPE_DENIED"),
    ] {
        assert!(
            remote.iter().any(|entry| entry["tool"] == tool
                && entry["outcomeCode"] == outcome
                && entry["tokenName"] == "living-room-tablet"
                && entry["tier"] == "control"),
            "{tool}/{outcome} in {remote:?}"
        );
    }
    // Changes and refusals are durable; plain reads are ring-only.
    let log = std::fs::read_to_string(net._dir.path().join("remote-audit.log")).unwrap();
    assert!(log.contains("create_playlist") && log.contains("TOKEN_SCOPE_DENIED"));
    assert!(!log.contains("library_stats"));
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_event_streams_are_stripped_of_paths_and_private_urls() {
    let net = net(false).await;
    let read = net.mint("watcher", Tier::Read);
    net.daemon.bus.emit_json(
        "library-changed",
        json!({
            "importPath":"/home/secret/music",
            "artwork":"file:///home/secret/a.jpg",
            "stream":"https://cdn.example/a?sig=zzz",
            "title":"kept"
        }),
    );
    // No token: no stream.
    let denied = net
        .client
        .get(format!("{}/v1/events?since=0", net.base))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    let response = net
        .client
        .get(format!(
            "{}/v1/events?since=0&names=library-changed",
            net.base
        ))
        .bearer_auth(&read)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !text.contains("kept") {
        let chunk = tokio::time::timeout_at(deadline, stream.next())
            .await
            .expect("event within 10 s")
            .expect("stream open")
            .unwrap();
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(text.contains("library-changed"));
    for private in ["/home/secret", "file://", "sig=zzz"] {
        assert!(!text.contains(private), "{private} leaked: {text}");
    }
    drop(stream);
    net.daemon.shutdown().await;
}

fn register_local_file(
    store: &burrata_store::storage::Store,
    dir: &std::path::Path,
    name: &str,
) -> (Track, String) {
    use burrata_core::models::LocalAsset;
    let path = dir.join(format!("{name}.flac"));
    std::fs::write(&path, b"fLaC fixture").unwrap();
    let path_text = path.to_string_lossy().into_owned();
    let track = Track {
        id: format!("local:{name}"),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(1.0),
        local_path: Some(path_text.clone()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
        artwork_url: Some(format!("file://{path_text}.jpg")),
        ..Default::default()
    };
    store
        .save_asset(&LocalAsset {
            id: format!("asset-{name}"),
            recording_id: String::new(),
            path: path_text.clone(),
            hash: format!("hash-{name}"),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: track.clone(),
        })
        .unwrap();
    (track, path_text)
}

#[tokio::test(flavor = "multi_thread")]
async fn no_network_tier_ever_sees_host_paths() {
    let net = net(true).await;
    let (track, path) =
        register_local_file(&net.daemon.service.ctx.store, net._dir.path(), "tiered");
    let secret = path.trim_end_matches(".flac").to_owned();
    for (name, tier) in [
        ("read", Tier::Read),
        ("control", Tier::Control),
        ("manage", Tier::Manage),
        ("admin", Tier::Admin),
    ] {
        let token = net.mint(name, tier);
        for (tool, args) in [
            ("get_tracks", json!({"ids":[track.id.clone()]})),
            ("list_tracks", json!({"view":"all"})),
            ("list_track_files", json!({"trackId":track.id.clone()})),
        ] {
            let text = net.call(&token, tool, args).await.unwrap().to_string();
            assert!(
                !text.contains("localPath") && !text.contains(&secret),
                "{name} {tool}: {text}"
            );
        }
    }
    // Party guests and plain guests are served by the same Remote-scope context.
    assert_eq!(
        net.daemon.service.ctx.caller,
        burrata_service::tracks::CallerScope::Remote
    );
    net.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removal_and_account_tools_need_the_manage_tier_and_a_selection_token() {
    let net = net(true).await;
    let calls = [
        (
            "remove_unsorted_library_entries",
            json!({"selections":[{"id":"x","selectionToken":"t"}]}),
        ),
        (
            "disconnect_remote_playlist_provider",
            json!({"provider":"spotify"}),
        ),
        ("redownload_legacy_chapters", json!({"collectionId":"c1"})),
    ];
    for (name, tier) in [("read", Tier::Read), ("control", Tier::Control)] {
        let token = net.mint(name, tier);
        for (tool, args) in &calls {
            assert_eq!(
                net.call(&token, tool, args.clone()).await.unwrap_err(),
                "TOKEN_SCOPE_DENIED",
                "{name} {tool}"
            );
        }
    }
    // Removal is a destructive tool: a manage token never reaches it remotely, and the admin
    // token is never accepted for a wildcard or for entries without the preview's token.
    let manage = net.mint("manage", Tier::Manage);
    assert_eq!(
        net.call(
            &manage,
            "remove_unsorted_library_entries",
            calls[0].1.clone()
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    let admin = net.mint("admin", Tier::Admin);
    for args in [
        json!({}),
        json!({"selections":[]}),
        json!({"selections":[{"id":"x"}]}),
        json!({"all":true}),
    ] {
        assert!(
            net.call(&admin, "remove_unsorted_library_entries", args.clone())
                .await
                .is_err(),
            "{args}"
        );
    }
    net.daemon.shutdown().await;
}

/// The app's own embedded owner session may run its local-only tools, but only over the loopback
/// listener; the same session on the network door, and any other manage token on loopback, stay refused.
#[tokio::test]
async fn embedded_owner_runs_local_only_tools_on_loopback_only() {
    let net = net(true).await;
    let (_, embedded) = net
        .daemon
        .devices
        .create_embedded("t1", Tier::Manage, None)
        .unwrap();
    let ordinary = net.mint("paired phone", Tier::Manage);
    let loopback = format!("http://{}", net.daemon.addr);
    let local_call = |token: String, name: &'static str, arguments: Value| {
        let client = net.client.clone();
        let loopback = loopback.clone();
        async move {
            let body: Value = client
                .post(format!("{loopback}/v1/call"))
                .bearer_auth(token)
                .json(&json!({"name":name,"arguments":arguments}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if body["isError"] == json!(true) {
                Err(body["structuredContent"]["error"]["code"]
                    .as_str()
                    .unwrap()
                    .to_owned())
            } else {
                Ok(body["structuredContent"]["result"].clone())
            }
        }
    };
    for name in [
        "restore_backup",
        "reset_application_settings",
        "clear_playback_history",
    ] {
        // Network door: refused for the embedded session too.
        assert_eq!(
            net.call(&embedded, name, json!({"dryRun":true}))
                .await
                .unwrap_err(),
            "REMOTE_FORBIDDEN",
            "{name} over the network"
        );
        // Loopback, but not the embedded session: refused.
        assert_eq!(
            local_call(ordinary.clone(), name, json!({"dryRun":true}))
                .await
                .unwrap_err(),
            "REMOTE_FORBIDDEN",
            "{name} for a paired device on loopback"
        );
    }
    // Even with all assistant switches off, only the app on loopback is the window.
    net.daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":false,"control":false,"manage":false}),
        )
        .unwrap();
    assert!(local_call(embedded.clone(), "list_playlists", json!({}))
        .await
        .is_ok());
    assert_eq!(
        local_call(ordinary.clone(), "list_playlists", json!({}))
            .await
            .unwrap_err(),
        "PERMISSION_DENIED"
    );
    assert_eq!(
        net.call(&embedded, "list_playlists", json!({}))
            .await
            .unwrap_err(),
        "PERMISSION_DENIED"
    );
    // The embedded session on loopback reaches the tool's own two-step.
    let planned = local_call(
        embedded.clone(),
        "reset_application_settings",
        json!({"dryRun":true}),
    )
    .await
    .unwrap();
    assert!(planned["planned"]["confirmationToken"].is_string());
    assert_eq!(
        local_call(embedded.clone(), "reset_application_settings", json!({}))
            .await
            .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    // factory_reset stays refused everywhere.
    assert_eq!(
        local_call(embedded.clone(), "factory_reset", json!({"dryRun":true}))
            .await
            .unwrap_err(),
        "REMOTE_FORBIDDEN"
    );
    net.daemon.shutdown().await;
}
