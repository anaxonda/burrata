//! Party mode (item 73c) end to end on the embedded server: start, join
//! without an account, limits and attribution enforced server-side, vote to
//! skip, block, end, and that ordinary guests cannot add. The test process uses a null output.
#![cfg(not(windows))]
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, EmbeddedHost, InviteRequest},
    start,
    web::{Role, UiAssets},
    DaemonConfig, RunningDaemon,
};
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};

/// The "host": a standalone daemon used only as a source of services (its
/// own listener is never used), standing in for the desktop's ServiceCtx.
async fn host_services(dir: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    start(config).await.unwrap()
}

struct Assets;
impl UiAssets for Assets {
    fn get(&self, path: &str) -> Option<Vec<u8>> {
        match path {
            "/index.html" => Some(b"<html><body>embedded ui</body></html>".to_vec()),
            "/assets/app.js" => Some(b"console.log(1)".to_vec()),
            _ => None,
        }
    }
}

fn config(dir: &Path) -> EmbeddedConfig {
    let mut config = EmbeddedConfig::new(dir.to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.tls_sans.push("share.example".into());
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    config.ui_assets = Some(Arc::new(Assets));
    config
}

async fn share(source: &RunningDaemon, dir: &Path) -> Result<EmbeddedHost, String> {
    start_embedded(source.service.ctx.clone(), source.bus.clone(), config(dir)).await
}

fn client(share_dir: &Path) -> Client {
    let pem = std::fs::read(share_dir.join("tls/cert.pem")).unwrap();
    Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

fn base(host: &EmbeddedHost) -> String {
    format!("https://127.0.0.1:{}", host.addr().port())
}

async fn redeem(host: &EmbeddedHost, http: &Client, request: InviteRequest) -> (Value, String) {
    let invite = host.invite(request).unwrap();
    let response = http
        .post(format!("{}/v1/pair/device", base(host)))
        .json(&json!({"code": invite["code"], "name": "test device"}))
        .send()
        .await
        .unwrap();
    (invite, response.text().await.unwrap())
}

async fn owner_token(host: &EmbeddedHost, http: &Client) -> String {
    let (_, body) = redeem(
        host,
        http,
        InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        },
    )
    .await;
    serde_json::from_str::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn call(http: &Client, host: &EmbeddedHost, token: &str, name: &str, args: Value) -> Value {
    call_url(http, &format!("{}/v1/call", base(host)), token, name, args).await
}

async fn call_url(http: &Client, url: &str, token: &str, name: &str, args: Value) -> Value {
    http.post(url)
        .bearer_auth(token)
        .json(&json!({"name": name, "arguments": args}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn starting_a_party_with_an_empty_host_queue_requires_paired_playback_access() {
    use burrata_daemon::{
        device_access::DevicePermissions,
        guest_access::{PlaybackAccess, PlaylistAccess},
        tokens::Tier,
    };

    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let track = public_row(&source, source_dir.path(), true);
    let playback = source.service.ctx.playback.as_ref().unwrap();
    for (api, devices, access, current) in [
        (
            format!("{}/v1", base(&host)),
            host.devices(),
            PlaybackAccess::None,
            json!({"startWith":"currentQueue","autoStart":false}),
        ),
        (
            format!("http://{}/automation", source.addr),
            &source.devices,
            PlaybackAccess::Queue,
            json!({"autoStart":false}),
        ),
    ] {
        let (device, token) = devices
            .create("Party switch fixture", Tier::Control)
            .unwrap();
        let mut permissions = DevicePermissions::default();
        permissions.shared.edit_playlists = PlaylistAccess::all();
        permissions.shared.playback = access;
        devices
            .set_permissions(&device.id, permissions.clone())
            .unwrap();
        let listing: Value = http
            .get(format!("{api}/tools"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            listing["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "party_start"),
            "{api}"
        );
        let url = format!("{api}/call");

        playback
            .queue_tracks(vec![track.clone()], "append", "userQueued")
            .await
            .unwrap();
        let queued = playback.queue_position().0;
        assert_eq!(queued.len(), 1, "{url}");

        let empty = json!({"startWith":"empty","autoStart":false});
        let refused = call_url(&http, &url, &token, "party_start", empty.clone()).await;
        assert_eq!(
            error_code(&refused),
            "TOKEN_SCOPE_DENIED",
            "{url}: {refused}"
        );
        assert_eq!(playback.queue_position().0, queued, "{url}");
        let party = call_url(&http, &url, &token, "get_party", json!({})).await;
        assert_eq!(result(&party)["active"], false, "{url}");

        let started = call_url(&http, &url, &token, "party_start", current).await;
        assert_eq!(result(&started)["active"], true, "{url}");
        assert_eq!(playback.queue_position().0, queued, "{url}");
        let ended = call_url(
            &http,
            &url,
            &token,
            "party_end",
            json!({"savePlaylist":false}),
        )
        .await;
        assert_eq!(result(&ended)["ended"], true, "{url}");

        permissions.shared.playback = PlaybackAccess::Full;
        devices.set_permissions(&device.id, permissions).unwrap();
        let started = call_url(&http, &url, &token, "party_start", empty).await;
        assert_eq!(result(&started)["active"], true, "{url}");
        assert!(playback.queue_position().0.is_empty(), "{url}");
        let ended = call_url(
            &http,
            &url,
            &token,
            "party_end",
            json!({"savePlaylist":false}),
        )
        .await;
        assert_eq!(result(&ended)["ended"], true, "{url}");
    }
    host.stop().await;
    source.shutdown().await;
}

/// One second of silent mono PCM.
fn wav() -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36u32 + 16000).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 1, 0]);
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.resize(44 + 16000, 0);
    bytes
}

fn seed(source: &RunningDaemon, dir: &Path, name: &str, explicit: bool) -> String {
    let path = dir.join(format!("{name}.wav"));
    let bytes = wav();
    std::fs::write(&path, bytes).unwrap();
    let id = format!("local:{name}");
    let track = Track {
        id: id.clone(),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(1.0),
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
        provenance: if explicit {
            json!({"spotify": {"explicit": true}})
        } else {
            Value::Null
        },
        ..Default::default()
    };
    source
        .service
        .ctx
        .store
        .save_asset(&LocalAsset {
            id: format!("asset-{name}"),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: format!("hash-{name}"),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
    id
}

struct Net<'a> {
    host: &'a EmbeddedHost,
    http: Client,
}

impl Net<'_> {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", base(self.host))
    }

    /// Join (or try to join) a party with its code; returns (status, body, cookie).
    async fn join(&self, code: &str, name: &str, client: &str) -> (u16, Value, String) {
        let response = self
            .http
            .post(self.url("/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", base(self.host))
            .json(&json!({"code": code, "name": name, "client": client}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let cookie = response
            .headers()
            .get("set-cookie")
            .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned())
            .unwrap_or_default();
        (status, response.json().await.unwrap_or(Value::Null), cookie)
    }

    /// A tool call with a browser session cookie: (http status, body).
    async fn cookie_call(&self, cookie: &str, name: &str, args: Value) -> (u16, Value) {
        let response = self
            .http
            .post(self.url("/v1/call"))
            .header("x-burrata-request", "1")
            .header("origin", base(self.host))
            .header("cookie", cookie)
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn owner(&self, token: &str, name: &str, args: Value) -> Value {
        call(&self.http, self.host, token, name, args).await
    }
}

fn result(reply: &Value) -> &Value {
    assert!(
        reply["isError"] != true && reply.get("error").is_none(),
        "unexpected error: {reply}"
    );
    &reply["structuredContent"]["result"]
}

fn error_code(reply: &Value) -> String {
    reply["structuredContent"]["error"]["code"]
        .as_str()
        .or_else(|| reply["error"]["code"].as_str())
        .unwrap_or_else(|| panic!("expected an error: {reply}"))
        .to_owned()
}

fn error_message(reply: &Value) -> String {
    reply["structuredContent"]["error"]["message"]
        .as_str()
        .or_else(|| reply["error"]["message"].as_str())
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_party_runs_from_link_to_end_with_server_side_limits() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let ids: Vec<String> = ["t1", "t2", "t3", "t4", "t5", "t6"]
        .iter()
        .map(|name| seed(&source, source_dir.path(), name, false))
        .collect();
    let explicit = seed(&source, source_dir.path(), "rude", true);
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;

    // No party yet: nobody can join, and the host sees it is off.
    assert_eq!(
        result(&net.owner(&owner, "get_party", json!({})).await)["active"],
        false
    );
    assert_eq!(host.status()["party"], false);

    // The native code is available immediately. Browser links wait for TLS.
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.status()["tls"]["state"] == "pending" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Start with tight limits so the test runs in seconds.
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"autoStart": false, "rateLimitSeconds": 1, "queueLimit": 3, "skipMode": "vote", "voteThreshold": 2}),
        )
        .await;
    let started = result(&started);
    assert_eq!(started["active"], true, "{started}");
    let link = started["link"]["link"].as_str().unwrap();
    assert!(link.contains("/#party="), "{link}");
    assert!(started["link"]["qrSvg"]
        .as_str()
        .unwrap()
        .starts_with("<svg"));
    let code = started["link"]["code"].as_str().unwrap().to_owned();
    assert_eq!(host.status()["party"], true);
    let status: Value = net
        .http
        .get(net.url("/v1/web/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["party"], true);

    // An ordinary guest (a plain guest link) cannot touch the party tools or the queue.
    let guest_invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (code_status, _, plain) = net
        .join(
            guest_invite["code"].as_str().unwrap(),
            "Plain",
            "client-plain-0001",
        )
        .await;
    assert_eq!(code_status, 200);
    for (tool, args) in [
        ("party_add_to_queue", json!({"trackId": ids[0]})),
        ("party_vote_skip", json!({})),
        ("party_set_paused", json!({"paused": true})),
        ("queue_tracks", json!({"trackIds": [ids[0]]})),
        ("party_start", json!({})),
        ("get_party", json!({})),
        ("party_end", json!({})),
    ] {
        let (_, body) = net.cookie_call(&plain, tool, args).await;
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{tool}: {body}");
    }
    // The owner token cannot add either: the tools are for party guests.
    let owner_add = net
        .owner(&owner, "party_add_to_queue", json!({"trackId": ids[0]}))
        .await;
    assert_eq!(error_code(&owner_add), "TOKEN_SCOPE_DENIED", "{owner_add}");

    // Ann joins with a name and a browser id.
    let (joined, body, ann) = net.join(&code, "  Ann  ", "client-ann-00001").await;
    assert_eq!(joined, 200, "{body}");
    assert_eq!(body["displayName"], "Ann");
    assert_eq!(body["role"], "guest");
    assert_eq!(body["party"], true);
    // An empty query reaches validation without contacting a provider.
    for (provider, expected) in [
        ("deezer", "INVALID_ARGUMENT"),
        ("bandcamp", "INVALID_ARGUMENT"),
        ("spotify", "TOKEN_SCOPE_DENIED"),
        ("discogs", "TOKEN_SCOPE_DENIED"),
    ] {
        let (_, body) = net
            .cookie_call(
                &ann,
                "catalog_artist_suggestions",
                json!({"provider":provider,"query":""}),
            )
            .await;
        assert_eq!(error_code(&body), expected, "{provider}: {body}");
    }
    // Guest search: per-source `search_source` is open for public sources only.
    for (label, args) in [
        (
            "library unshared",
            json!({"query":"x","sourceIds":["library"],"kinds":["track"]}),
        ),
        (
            "spotify",
            json!({"query":"x","sourceIds":["spotify"],"kinds":["track"]}),
        ),
        (
            "soulseek",
            json!({"query":"x","sourceIds":["soulseek"],"kinds":["track"]}),
        ),
        (
            "poll",
            json!({"query":"x","sourceIds":["youtube"],"kinds":["track"],"searchId":"s"}),
        ),
    ] {
        let (_, body) = net.cookie_call(&ann, "search_source", args).await;
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{label}: {body}");
    }
    let (_, open) = net
        .cookie_call(
            &ann,
            "search_source",
            json!({"query":"x","sourceIds":[],"kinds":["track"]}),
        )
        .await;
    assert_ne!(
        open["structuredContent"]["error"]["code"]
            .as_str()
            .or_else(|| open["error"]["code"].as_str()),
        Some("TOKEN_SCOPE_DENIED"),
        "{open}"
    );
    for tool in [
        "poll_search_source",
        "cancel_slskd_search",
        "list_search_sources",
        "get_settings",
        "set_party_settings",
    ] {
        let (_, body) = net.cookie_call(&ann, tool, json!({})).await;
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{tool}: {body}");
    }
    let session: Value = net
        .http
        .get(net.url("/v1/web/session"))
        .header("origin", base(&host))
        .header("cookie", &ann)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["party"], true);
    assert_eq!(session["displayName"], "Ann");
    // A party guest is still a guest: no settings, no transport control.
    for tool in [
        "pause_playback",
        "set_party_settings",
        "party_end",
        "get_party",
    ] {
        let (_, body) = net.cookie_call(&ann, tool, json!({})).await;
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{tool}: {body}");
    }
    let (_, state) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    let state = result(&state);
    assert_eq!(state["active"], true);
    assert_eq!(state["you"]["limit"], 3);
    assert_eq!(state["you"]["queued"], 0);
    assert_eq!(state["you"]["canAdd"], true);
    assert_eq!(state["settings"]["rateLimitSeconds"], 1);
    assert!(
        !state.to_string().contains(&code),
        "guests never see the party code"
    );

    // Without the shared library, a host track is refused like an unknown id.
    for id in [ids[0].as_str(), "local:unknown"] {
        let (_, refused) = net
            .cookie_call(&ann, "party_add_to_queue", json!({ "trackId": id }))
            .await;
        assert_eq!(error_code(&refused), "NOT_FOUND", "{refused}");
    }
    let shared = net
        .owner(&owner, "set_party_settings", json!({"shareLibrary": true}))
        .await;
    result(&shared);

    // Play next is off by default.
    let (_, denied) = net
        .cookie_call(
            &ann,
            "party_add_to_queue",
            json!({"trackId": ids[0], "playNext": true}),
        )
        .await;
    assert_eq!(error_code(&denied), "PERMISSION_DENIED", "{denied}");

    // Add within the limit; the rate limit and the queue limit are enforced by the server.
    let (_, first) = net
        .cookie_call(&ann, "party_add_to_queue", json!({"trackId": ids[0]}))
        .await;
    assert_eq!(result(&first)["addedBy"], "Ann", "{first}");
    assert!(result(&first)["entryId"].is_string());
    let (_, too_fast) = net
        .cookie_call(&ann, "party_add_to_queue", json!({"trackId": ids[1]}))
        .await;
    assert_eq!(error_code(&too_fast), "RATE_LIMITED");
    assert!(error_message(&too_fast).contains("again in"), "{too_fast}");
    let (_, state) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    assert_eq!(result(&state)["you"]["queued"], 1);
    assert_eq!(result(&state)["you"]["canAdd"], false);
    assert!(result(&state)["you"]["nextAddInSeconds"].as_u64().unwrap() >= 1);
    for id in [&ids[1], &ids[2]] {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let (_, ok) = net
            .cookie_call(&ann, "party_add_to_queue", json!({"trackId": id}))
            .await;
        assert_eq!(result(&ok)["added"], true, "{ok}");
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_, full) = net
        .cookie_call(&ann, "party_add_to_queue", json!({"trackId": ids[3]}))
        .await;
    assert_eq!(error_code(&full), "RATE_LIMITED");
    assert!(error_message(&full).contains("3 of 3"), "{full}");
    let (_, state) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    assert_eq!(result(&state)["you"]["queued"], 3);
    assert_eq!(result(&state)["you"]["canAdd"], false);

    // The limit is per guest: Bob can still add.
    let (_, _, bob) = net.join(&code, "Bob", "client-bob-00001").await;
    let (_, bobs) = net
        .cookie_call(&bob, "party_add_to_queue", json!({"trackId": ids[3]}))
        .await;
    assert_eq!(result(&bobs)["addedBy"], "Bob", "{bobs}");

    // Attribution is stored with the queue items and returned by the queue state.
    let party = net.owner(&owner, "get_party", json!({})).await;
    let party = result(&party);
    let adders: Vec<&str> = party["queue"]
        .as_array()
        .unwrap()
        .iter()
        .chain(party["nowPlaying"].as_array().into_iter().flatten())
        .map(|item| item["addedBy"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(adders, vec!["Ann", "Ann", "Ann", "Bob"], "{party}");
    assert_eq!(party["guests"].as_array().unwrap().len(), 2);
    let ann_row = party["guests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Ann")
        .unwrap();
    assert_eq!(ann_row["pending"], 3);
    let playback = net.owner(&owner, "playback_state", json!({})).await;
    let attribution = result(&playback)["queueAttribution"].as_object().unwrap();
    let mut names: Vec<&str> = attribution.values().filter_map(Value::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["Ann", "Ann", "Ann", "Bob"], "{playback}");
    // Guests see names, never guest ids.
    let (_, state) = net.cookie_call(&bob, "get_party_state", json!({})).await;
    let text = result(&state).to_string();
    assert!(
        text.contains("Ann") && !text.contains("addedById"),
        "{text}"
    );

    // Host moderation: remove Bob's item from the queue.
    let bobs_entry = result(&bobs)["entryId"].as_str().unwrap().to_owned();
    let removed = net
        .owner(
            &owner,
            "party_remove_queue_item",
            json!({"entryId": bobs_entry}),
        )
        .await;
    assert_eq!(result(&removed)["removed"], true, "{removed}");
    let after = net.owner(&owner, "get_party", json!({})).await;
    assert_eq!(result(&after)["queue"].as_array().unwrap().len(), 3);
    // Bob has room again (the rate limit has long passed).
    let unknown = net
        .owner(
            &owner,
            "party_remove_queue_item",
            json!({"entryId": "nope"}),
        )
        .await;
    assert_eq!(error_code(&unknown), "NOT_FOUND");

    // Explicit filter and play next follow the host's settings.
    let set = net
        .owner(
            &owner,
            "set_party_settings",
            json!({"explicitFilter": true, "allowPlayNext": true}),
        )
        .await;
    assert_eq!(result(&set)["settings"]["explicitFilter"], true);
    let (_, rude) = net
        .cookie_call(&bob, "party_add_to_queue", json!({"trackId": explicit}))
        .await;
    assert_eq!(error_code(&rude), "PERMISSION_DENIED", "{rude}");
    assert!(error_message(&rude).contains("explicit"));
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_, next) = net
        .cookie_call(
            &bob,
            "party_add_to_queue",
            json!({"trackId": ids[4], "playNext": true}),
        )
        .await;
    assert_eq!(result(&next)["added"], true, "{next}");
    let bad = net
        .owner(&owner, "set_party_settings", json!({"queueLimit": 0}))
        .await;
    assert_eq!(error_code(&bad), "INVALID_ARGUMENT");
    // Settings persist in the store for the next party.
    let saved = source
        .service
        .ctx
        .store
        .get_json_preference("party.settings.v1")
        .unwrap()
        .unwrap();
    assert_eq!(saved["explicitFilter"], true);

    let (_, idle) = net.cookie_call(&ann, "party_vote_skip", json!({})).await;
    assert_eq!(error_code(&idle), "NOT_FOUND", "{idle}");
    // Exercise volume and selection against the null output without opening a device.
    let engine = source.service.ctx.playback.as_ref().expect("engine");
    engine
        .execute(json!({"action": "volume", "volume": 0.0}))
        .await
        .unwrap();
    engine
        .execute(json!({"action": "select", "index": 0}))
        .await
        .unwrap();
    // A logged-out guest's vote cannot combine with Ann's to trigger a skip.
    let (_, _, leaving) = net.join(&code, "Lee", "client-lee-00001").await;
    let (_, vote) = net
        .cookie_call(&leaving, "party_vote_skip", json!({}))
        .await;
    assert_eq!(result(&vote)["votes"], 1);
    let logout = net
        .http
        .post(net.url("/v1/web/logout"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .header("cookie", leaving)
        .send()
        .await
        .unwrap();
    assert!(logout.status().is_success());
    let before = engine.queue_position().0[engine.queue_position().1].clone();
    let (_, first) = net.cookie_call(&ann, "party_vote_skip", json!({})).await;
    assert_eq!(result(&first)["skipped"], false, "{first}");
    assert_eq!(result(&first)["votes"], 1);
    assert_eq!(host.status()["partyGuests"], 2);
    assert_eq!(result(&first)["needed"], 2);
    let (_, again) = net.cookie_call(&ann, "party_vote_skip", json!({})).await;
    assert_eq!(result(&again)["votes"], 1, "a guest's vote counts once");
    let (_, second) = net.cookie_call(&bob, "party_vote_skip", json!({})).await;
    assert_eq!(result(&second)["skipped"], true, "{second}");
    let (entries, index, _) = engine.queue_position();
    assert_ne!(entries[index], before, "the vote moved playback on");
    // Skipping off refuses votes.
    net.owner(&owner, "set_party_settings", json!({"skipMode": "off"}))
        .await;
    let (_, off) = net.cookie_call(&ann, "party_vote_skip", json!({})).await;
    assert_eq!(error_code(&off), "PERMISSION_DENIED", "{off}");
    let _ = engine.execute(json!({"action": "pause"})).await;

    // Block Ann: her token dies at once, open event streams end, she cannot come back.
    let events = net
        .http
        .get(net.url("/v1/events"))
        .header("cookie", &ann)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), 200);
    let mut sse = events.bytes_stream();
    let party = net.owner(&owner, "get_party", json!({})).await;
    let ann_id = result(&party)["guests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Ann")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let blocked = net
        .owner(
            &owner,
            "party_block_guest",
            json!({"guestId": ann_id, "removeQueued": true}),
        )
        .await;
    assert_eq!(result(&blocked)["blocked"], true, "{blocked}");
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match sse.next().await {
                None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "Ann's event stream must end when she is blocked"
    );
    let (status, _) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    assert_eq!(status, 401);
    let (status, body, _) = net.join(&code, "Ann again", "client-ann-00001").await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "PERMISSION_DENIED");
    // A blocked guest cannot rename itself.
    let (status, _) = net
        .cookie_call(&ann, "party_rename_self", json!({"name": "Sneaky"}))
        .await;
    assert_eq!(status, 401);
    // Bob renames himself: the name is sanitized to 24 characters and the host's guest list follows.
    let (_, empty) = net
        .cookie_call(&bob, "party_rename_self", json!({"name": " \u{7} "}))
        .await;
    assert_eq!(error_code(&empty), "INVALID_ARGUMENT", "{empty}");
    let (_, renamed) = net
        .cookie_call(
            &bob,
            "party_rename_self",
            json!({"name": "  Robert   the\u{7} Extremely Long Named Guest  "}),
        )
        .await;
    assert_eq!(
        result(&renamed)["name"],
        "Robert the Extremely Lon",
        "{renamed}"
    );
    let host_view = net.owner(&owner, "get_party", json!({})).await;
    assert!(result(&host_view)["guests"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["name"] == "Robert the Extremely Lon"));
    // Bob is unaffected; Ann's pending items left the queue.
    let (status, state) = net.cookie_call(&bob, "get_party_state", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(result(&state)["guests"], 1);
    let after = net.owner(&owner, "get_party", json!({})).await;
    assert_eq!(result(&after)["blockedCount"], 1);
    assert!(!result(&after)["queue"]
        .to_string()
        .contains("\"addedBy\":\"Ann\""));

    // End the party: every guest is signed out; the link stops working.
    let end = net.owner(&owner, "party_end", json!({})).await;
    assert_eq!(result(&end)["ended"], true, "{end}");
    assert!(result(&end)["revoked"].as_u64().unwrap() >= 1);
    let (status, _) = net.cookie_call(&bob, "get_party_state", json!({})).await;
    assert_eq!(status, 401);
    let (status, body, _) = net.join(&code, "Late", "client-late-0001").await;
    assert_ne!(status, 200, "{body}");
    let status: Value = net
        .http
        .get(net.url("/v1/web/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["party"], false);
    assert_eq!(host.status()["party"], false);
    // Ending again is harmless; the queue and settings survive.
    let again = net.owner(&owner, "party_end", json!({})).await;
    assert_eq!(result(&again)["ended"], false);
    assert_eq!(
        result(&net.owner(&owner, "get_party", json!({})).await)["settings"]["explicitFilter"],
        true
    );
    // The plain guest session was never part of the party.
    let (status, _) = net.cookie_call(&plain, "get_party_state", json!({})).await;
    assert_eq!(status, 200);
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn party_guests_and_links_survive_restart_until_owner_ends_it() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let started = net.owner(&owner, "party_start", json!({})).await;
    let code = result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, _, guest) = net.join(&code, "Ann", "client-ann-00002").await;
    let (status, _) = net.cookie_call(&guest, "get_party_state", json!({})).await;
    assert_eq!(status, 200);
    host.stop().await;

    // Same install, still within the invitation lifetime.
    let again = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &again,
        http: client(share_dir.path()),
    };
    let (status, _) = net.cookie_call(&guest, "get_party_state", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(again.status()["party"], true);
    assert_eq!(net.join(&code, "Ann", "client-ann-00003").await.0, 200);
    result(
        &net.owner(&owner, "party_end", json!({"savePlaylist":false}))
            .await,
    );
    let (status, _) = net.cookie_call(&guest, "get_party_state", json!({})).await;
    assert_eq!(status, 401);
    assert_eq!(again.status()["party"], false);
    let (status, _, _) = net.join(&code, "Ann", "client-ann-00002").await;
    assert_ne!(status, 200);
    again.stop().await;
    let engine = source.service.ctx.playback.as_ref().unwrap();
    let track = Track {
        id: "local:after-end".into(),
        provider: "local".into(),
        ..Default::default()
    };
    engine
        .execute(json!({"action":"restore","tracks":[track]}))
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(!share_dir.path().join("party-v1.bin").exists());
    source.shutdown().await;
}

#[tokio::test]
async fn party_playlist_follows_native_starts_including_repeats() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({
                "autoStart":false, "shareLibrary":true, "allowPlayNext":true,
                "queueLimit":5, "rateLimitSeconds":0
            }),
        )
        .await;
    let code = result(&started)["link"]["code"].as_str().unwrap();
    let (_, _, ann) = net.join(code, "Ann", "client-ann").await;
    let mut paper = Value::Null;
    for name in ["Tin", "Copper", "Paper", "Lemon", "Waiting"] {
        let id = seed(&source, source_dir.path(), name, false);
        let (_, add) = net
            .cookie_call(
                &ann,
                "party_add_to_queue",
                json!({"trackId":id, "playNext":name == "Lemon"}),
            )
            .await;
        let entry = &result(&add)["entryId"];
        if name == "Paper" {
            paper = entry.clone();
        }
    }
    result(
        &net.owner(&owner, "party_remove_queue_item", json!({"entryId":paper}))
            .await,
    );
    let (_, idle) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    assert_eq!(result(&idle)["history"], json!([]));

    let engine = source.service.ctx.playback.as_ref().unwrap();
    let mut updates = engine.subscribe();
    let mut expected = Vec::new();
    for (index, name) in [(0, "Tin"), (1, "Lemon"), (2, "Copper"), (2, "Copper")] {
        engine
            .execute(json!({"action":"select","index":index}))
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            updates.wait_for(|v| v["status"] == "buffering"),
        )
        .await
        .unwrap()
        .unwrap();
        engine.report_output_started_for_tests().await;
        expected.push(json!({"id":format!("local:{name}"),"title":format!("Fixture {name}"),"artist":"Fixture Artist","addedBy":"Ann"}));
        let (_, state) = net.cookie_call(&ann, "get_party_state", json!({})).await;
        assert_eq!(result(&state)["history"], json!(expected));
    }
    let end = net
        .owner(&owner, "party_end", json!({"savePlaylist":true}))
        .await;
    let saved = &result(&end)["playlist"];
    assert_eq!(saved["tracks"], json!(expected));
    let rows = source
        .service
        .ctx
        .store
        .list_playlist_occurrences(saved["playlistId"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.listing_id.as_str())
            .collect::<Vec<_>>(),
        ["local:Tin", "local:Lemon", "local:Copper", "local:Copper"]
    );
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test]
async fn share_restart_pauses_playback_and_retired_watchers_cannot_undo_reclaim_or_block() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let (_, owner, _) = host.web().mint_session(Role::Owner, "Browser").unwrap();
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"hostControl":"everyone","takeover":"immediate"}),
        )
        .await;
    let party = result(&started);
    let code = party["link"]["code"].as_str().unwrap();
    let (_, _, guest) = net.join(code, "Ann", "client-ann").await;
    let (_, reply) = net.cookie_call(&guest, "party_control", json!({"action":"request","partyId":party["partyId"],"revision":party["roles"]["revision"]})).await;
    let guest_id = result(&reply)["host"].as_str().unwrap();
    assert_ne!(guest_id, "server");

    let engine = source.service.ctx.playback.as_ref().unwrap();
    let id = seed(&source, source_dir.path(), "restart", false);
    let track = source.service.ctx.store.get_track(&id).unwrap().unwrap();
    engine
        .queue_tracks(vec![track; 2], "append", "userQueued")
        .await
        .unwrap();
    let mut updates = engine.subscribe();
    engine
        .execute(json!({"action":"select","index":0}))
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        updates.wait_for(|v| v["status"] == "buffering"),
    )
    .await
    .unwrap()
    .unwrap();
    engine.report_output_started_for_tests().await;
    assert_eq!(engine.queue_position().2, "playing");
    let entries = engine.queue_position().0;
    host.stop().await;
    assert_eq!(engine.queue_position().2, "playing");
    let again = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &again,
        http: client(share_dir.path()),
    };
    assert_eq!(engine.queue_position(), (entries, 0, "paused".to_owned()));
    let recovered = net.owner(&owner, "get_party", json!({})).await;
    assert_eq!(result(&recovered)["history"].as_array().unwrap().len(), 1);
    assert_eq!(result(&recovered)["history"][0]["id"], id);
    let state = net
        .owner(&owner, "party_control", json!({"action":"state"}))
        .await;
    let view = result(&state);
    assert_eq!(view["host"], guest_id);
    result(
        &net.owner(
            &owner,
            "party_control",
            json!({"action":"reclaim","partyId":view["partyId"],"revision":view["revision"]}),
        )
        .await,
    );
    result(
        &net.owner(&owner, "party_block_guest", json!({"guestId":guest_id}))
            .await,
    );
    again.stop().await;

    let path = share_dir.path().join("party-v1.bin");
    let saved = std::fs::read(&path).unwrap();
    engine
        .execute(json!({"action":"select","index":1}))
        .await
        .unwrap();
    engine.execute(json!({"action":"pause"})).await.unwrap();
    tokio::task::yield_now().await;
    assert!(std::fs::read(&path).unwrap() == saved);
    let last = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &last,
        http: client(share_dir.path()),
    };
    let state = net
        .owner(&owner, "party_control", json!({"action":"state"}))
        .await;
    assert_eq!(result(&state)["host"], "server");
    assert_eq!(net.join(code, "Ann", "client-ann").await.0, 403);
    assert_eq!(net.join(code, "Bob", "client-bob").await.0, 200);
    last.stop().await;
    source.shutdown().await;
}

#[tokio::test]
async fn speakerless_start_leaves_no_party_or_settings() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_owned());
    config.use_memory_credentials();
    config.start_playback = true;
    config.speakers = false;
    let source = start(config).await.unwrap();
    let host = share(&source, shared.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(shared.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let reply = net
        .owner(&owner, "party_start", json!({"queueLimit": 4}))
        .await;
    assert_eq!(error_code(&reply), "UNSUPPORTED");
    assert!(error_message(&reply).contains("playback"));
    assert_eq!(host.status()["party"], false);
    assert!(source
        .service
        .ctx
        .store
        .get_json_preference("party.settings.v1")
        .unwrap()
        .is_none());
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_host_next_and_guest_append_attribute_only_the_guest_occurrence() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let source = host_services(dir.path()).await;
    let host = share(&source, shared.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(shared.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"autoStart": false, "shareLibrary": true}),
        )
        .await;
    let code = result(&started)["link"]["code"].as_str().unwrap();
    let (_, _, guest) = net.join(code, "Pat", "client-pat-00001").await;
    let id = seed(&source, dir.path(), "same", false);
    let track = source.service.ctx.store.get_track(&id).unwrap().unwrap();
    let engine = source.service.ctx.playback.as_ref().unwrap();
    engine
        .queue_tracks(vec![track.clone()], "append", "userQueued")
        .await
        .unwrap();
    let (host_add, (_, guest_add)) = tokio::join!(
        engine.queue_tracks(vec![track], "next", "userQueued"),
        net.cookie_call(&guest, "party_add_to_queue", json!({"trackId": id})),
    );
    let guest_add = result(&guest_add);
    let entries = engine.queue_position().0;
    assert_eq!(entries.len(), 3);
    assert_eq!(host_add.unwrap()["queuedEntryIds"][0], entries[1]);
    assert_eq!(guest_add["entryId"], entries[2]);
    let view = net.owner(&owner, "get_party", json!({})).await;
    assert!(result(&view)["queue"][1]["addedBy"].is_null());
    assert_eq!(result(&view)["queue"][2]["addedBy"], "Pat");
    assert!(engine
        .execute(json!({"action":"remove_many","indices":[1],"expectedEntryId":entries[2]}))
        .await
        .is_err());
    assert_eq!(engine.queue_position().0, entries);
    let (_, _, other) = net.join(code, "Pat", "client-pat-00002").await;
    for (cookie, at, allowed) in [(&other, 2, false), (&guest, 1, false), (&guest, 2, true)] {
        let (_, state) = net
            .cookie_call(cookie, "party_control", json!({"action":"state"}))
            .await;
        let state = result(&state);
        let (_,reply) = net.cookie_call(cookie,"party_control",json!({
            "action":"removeOwn","entryId":entries[at],"partyId":state["partyId"],"revision":state["revision"]
        })).await;
        if allowed {
            assert_eq!(result(&reply)["changed"], true)
        } else {
            assert!(!error_code(&reply).is_empty())
        }
    }
    assert_eq!(engine.queue_position().0, entries[..2]);
    host.stop().await;
    source.shutdown().await;
}

/// A public online row as a party guest's search leaves it; `owned` adds the
/// host's downloaded copy with the host's private edits.
fn public_row(source: &RunningDaemon, dir: &Path, owned: bool) -> Track {
    let row = Track {
        id: PUBLIC_ID.into(),
        provider: "deezer".into(),
        provider_id: "111".into(),
        title: "Public title".into(),
        artist: "Public artist".into(),
        album: Some("Public album".into()),
        duration_seconds: Some(1.0),
        ..Default::default()
    };
    let store = &source.service.ctx.store;
    store.cache_guest_lookup(&row).unwrap();
    if !owned {
        return row;
    }
    let path = dir.join("111.wav");
    // A playable WAV whose samples spell out whose file it is.
    let mut bytes = wav();
    for (at, byte) in bytes.iter_mut().skip(44).enumerate() {
        *byte = b"PRIVATE HOST "[at % 13];
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::write(path.with_extension("lrc"), "[00:00.10]Words of the host\n").unwrap();
    let track = Track {
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some("asset-111".into()),
        local_availability: "available".into(),
        artwork_url: Some("https://art.invalid/host-private.jpg".into()),
        ..row.clone()
    };
    store.save_track(&track).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-111".into(),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: burrata_providers::media::hash_file(&path).unwrap(),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: track.clone(),
        })
        .unwrap();
    store
        .update_track(&Track {
            title: "Host private title".into(),
            artist: "Host private artist".into(),
            album: Some("Host private album".into()),
            ..track
        })
        .unwrap();
    row
}

const PUBLIC_ID: &str = "deezer:111";

/// Values that differ between any two parties, or with the clock.
fn steady(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if [
                    "entryId",
                    "queueEntryIds",
                    "queueUserQueuedEntryIds",
                    "queueAttribution",
                    "currentEntryId",
                    "generation",
                    "revision",
                    "queueRevision",
                    "queuedOperationId",
                    "diagnostics",
                    "positionSampledAtMs",
                    "nextAddInSeconds",
                    "reason",
                    "url",
                    "downloadUrl",
                    // The same result again, as text with its own ids.
                    "content",
                ]
                .contains(&key.as_str())
                    && !child.is_null()
                {
                    *child = json!("~");
                } else {
                    steady(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(steady),
        _ => {}
    }
}

/// Everything a party guest can ask after queueing one public id.
async fn party_view(owned: bool, shared: bool, host_queues: bool) -> Vec<(String, String)> {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let row = public_row(&source, source_dir.path(), owned);
    // The host queues by id, so the host has looked the song up itself.
    if host_queues && !owned {
        source
            .service
            .ctx
            .store
            .ensure_listing_row(&row, "host")
            .unwrap();
    }
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.status()["tls"]["state"] == "pending" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"autoStart": false, "rateLimitSeconds": 1, "startWith": "empty"}),
        )
        .await;
    let code = result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    result(
        &net.owner(
            &owner,
            "set_party_settings",
            json!({"shareLibrary": shared,"lyrics":false}),
        )
        .await,
    );
    if host_queues {
        result(
            &net.owner(&owner, "queue_tracks", json!({"trackIds": [PUBLIC_ID]}))
                .await,
        );
    }
    let (status, body, ann) = net.join(&code, "Ann", "client-ann-00001").await;
    assert_eq!(status, 200, "{body}");
    let mut seen = Vec::new();
    let lyrics = json!({"visibleTrack":{"trackId":PUBLIC_ID,"trackName":"Public title",
        "artistName":"Public artist","durationSeconds":0.0}});
    let add = (!host_queues).then(|| ("add", "party_add_to_queue", json!({"trackId": PUBLIC_ID})));
    for (label, tool, args) in add.into_iter().chain([
        ("party", "get_party_state", json!({})),
        ("playback", "playback_state", json!({})),
        ("snapshot", "get_playback_snapshot", json!({})),
        ("lyrics", "get_lyrics", lyrics),
        ("details", "get_track", json!({"trackId": PUBLIC_ID})),
        ("rows", "get_tracks", json!({"trackIds": [PUBLIC_ID]})),
        ("vote", "party_vote_skip", json!({})),
        ("pause", "party_set_paused", json!({"paused": true})),
        ("remove", "party_remove_queue_item", json!({"entryId": "x"})),
        ("rename", "party_rename_self", json!({"name": "Bea"})),
        ("after", "get_party_state", json!({})),
    ]) {
        let (status, mut body) = net.cookie_call(&ann, tool, args).await;
        steady(&mut body);
        seen.push((label.to_owned(), format!("{status} {body}")));
    }
    for (label, path, body) in [
        (
            "sign",
            "/v1/stream/sign",
            Some(json!({"trackId": PUBLIC_ID})),
        ),
        ("artwork", "/v1/artwork/track?track=deezer%3A111", None),
    ] {
        let request = match &body {
            Some(body) => net.http.post(net.url(path)).json(body),
            None => net.http.get(net.url(path)),
        };
        let response = request
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
            .header("cookie", &ann)
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let mut reply: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        steady(&mut reply);
        seen.push((label.to_owned(), format!("{status} {reply}")));
    }
    let private = [
        "Host private",
        "host-private",
        "asset-111",
        "PRIVATE HOST",
        "Words of the host",
        source_dir.path().to_str().unwrap(),
    ];
    if !shared && !host_queues {
        let shown: Vec<String> = seen
            .iter()
            .flat_map(|(label, reply)| {
                private
                    .iter()
                    .filter(|word| reply.contains(**word))
                    .map(move |word| format!("{label} shows {word}: {reply}"))
            })
            .collect();
        assert!(shown.is_empty(), "{}", shown.join("\n"));
    }
    host.stop().await;
    source.shutdown().await;
    seen
}

/// A party guest without the shared library learns nothing about the host's
/// copy by queueing a public id; with the library shared, or for what the host
/// queued, the host's row shows as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_id_a_party_guest_queued_says_nothing_about_what_the_host_owns() {
    let owned = party_view(true, false, false).await;
    let other = party_view(false, false, false).await;
    for (mine, theirs) in owned.iter().zip(&other) {
        assert_eq!(mine, theirs);
    }
    assert_eq!(owned.len(), other.len());
    let text = |seen: &[(String, String)], label: &str| {
        seen.iter()
            .find(|(name, _)| name == label)
            .unwrap()
            .1
            .clone()
    };
    assert!(text(&owned, "add").contains("Public title"), "{owned:?}");
    assert!(text(&owned, "party").contains("Public album"), "{owned:?}");
    for shared in [true, false] {
        // Shared library, or queued by the host: unchanged.
        let seen = party_view(true, shared, !shared).await;
        for label in ["party", "playback", "snapshot"] {
            assert!(
                text(&seen, label).contains("Host private title"),
                "{label} shared={shared}: {seen:?}"
            );
        }
    }
}

#[tokio::test]
async fn blocked_guest_replay_keeps_public_history_and_attribution() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let source = host_services(dir.path()).await;
    public_row(&source, dir.path(), true);
    let host = share(&source, shared.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(shared.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"autoStart":false,"shareLibrary":false}),
        )
        .await;
    let code = result(&started)["link"]["code"].as_str().unwrap();
    let (_, _, ann) = net.join(code, "Ann", "client-ann").await;
    let (_, _, bob) = net.join(code, "Bob", "client-bob").await;
    let (_, add) = net
        .cookie_call(&ann, "party_add_to_queue", json!({"trackId":PUBLIC_ID}))
        .await;
    let entry = &result(&add)["entryId"];
    let party = net.owner(&owner, "get_party", json!({})).await;
    let ann_id = &result(&party)["queue"][0]["addedById"];
    assert!(ann_id.is_string());

    let engine = source.service.ctx.playback.as_ref().unwrap();
    let next = seed(&source, dir.path(), "next", false);
    let track = source.service.ctx.store.get_track(&next).unwrap().unwrap();
    engine
        .queue_tracks(vec![track], "append", "userQueued")
        .await
        .unwrap();
    let mut updates = engine.subscribe();
    let expected: Value = serde_json::from_str(include_str!("party-replay.json")).unwrap();
    for (i, cmd) in [
        json!({"action":"select","index":0}),
        json!({"action":"previous"}),
    ]
    .into_iter()
    .enumerate()
    {
        engine.execute(cmd).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            updates.wait_for(|v| v["status"] == "buffering" && v["currentIndex"] == 0),
        )
        .await
        .unwrap()
        .unwrap();
        engine.report_output_started_for_tests().await;
        let (_, view) = net.cookie_call(&bob, "get_party_state", json!({})).await;
        assert_eq!(result(&view)["nowPlaying"]["entryId"], *entry);
        assert_eq!(
            result(&view)["history"],
            json!(&expected.as_array().unwrap()[..=i])
        );
        assert!(!view.to_string().contains("Host private"));
        if i == 0 {
            let blocked = net
                .owner(
                    &owner,
                    "party_block_guest",
                    json!({"guestId":ann_id,"removeQueued":true}),
                )
                .await;
            assert_eq!(result(&blocked)["removedItems"], 1);
            assert_eq!(engine.queue_position().1, 1);
        }
    }
    // Even after actual removal, a saved snapshot can restore the same ID.
    let snapshot = engine.snapshot_queue().unwrap();
    engine.execute(json!({"action":"next"})).await.unwrap();
    result(
        &net.owner(&owner, "party_remove_queue_item", json!({"entryId":entry}))
            .await,
    );
    assert_eq!(engine.queue_position().0.len(), 1);
    result(&net.owner(&owner, "get_party", json!({})).await);
    engine
        .restore_queue_snapshot(snapshot["snapshotId"].as_str().unwrap(), Some(false))
        .await
        .unwrap();
    let (_, view) = net.cookie_call(&bob, "get_party_state", json!({})).await;
    let now = &result(&view)["nowPlaying"];
    assert_eq!(now["addedBy"], "Ann");
    assert_eq!(now["track"]["title"], "Public title");
    host.stop().await;
    source.shutdown().await;
}

/// What a party guest may NOT learn or do, with the host's library shared the old way.
#[tokio::test(flavor = "multi_thread")]
async fn a_party_guest_learns_nothing_private_about_the_host() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let noted = seed(&source, source_dir.path(), "noted", false);
    let store = &source.service.ctx.store;
    store
        .set_note("track", "local:noted", "Fixture noted", "zebrasecret", None)
        .ok();
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let note = net
        .owner(
            &owner,
            "set_note",
            json!({"targetKind":"track","targetKey":noted,"targetLabel":"Fixture","body":"zebrasecret"}),
        )
        .await;
    for name in ["Keptsecret", "Deletedsecret"] {
        let made = net
            .owner(&owner, "create_playlist", json!({"name": name}))
            .await;
        let id = result(&made)["playlistId"].as_str().unwrap().to_owned();
        if name == "Deletedsecret" {
            source.service.ctx.store.delete_collection(&id).unwrap();
        }
    }
    source
        .service
        .ctx
        .store
        .cache_missing_tracks(&[Track {
            id: "youtube:cachedonly0".into(),
            provider: "youtube".into(),
            provider_id: "cachedonly0".into(),
            title: "Cached".into(),
            artist: "Only".into(),
            ..Default::default()
        }])
        .unwrap();
    source
        .service
        .ctx
        .store
        .save_track(&Track {
            id: "local:imported0".into(),
            provider: "local".into(),
            provider_id: "imported0".into(),
            source_url: "https://files.example.test/a.flac?key=hiddenkey".into(),
            title: "Importedrow".into(),
            artist: "Fixture".into(),
            artwork_url: Some("https://files.example.test/a.jpg?key=hiddenart".into()),
            provenance: json!({"unverifiedPlaylistPath": "../hiddenm3u/a.flac",
                "acquisition": {"source": {"username": "hiddenpeer", "filename": "hiddenfile.flac"}},
                "rating": 5, "tags": ["hiddentag"],
                "portableIdentity": {"title": "hiddenidentity"}}),
            ..Default::default()
        })
        .unwrap();
    // A saved catalog song must not become a public listing by being found (N8).
    source
        .service
        .ctx
        .store
        .save_track(&Track {
            id: "catalog:monochrome:4242".into(),
            provider: "catalog".into(),
            provider_id: "monochrome:4242".into(),
            title: "Importedrow".into(),
            artist: "Catalog".into(),
            artwork_url: Some("https://covers.example.test/public.jpg".into()),
            ..Default::default()
        })
        .unwrap();
    let started = net
        .owner(
            &owner,
            "party_start",
            json!({"autoStart": false, "shareLibrary": true}),
        )
        .await;
    let code = result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _, ann) = net.join(&code, "Ann", "client-ann-0000001").await;
    assert_eq!(status, 200);
    let hosts_row = || {
        let track = source.service.ctx.store.get_track("local:imported0");
        track.unwrap().unwrap()
    };
    let before = hosts_row();
    let (_, found) = net
        .cookie_call(
            &ann,
            "search_source",
            json!({"query":"Importedrow","sourceIds":["library"],"kinds":["track"]}),
        )
        .await;
    let found = found.to_string();
    let after = hosts_row();
    assert_eq!(after.source_url, before.source_url);
    assert_eq!(after.provider_id, before.provider_id);
    assert_eq!(after.provenance, before.provenance);
    assert!(before.provider_id == "imported0" && before.source_url.contains("hidden"));
    assert!(found.contains("local:imported0"), "{found}");
    assert!(!found.contains("hidden"), "{found}");
    assert!(found.contains("covers.example.test/public.jpg"), "{found}");
    assert!(found.contains("catalog:monochrome:4242"), "{found}");
    assert!(source
        .service
        .ctx
        .store
        .public_catalog_track("catalog:monochrome:4242")
        .unwrap()
        .is_none());
    let mine = net
        .owner(&owner, "search_library", json!({"query":"zebrasecret"}))
        .await;
    assert!(mine.to_string().contains("local:noted"), "{note} {mine}");

    let mut leaks = Vec::new();
    for (tool, args, secret) in [
        (
            "search_library",
            json!({"query":"zebrasecret"}),
            "local:noted",
        ),
        (
            "search_source",
            json!({"query":"zebrasecret","sourceIds":["library"],"kinds":["track"]}),
            "local:noted",
        ),
        ("list_deleted_collections", json!({}), "Deletedsecret"),
        ("list_collections", json!({}), "Keptsecret"),
        (
            "list_tracks_page",
            json!({"view":"library","hasNote":true}),
            "local:noted",
        ),
        ("list_tracks_page", json!({"view":"favorites"}), "\"items\""),
        ("list_favorite_track_ids", json!({}), "\"result\""),
    ] {
        let (_, reply) = net.cookie_call(&ann, tool, args).await;
        if reply.to_string().contains(secret) {
            leaks.push(format!("{tool}: {reply}"));
        }
    }

    result(
        &net.owner(
            &owner,
            "queue_tracks",
            json!({"trackIds": ["local:imported0", "catalog:monochrome:4242"]}),
        )
        .await,
    );
    let (_, snapshot) = net
        .cookie_call(&ann, "get_playback_snapshot", json!({}))
        .await;
    let text = snapshot.to_string();
    assert!(text.contains("local:imported0"), "{text}");
    // A normal public cover stays; no other address does.
    assert!(text.contains("covers.example.test/public.jpg"), "{text}");
    let secrets = [
        "hiddentag",
        "hiddenidentity",
        "hiddenpeer",
        "hiddenm3u",
        "hiddenkey",
        "hiddenart",
    ];
    for secret in secrets {
        if text.contains(secret) {
            leaks.push(format!("snapshot rows: {secret}"));
        }
    }
    let made = net
        .owner(&owner, "create_playlist", json!({"name": "Coverslist"}))
        .await;
    let covers = result(&made)["playlistId"].as_str().unwrap().to_owned();
    result(
        &net.owner(
            &owner,
            "add_tracks_to_playlist",
            json!({"playlistId": covers, "trackIds": ["local:imported0", "catalog:monochrome:4242"]}),
        )
        .await,
    );
    result(
        &net.owner(
            &owner,
            "set_party_settings",
            json!({"libraryAccess":{"savedLibrary":true,
                "playlists":{"mode":"selected","playlists":[covers]}}}),
        )
        .await,
    );
    // The party state holds the queue and the history.
    for (tool, args) in [
        ("get_party_state", json!({})),
        ("get_playlist_artwork", json!({"collectionIds": [covers]})),
        ("get_playlist", json!({"playlistId": covers})),
    ] {
        let (_, reply) = net.cookie_call(&ann, tool, args).await;
        let text = reply.to_string();
        if tool != "get_playlist" {
            assert!(
                text.contains("covers.example.test/public.jpg"),
                "{tool}: {text}"
            );
        }
        for secret in secrets {
            if text.contains(secret) {
                leaks.push(format!("{tool}: {secret}"));
            }
        }
    }
    let extra: Vec<&String> = result(&snapshot)
        .as_object()
        .unwrap()
        .keys()
        .filter(|key| {
            [
                "radioHistory",
                "radioQueueHistory",
                "diagnostics",
                "queueSource",
                "queueSources",
                "queueContextName",
            ]
            .contains(&key.as_str())
        })
        .collect();
    if !extra.is_empty() {
        leaks.push(format!("snapshot: {extra:?}"));
    }

    for (path, body) in [
        ("/v1/assets/artwork/sign", json!({"keys":["anything"]})),
        ("/v1/stream/sign", json!({"trackId":"youtube:cachedonly0"})),
    ] {
        let response = net
            .http
            .post(net.url(path))
            .header("x-burrata-request", "1")
            .header("origin", base(net.host))
            .header("cookie", &ann)
            .json(&body)
            .send()
            .await
            .unwrap();
        if response.status().as_u16() != 403 {
            leaks.push(format!("{path}: {}", response.status()));
        }
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

/// A guest gets no radio history, and a saved station answers like any unknown one.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_cannot_tell_which_stations_the_host_saved() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let added = net
        .owner(
            &owner,
            "add_custom_radio_station",
            json!({"name":"Hostsecret","url":"https://radio.invalid/live"}),
        )
        .await;
    let list = net.owner(&owner, "list_radio_stations", json!({})).await;
    let saved = result(&list)["stations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|station| station["name"] == "Hostsecret")
        .unwrap_or_else(|| panic!("{added} {list}"))["id"]
        .clone();
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, ann) = net
        .join(
            invite["code"].as_str().unwrap(),
            "Ann",
            "client-ann-0000001",
        )
        .await;
    assert_eq!(status, 200);
    let (_, known) = net
        .cookie_call(&ann, "get_station_details", json!({"stationId": saved}))
        .await;
    let (_, unknown) = net
        .cookie_call(&ann, "get_station_details", json!({"stationId": "nothere"}))
        .await;
    assert!(!known.to_string().contains("Hostsecret"), "{known}");
    assert_eq!(error_message(&known), error_message(&unknown), "{known}");
}

/// Party guests reach exactly the playlists the host chose: none, some or all, at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_party_shares_only_the_chosen_playlists_and_follows_changes() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let chosen = seed(&source, source_dir.path(), "chosen", false);
    let other = seed(&source, source_dir.path(), "other", false);
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let mut ids = Vec::new();
    for (name, track) in [("Chosenlist", &chosen), ("Otherlist", &other)] {
        let made = net
            .owner(&owner, "create_playlist", json!({"name": name}))
            .await;
        let id = result(&made)["playlistId"].as_str().unwrap().to_owned();
        let added = net
            .owner(
                &owner,
                "add_tracks_to_playlist",
                json!({"playlistId": id, "trackIds": [track]}),
            )
            .await;
        result(&added);
        ids.push(id);
    }
    let started = net
        .owner(&owner, "party_start", json!({"autoStart": false}))
        .await;
    let code = result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(result(&started)["settings"]["shareLibrary"], false);
    let (status, _, ann) = net.join(&code, "Ann", "client-ann-0000001").await;
    assert_eq!(status, 200);

    // What the guest can see and stream, as (playlist names, searchable ids, streamable ids).
    let sees = || async {
        let (_, lists) = net.cookie_call(&ann, "list_collections", json!({})).await;
        let (_, found) = net
            .cookie_call(
                &ann,
                "search_source",
                json!({"query":"Fixture","sourceIds":["library"],"kinds":["track"]}),
            )
            .await;
        let mut streams = Vec::new();
        for id in [&chosen, &other] {
            let response = net
                .http
                .post(net.url("/v1/stream/sign"))
                .header("x-burrata-request", "1")
                .header("origin", base(net.host))
                .header("cookie", &ann)
                .json(&json!({"trackId": id}))
                .send()
                .await
                .unwrap();
            streams.push(response.status().as_u16() == 200);
        }
        let text = lists.to_string();
        (
            [text.contains("Chosenlist"), text.contains("Otherlist")],
            [
                found.to_string().contains("local:chosen"),
                found.to_string().contains("local:other"),
            ],
            [streams[0], streams[1]],
        )
    };
    let nothing = ([false; 2], [false; 2], [false; 2]);
    let one = ([true, false], [true, false], [true, false]);
    assert_eq!(sees().await, nothing, "a new party is online search only");

    let set = |patch: Value| net.owner(&owner, "set_party_settings", patch);
    let playlists = |mode: &str, list: Vec<&String>| json!({"libraryAccess":{"savedLibrary":false,"playlists":{"mode":mode,"playlists":list}}});
    let selected = set(playlists("selected", vec![&ids[0]])).await;
    assert_eq!(result(&selected)["settings"]["sharing"]["playlists"], 1);
    assert_eq!(sees().await, one);
    let (_, state) = net.cookie_call(&ann, "get_party_state", json!({})).await;
    let caps = &result(&state)["capabilities"];
    assert_eq!(caps["version"], 1);
    assert_eq!(caps["playlists"], 1);
    assert_eq!(caps["catalogPages"], true);
    assert_eq!(caps["lyrics"], true);
    assert!(!caps.to_string().contains(ids[0].as_str()));
    let (_, row) = net
        .cookie_call(&ann, "get_track", json!({"trackId":chosen}))
        .await;
    assert_eq!(result(&row)["track"]["id"], chosen);
    for (tool, args) in [
        ("get_track", json!({"trackId":other})),
        ("get_tracks", json!({"ids":[chosen,other]})),
        ("get_playlist", json!({"playlistId":ids[1]})),
        ("get_playlist_artwork", json!({"collectionIds":[ids[1]]})),
        ("get_library_entity", json!({"id":"private"})),
        (
            "get_lyrics",
            json!({"visibleTrack":{"trackId":other,"trackName":"Song","artistName":"Artist"}}),
        ),
        (
            "search_lyric_candidates",
            json!({"visibleTrack":{"trackId":other,"trackName":"Song","artistName":"Artist"}}),
        ),
        (
            "select_lyric_candidate",
            json!({"candidateId":"paste","visibleTrack":{"trackId":chosen,"trackName":"Song","artistName":"Artist"}}),
        ),
        ("lookup_word_online", json!({})),
        ("get_remote_album_tracks", json!({"albumId":"private"})),
        (
            "get_artist_profile",
            json!({"artist":{"provider":"spotify","id":"private"}}),
        ),
    ] {
        let (_, reply) = net.cookie_call(&ann, tool, args).await;
        assert_eq!(error_code(&reply), "TOKEN_SCOPE_DENIED", "{tool}: {reply}");
    }
    let store = &source.service.ctx.store;
    let artist = json!({"provider":"monochrome","id":"12345"});
    let mbid = "00000000-0000-4000-8000-000000000111";
    let group = "00000000-0000-4000-8000-000000000222";
    let portrait = "https://example.org/fixture.jpg";
    let cache =
        |ns: &str, key: &str, row: Value| store.set_provider_cache(ns, key, &row, 3600).unwrap();
    cache(
        "artists.profile.monochrome.v1",
        "12345",
        json!({"id":"12345","name":"Fixture Artist"}),
    );
    cache(
        "artists.release-tracks.monochrome.v1",
        "23456",
        json!({"tracks":[
            {"trackId":"34567","title":"Fixture Song","duration":180000,"trackNumber":1}
        ]}),
    );
    cache(
        "artists.portrait.chain.v1",
        &format!("musicbrainz:{mbid}|"),
        json!({"imageUrl":portrait}),
    );
    cache(
        "artists.editions.musicbrainz.v1",
        &format!("{group}:0"),
        json!({
            "release-count":1,"releases":[{"id":"00000000-0000-4000-8000-000000000333","title":"Fixture Edition"}]
        }),
    );
    for enabled in [true, false] {
        result(&set(json!({"catalogPages":enabled,"lyrics":enabled})).await);
        for (tool, args, pointer, expected) in [
            (
                "get_artist_profile",
                json!({"artist":artist}),
                "/artist/name",
                "Fixture Artist",
            ),
            (
                "get_release_tracks",
                json!({"artist":artist,"release":{
                    "release":{"provider":"monochrome","id":"23456"},"title":"Fixture Album",
                    "sourceUrl":"https://tracks.monochrome.st/releases/23456","credits":[]
                }}),
                "/tracks/0/title",
                "Fixture Song",
            ),
            (
                "get_release_editions",
                json!({"artist":{"provider":"musicbrainz","id":mbid},"release":{
                    "release":{"provider":"musicbrainz","id":group},"title":"Fixture Album",
                    "sourceUrl":format!("https://musicbrainz.org/release-group/{group}"),"credits":[]
                }}),
                "/items/0/title",
                "Fixture Edition",
            ),
            (
                "get_artist_artwork",
                json!({"artist":{"provider":"musicbrainz","id":mbid}}),
                "/imageUrl",
                portrait,
            ),
        ] {
            let (_, reply) = net.cookie_call(&ann, tool, args).await;
            if enabled {
                assert_eq!(
                    result(&reply).pointer(pointer).and_then(Value::as_str),
                    Some(expected),
                    "{tool}: {reply}"
                );
            } else {
                assert_eq!(error_code(&reply), "TOKEN_SCOPE_DENIED", "{tool}: {reply}");
            }
        }
    }
    let (_, reply) = net
        .cookie_call(
            &ann,
            "select_lyric_candidate",
            json!({
                "candidateId":"42","visibleTrack":{"trackId":chosen,"trackName":"Fixture chosen",
                "artistName":"Fixture Artist","durationSeconds":1.0}
            }),
        )
        .await;
    assert_eq!(error_code(&reply), "TOKEN_SCOPE_DENIED");
    result(&set(playlists("all", vec![])).await);
    assert_eq!(sees().await, ([true; 2], [true; 2], [true; 2]));
    result(&set(playlists("selected", vec![])).await);
    assert_eq!(sees().await, nothing, "removed from the selection");
    result(&set(playlists("selected", vec![&ids[0]])).await);
    source.service.ctx.store.delete_collection(&ids[0]).unwrap();
    assert_eq!(sees().await, nothing, "a deleted playlist is not shared");

    // The older switch is saved music with no playlist chosen, never all of them.
    let old = set(json!({"shareLibrary": true})).await;
    let access = &result(&old)["settings"]["libraryAccess"];
    assert_eq!(access["savedLibrary"], true);
    assert_eq!(
        access["playlists"],
        json!({"mode":"selected","playlists":[]})
    );
}

/// A guest's song from a shared playlist is named for every guest with saved music off; other
/// songs of the host stay unnamed, and no file detail shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_song_from_a_shared_playlist_is_named_for_every_guest() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let chosen = seed(&source, source_dir.path(), "chosen", false);
    let other = seed(&source, source_dir.path(), "other", false);
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let made = net
        .owner(&owner, "create_playlist", json!({"name": "Shared"}))
        .await;
    let list = result(&made)["playlistId"].as_str().unwrap().to_owned();
    result(
        &net.owner(
            &owner,
            "add_tracks_to_playlist",
            json!({"playlistId": list, "trackIds": [chosen]}),
        )
        .await,
    );
    let access = |lists: Vec<&String>| json!({"libraryAccess": {"savedLibrary": false, "playlists": {"mode": "selected", "playlists": lists}}});
    let mut start = access(vec![&list]);
    start["autoStart"] = json!(false);
    let started = net.owner(&owner, "party_start", start).await;
    let code = result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, _, ann) = net.join(&code, "Ann", "client-ann-0000001").await;
    let (_, _, ben) = net.join(&code, "Ben", "client-ben-0000001").await;
    let add = |id: String| net.cookie_call(&ann, "party_add_to_queue", json!({"trackId": id}));
    let (_, added) = add(chosen.clone()).await;
    assert_eq!(result(&added)["title"], "Fixture chosen", "{added}");
    let (_, refused) = add(other.clone()).await;
    assert_eq!(error_code(&refused), "NOT_FOUND");

    let cover = |id: String| {
        net.http
            .get(net.url(&format!("/v1/assets/artwork/track?track={id}")))
            .header("cookie", &ben)
            .send()
    };
    // The files carry no picture: "none" for the shared song, "not yours" for the other one.
    assert_eq!(cover(chosen.clone()).await.unwrap().status(), 404);
    assert_eq!(cover(other.clone()).await.unwrap().status(), 403);
    for tool in ["get_party_state", "get_playback_snapshot", "playback_state"] {
        for guest in [&ann, &ben] {
            let (_, seen) = net.cookie_call(guest, tool, json!({})).await;
            let row = &result(&seen)["queue"][0];
            let track = row.get("track").unwrap_or(row);
            assert_eq!(track["title"], "Fixture chosen", "{tool}: {seen}");
            assert_eq!(track["artist"], "Fixture Artist", "{tool}: {seen}");
            let text = seen.to_string();
            for private in [
                "Unknown track",
                "Fixture other",
                "localPath",
                "asset-",
                ".wav",
            ] {
                assert!(!text.contains(private), "{tool} shows {private}: {text}");
            }
        }
    }
    // No longer shared: a guest's row says nothing about the host's song again.
    result(
        &net.owner(&owner, "set_party_settings", access(vec![]))
            .await,
    );
    let (_, seen) = net.cookie_call(&ben, "get_party_state", json!({})).await;
    assert!(!seen.to_string().contains("Fixture chosen"), "{seen}");
    host.stop().await;
    source.shutdown().await;
}

/// Choosing the server speakers during a party takes control of its queue and never replaces it.
#[tokio::test(flavor = "multi_thread")]
async fn taking_the_speakers_during_a_party_keeps_its_queue() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let party = seed(&source, source_dir.path(), "party", false);
    let browser = seed(&source, source_dir.path(), "browser", false);
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let queue = |id: &String| json!({"trackIds": [id]});
    result(&net.owner(&owner, "queue_tracks", queue(&party)).await);
    result(
        &net.owner(&owner, "party_start", json!({"autoStart": false}))
            .await,
    );
    result(
        &net.owner(
            &owner,
            "session_save",
            json!({"deviceId": "dev-1", "deviceName": "Chrome", "session": {"queue": [{"id": browser}], "index": 0, "position": 0}}),
        )
        .await,
    );
    let take = json!({"deviceId": "dev-1", "play": true});
    result(&net.owner(&owner, "speakers_take", take.clone()).await);
    let state = net.owner(&owner, "playback_state", json!({})).await;
    assert_eq!(result(&state)["queue"][0]["id"], json!(party), "{state}");
    assert_eq!(result(&state)["queueTotal"], 1, "{state}");
    assert_eq!(result(&state)["status"], "idle", "{state}");
    let status = net.owner(&owner, "speakers_status", json!({})).await;
    assert_eq!(result(&status)["owner"]["deviceName"], "Chrome", "{status}");
    // Without a party the hand-over works as before.
    result(
        &net.owner(&owner, "party_end", json!({"savePlaylist": false}))
            .await,
    );
    result(&net.owner(&owner, "speakers_take", take).await);
    let state = net.owner(&owner, "playback_state", json!({})).await;
    assert_eq!(result(&state)["queue"][0]["id"], json!(browser), "{state}");
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_host_controls_server_queue_via_its_party_cookie() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let id = seed(&source, source_dir.path(), "song", false);
    let host = share(&source, share_dir.path()).await.unwrap();
    let net = Net {
        host: &host,
        http: client(share_dir.path()),
    };
    let owner = owner_token(&host, &net.http).await;
    let started=net.owner(&owner,"party_start",json!({"hostControl":"everyone","takeover":"immediate","shareLibrary":true,"autoStart":false})).await;
    let code = result(&started)["link"]["code"].as_str().unwrap();
    let (_, _, first) = net.join(code, "Sam", "client-first").await;
    let (_, _, second) = net.join(code, "Sam", "client-second").await;
    assert_ne!(net.join(code, "Host", "client-third").await.0, 200);
    let (_, added) = net
        .cookie_call(&first, "party_add_to_queue", json!({"trackId":id}))
        .await;
    assert_eq!(result(&added)["added"], true);
    for (session, own, name) in [(&first, true, "Sam"), (&second, false, "Sam (2)")] {
        let (_, view) = net.cookie_call(session, "get_party_state", json!({})).await;
        assert_eq!(result(&view)["queue"][0]["own"], own);
        assert_eq!(result(&view)["you"]["name"], name);
    }
    let engine = source.service.ctx.playback.as_ref().unwrap();
    let track = source.service.ctx.store.get_track(&id).unwrap().unwrap();
    engine
        .queue_tracks(vec![track; 2], "append", "userQueued")
        .await
        .unwrap();
    engine
        .execute(json!({"action":"select","index":0}))
        .await
        .unwrap();
    let entries = engine.queue_position().0;
    let (_, state) = net
        .cookie_call(&first, "party_control", json!({"action":"state"}))
        .await;
    let state = result(&state);
    let (_,reply) = net.cookie_call(&first,"party_control",json!({
        "action":"removeOwn","entryId":entries[0],"partyId":state["partyId"],"revision":state["revision"]
    })).await;
    assert!(!error_code(&reply).is_empty());
    // Even if the engine advances past an authorized occurrence before mutation, it stays put.
    engine
        .execute(json!({"action":"select","index":1}))
        .await
        .unwrap();
    assert!(engine.execute(json!({"action":"remove_many","indices":[0],"expectedEntryId":entries[0],"pendingOnly":true})).await.is_err());
    assert_eq!(engine.queue_position().0, entries);
    engine
        .execute(json!({"action":"select","index":0}))
        .await
        .unwrap();
    for (action, at) in [("request", 0), ("pause", 0), ("drop", 2), ("drop", 0)] {
        let (_, state) = net
            .cookie_call(&second, "party_control", json!({"action":"state"}))
            .await;
        let view = result(&state);
        assert_eq!(view["speaker"], "server");
        let mut args =
            json!({"action":action,"partyId":view["partyId"],"revision":view["revision"]});
        if action != "request" {
            args["entryId"] = json!(entries[at]);
        }
        if action == "pause" {
            args["paused"] = json!(true);
        }
        let (_, response) = net.cookie_call(&second, "party_control", args).await;
        assert!(result(&response).is_object());
        if action == "pause" {
            assert_eq!(engine.queue_position().2, "paused");
        }
    }
    let (left, at, _) = engine.queue_position();
    assert_eq!(left.len(), 2);
    assert_eq!(left[at], entries[1]);
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_return_rolls_back_when_the_device_never_starts() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(dir.path()).await;
    let id = seed(&source, dir.path(), "return", false);
    let ctx = &source.service.ctx;
    let track = ctx.store.get_track(&id).unwrap().unwrap();
    let engine = ctx.playback.as_ref().unwrap();
    let pending = engine
        .prepare_party_output(vec![("return-entry".into(), track)], 0.1, false)
        .unwrap();
    // The isolated sink accepts the command but never reports first audio.
    // Do not claim the speaker on buffering, even after the resolver succeeds.
    assert!(!pending.ready().await);
    assert_eq!(engine.queue_position().2, "buffering");
    drop(pending);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (entries, _, status) = engine.queue_position();
    assert!(entries.is_empty());
    assert_eq!(status, "idle");
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_after_native_output_is_ready_restores_the_prior_queue() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(dir.path()).await;
    let id = seed(&source, dir.path(), "paused-return", false);
    let ctx = &source.service.ctx;
    let track = ctx.store.get_track(&id).unwrap().unwrap();
    let engine = ctx.playback.as_ref().unwrap();
    let pending = engine
        .prepare_party_output(vec![("return-entry".into(), track)], 0.1, true)
        .unwrap();
    assert!(pending.ready().await);
    assert_eq!(engine.queue_position().2, "paused");
    // Lose the request after readiness but before confirming the speaker.
    drop(pending);
    let (entries, _, status) = engine.queue_position();
    assert!(entries.is_empty());
    assert_eq!(status, "idle");
    source.shutdown().await;
}
