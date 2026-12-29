//! Release regression checklist (security audit 2, section 6): defensive, black-box tests over the
//! real daemon wire format.
//!
//! * every registry tool above the caller's scope is refused for a read-scope token, a browser
//!   guest and a party guest (generated from `commands.json`, so a new tool is covered at once);
//! * `GET /v1/assets/artwork/track` needs a reader, validates the id and applies the stream rules;
//! * settings/connection/status/diagnostic/audit outputs never contain stored secrets.
#![cfg(not(windows))]
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, EmbeddedHost, InviteRequest},
    start,
    web::Role,
    DaemonConfig, RunningDaemon,
};
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

struct Tool {
    name: String,
    scope: String,
}

fn registry() -> Vec<Tool> {
    let text = include_str!("../../burrata-service/data/commands.json");
    let list: Vec<Value> = serde_json::from_str(text).expect("commands.json");
    assert!(list.len() > 300, "registry unexpectedly small");
    list.iter()
        .map(|tool| Tool {
            name: tool["name"].as_str().unwrap().to_owned(),
            scope: tool["scope"].as_str().unwrap().to_owned(),
        })
        .collect()
}

async fn daemon(dir: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    config.remote_manage = true;
    start(config).await.unwrap()
}

async fn share(source: &RunningDaemon, dir: &Path) -> EmbeddedHost {
    let mut config = EmbeddedConfig::new(dir.to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.tls_sans.push("share.example".into());
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    config.remote_manage = true;
    start_embedded(source.service.ctx.clone(), source.bus.clone(), config)
        .await
        .unwrap()
}

fn tls_client(share_dir: &Path) -> Client {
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

async fn owner_call(
    http: &Client,
    host: &EmbeddedHost,
    token: &str,
    name: &str,
    args: Value,
) -> Value {
    http.post(format!("{}/v1/call", base(host)))
        .bearer_auth(token)
        .json(&json!({"name": name, "arguments": args}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn owner_token(host: &EmbeddedHost, http: &Client) -> String {
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let body: Value = http
        .post(format!("{}/v1/pair/device", base(host)))
        .json(&json!({"code": invite["code"], "name": "test owner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["token"].as_str().unwrap().to_owned()
}

/// Redeem a guest or party code; returns the session cookie.
async fn join(host: &EmbeddedHost, http: &Client, role: Role, code: Option<String>) -> String {
    let code = match code {
        Some(code) => code,
        None => host
            .invite(InviteRequest {
                role,
                ttl: None,
                network_wide: None,
            })
            .unwrap()["code"]
            .as_str()
            .unwrap()
            .to_owned(),
    };
    let response = http
        .post(format!("{}/v1/web/pair", base(host)))
        .header("x-burrata-request", "1")
        .header("origin", base(host))
        .json(&json!({"code": code, "name": "Tester", "client": "client-authz-0001"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn cookie_call(
    http: &Client,
    host: &EmbeddedHost,
    cookie: &str,
    name: &str,
    args: Value,
) -> (u16, Value) {
    let response = http
        .post(format!("{}/v1/call", base(host)))
        .header("x-burrata-request", "1")
        .header("origin", base(host))
        .header("cookie", cookie)
        .json(&json!({"name": name, "arguments": args, "dryRun": true}))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

fn denied(status: u16, body: &Value) -> bool {
    // TOKEN_SCOPE_DENIED: the caller's scope or policy; REMOTE_FORBIDDEN: tools no remote
    // client may ever run (reset, restore, ...).
    let code = body["structuredContent"]["error"]["code"]
        .as_str()
        .or_else(|| body["error"]["code"].as_str())
        .or_else(|| body["code"].as_str());
    status == 401
        || status == 403
        || matches!(code, Some("TOKEN_SCOPE_DENIED" | "REMOTE_FORBIDDEN"))
}

/// Control and manage tools a browser guest (default permissions) may still reach. Beats are on for
/// new guests: the tool analyses only the song that guest is playing, one guest song at a time, and
/// changes nothing on the host.
const GUEST_MAY_CALL_ABOVE_READ: &[&str] = &["get_stream_beats"];

#[tokio::test(flavor = "multi_thread")]
async fn a_read_scope_token_is_refused_every_control_and_manage_tool() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = daemon(dir.path()).await;
    let http = Client::new();
    let mut leaks = Vec::new();
    let mut checked = 0;
    for tool in registry().iter().filter(|tool| tool.scope != "read") {
        let reply = http
            .post(format!("http://{}/v1/call", daemon.addr))
            .bearer_auth(&daemon.tokens.read_only)
            .json(&json!({"name": tool.name, "arguments": {}, "dryRun": true}))
            .send()
            .await
            .unwrap();
        let status = reply.status().as_u16();
        let body: Value = reply.json().await.unwrap_or(Value::Null);
        checked += 1;
        // A tool this daemon does not serve (UI bridge) answers UNSUPPORTED before any scope
        // check could matter, but it must still not run.
        let unsupported =
            body.to_string().contains("UNSUPPORTED") || body.to_string().contains("UNKNOWN_TOOL");
        if !denied(status, &body) && !unsupported {
            leaks.push(format!("{} ({}): {status} {body}", tool.name, tool.scope));
        }
    }
    assert!(checked > 200, "checked only {checked}");
    assert!(
        leaks.is_empty(),
        "read token reached higher tools:\n{}",
        leaks.join("\n")
    );
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_and_party_guests_are_refused_every_higher_scope_tool() {
    let dir = tempfile::tempdir().unwrap();
    let source = daemon(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let host = share(&source, &share_dir).await;
    let http = tls_client(&share_dir);
    let owner = owner_token(&host, &http).await;

    let guest = join(&host, &http, Role::Guest, None).await;
    let started = owner_call(
        &http,
        &host,
        &owner,
        "party_start",
        json!({"autoStart": false, "shareLibrary": false}),
    )
    .await;
    let code = started["structuredContent"]["result"]["link"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_owned();
    let mut party = join(&host, &http, Role::Party, Some(code.clone())).await;
    // The party inherits beats on. The call reaches dry-run validation until the host turns it off.
    let (_, beats) = cookie_call(&http, &host, &party, "get_stream_beats", json!({})).await;
    assert_eq!(
        beats["structuredContent"]["error"]["code"], "UNSUPPORTED",
        "{beats}"
    );
    let changed = owner_call(
        &http,
        &host,
        &owner,
        "set_party_settings",
        json!({"beats":false}),
    )
    .await;
    assert_eq!(changed["isError"], false, "{changed}");
    let (status, beats) = cookie_call(&http, &host, &party, "get_stream_beats", json!({})).await;
    assert!(denied(status, &beats), "{beats}");
    let mut guest = guest;

    let party_tools: Vec<&str> = burrata_daemon::party::PARTY_GUEST_TOOLS.to_vec();
    let mut leaks = Vec::new();
    for (index, tool) in registry()
        .iter()
        .filter(|tool| tool.scope != "read")
        .enumerate()
    {
        // Each guest session has its own request budget (60 per ten seconds, counted before the
        // permission check): rejoin often enough that a RATE_LIMITED answer cannot stand in for a refusal.
        if index % 8 == 0 {
            guest = join(&host, &http, Role::Guest, None).await;
            party = join(&host, &http, Role::Party, Some(code.clone())).await;
        }
        for (who, cookie) in [("guest", &guest), ("party guest", &party)] {
            if who == "guest" && GUEST_MAY_CALL_ABOVE_READ.contains(&tool.name.as_str()) {
                continue;
            }
            if who == "party guest" && party_tools.contains(&tool.name.as_str()) {
                continue; // The party's own tools, pinned by the party policy tests.
            }
            let (status, body) = cookie_call(&http, &host, cookie, &tool.name, json!({})).await;
            if !denied(status, &body) {
                leaks.push(format!(
                    "{who}: {} ({}): {status} {body}",
                    tool.name, tool.scope
                ));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "guests reached higher tools:\n{}",
        leaks.join("\n")
    );
}

// ---- Track-artwork route contract -------------------------------------------------------------

fn seed_track(source: &RunningDaemon, dir: &Path, name: &str) -> String {
    use burrata_core::models::{LocalAsset, Track};
    let path = dir.join(format!("{name}.wav"));
    std::fs::write(&path, [0u8; 64]).unwrap();
    let id = format!("local:{name}");
    let track = Track {
        id: id.clone(),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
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

async fn track_artwork(
    http: &Client,
    host: &EmbeddedHost,
    id: &str,
    credential: Option<(&str, &str)>,
) -> u16 {
    let mut request = http
        .get(format!("{}/v1/assets/artwork/track", base(host)))
        .query(&[("track", id)])
        .header("origin", base(host));
    match credential {
        Some(("bearer", token)) => request = request.bearer_auth(token),
        Some((_, cookie)) => request = request.header("cookie", cookie),
        None => {}
    }
    request.send().await.unwrap().status().as_u16()
}

#[tokio::test(flavor = "multi_thread")]
async fn track_artwork_needs_a_reader_validates_the_id_and_applies_guest_stream_rules() {
    let dir = tempfile::tempdir().unwrap();
    let source = daemon(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let host = share(&source, &share_dir).await;
    let http = tls_client(&share_dir);
    let owner = owner_token(&host, &http).await;
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let track = seed_track(&source, &media, "art");

    // A reader is required.
    assert_eq!(track_artwork(&http, &host, &track, None).await, 401);
    assert_eq!(
        track_artwork(&http, &host, &track, Some(("bearer", "brt_not_a_token"))).await,
        401
    );
    assert_eq!(
        track_artwork(
            &http,
            &host,
            &track,
            Some(("cookie", "burrata_session=forged"))
        )
        .await,
        401
    );

    // The id is validated before anything is looked up.
    let too_long = "x".repeat(301);
    for bad in [
        "",
        too_long.as_str(),
        "local:a\nb",
        "local:a\u{7}b",
        "local:\u{0}",
    ] {
        assert_eq!(
            track_artwork(&http, &host, bad, Some(("bearer", &owner))).await,
            400,
            "{bad:?}"
        );
    }
    let longest_ok = "y".repeat(300);
    assert_eq!(
        track_artwork(&http, &host, &longest_ok, Some(("bearer", &owner))).await,
        404,
        "300 characters is within the limit"
    );

    // The owner reaches a known track: nothing is cached, so 404, never 403.
    assert_eq!(
        track_artwork(&http, &host, &track, Some(("bearer", &owner))).await,
        404
    );

    // A guest with nothing shared and a party guest with the track not queued are refused,
    // and an unknown id is refused the same way (no probing for which ids exist).
    // A listening guest: the host's saved policy shares nothing.
    let set = owner_call(
        &http,
        &host,
        &owner,
        "set_guest_access",
        json!({"permissions": {"library": {"mode": "none"}}}),
    )
    .await;
    assert_eq!(set["isError"], false, "{set}");
    let guest = join(&host, &http, Role::Guest, None).await;
    for id in [track.as_str(), "local:does-not-exist"] {
        assert_eq!(
            track_artwork(&http, &host, id, Some(("cookie", &guest))).await,
            403,
            "guest {id}"
        );
    }
    let started = owner_call(
        &http,
        &host,
        &owner,
        "party_start",
        json!({"autoStart": false, "shareLibrary": false}),
    )
    .await;
    let code = started["structuredContent"]["result"]["link"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_owned();
    let party = join(&host, &http, Role::Party, Some(code)).await;
    assert_eq!(
        track_artwork(&http, &host, &track, Some(("cookie", &party))).await,
        403,
        "party guest, track not queued"
    );
}

// ---- Provider credential redaction -------------------------------------------------------------

const SECRETS: &[(&str, &str)] = &[
    ("slskdApiKey", "SECRET-slskd-9f3a1c"),
    ("discogsToken", "SECRET-discogs-77be20"),
    ("lastfmApiKey", "SECRET-lastfm-5d41aa"),
    ("acoustidApiKey", "SECRET-acoustid-c0ffee"),
    ("lyricsTranslationApiKey", "SECRET-lyrics-b16b00"),
];

async fn call_with(daemon: &RunningDaemon, token: &str, name: &str, args: Value) -> Value {
    Client::new()
        .post(format!("http://{}/v1/call", daemon.addr))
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
async fn stored_provider_secrets_never_appear_in_settings_status_or_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = daemon(dir.path()).await;
    let full = daemon.tokens.full.clone();
    let mut seed = serde_json::Map::new();
    for (field, value) in SECRETS {
        seed.insert((*field).into(), json!(value));
    }
    seed.insert(
        "settings".into(),
        json!({"slskd": {"enabled": true, "baseUrl": "http://127.0.0.1:5030"}}),
    );
    let saved = call_with(&daemon, &full, "save_connections", Value::Object(seed)).await;
    assert_eq!(saved["isError"], false, "{saved}");
    assert!(
        !saved.to_string().contains("SECRET-"),
        "save_connections echoed a secret: {saved}"
    );

    // The fixture is live: connections report presence of the saved slskd setup.
    let presence = call_with(&daemon, &full, "get_connections", json!({}))
        .await
        .to_string();
    assert!(presence.contains("slskd"), "{presence}");

    let mut checked = 0;
    for (name, args) in [
        ("get_settings", json!({})),
        ("get_connections", json!({})),
        ("get_app_status", json!({})),
        ("get_app_status", json!({"detail": "summary"})),
        ("get_capabilities", json!({})),
        ("get_playback_diagnostics_status", json!({})),
        ("get_playback_diagnostics_report", json!({})),
        ("get_automation_audit", json!({})),
        ("list_recent_failures", json!({})),
        ("get_server_link_status", json!({})),
        ("get_my_permissions", json!({})),
        ("get_guest_access", json!({})),
        ("get_autotag_settings", json!({})),
        ("get_acquisition_preferences", json!({})),
        ("get_managed_slskd_download_settings", json!({})),
        ("get_device_sync_status", json!({})),
        ("get_bridge_status", json!({})),
    ] {
        let reply = call_with(&daemon, &full, name, args).await.to_string();
        for (_, secret) in SECRETS {
            assert!(
                !reply.contains(secret),
                "{name} leaked a stored secret: {reply}"
            );
        }
        checked += 1;
    }
    assert!(checked > 15);

    // The control audit records that save_connections ran, never its secret arguments.
    let audit = call_with(&daemon, &full, "get_automation_audit", json!({}))
        .await
        .to_string();
    assert!(audit.contains("save_connections"), "{audit}");

    // A read-scope token sees the same redacted view.
    for name in ["get_settings", "get_connections", "get_app_status"] {
        let reply = call_with(&daemon, &daemon.tokens.read_only, name, json!({})).await;
        for (_, secret) in SECRETS {
            assert!(!reply.to_string().contains(secret), "{name}: {reply}");
        }
    }
    daemon.shutdown().await;
}

// ---- Filesystem confinement --------------------------------------------------------------------

async fn raw(addr: std::net::SocketAddr, target: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, text)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_static_file_route_cannot_leave_the_ui_root() {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).unwrap();
    std::fs::write(ui.join("index.html"), "<html>app-shell</html>").unwrap();
    std::fs::write(ui.join("assets/app.js"), "console.log(1)").unwrap();
    let outside = dir.path().join("outside-secret.txt");
    std::fs::write(&outside, "TOP-SECRET-OUTSIDE").unwrap();
    std::fs::create_dir_all(dir.path().join("outside-dir")).unwrap();
    std::fs::write(
        dir.path().join("outside-dir/inner.txt"),
        "TOP-SECRET-OUTSIDE",
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, ui.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside-dir"), ui.join("assets/dirlink"))
            .unwrap();
    }

    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.web_ui = Some(ui.clone());
    let daemon = start(config).await.unwrap();

    // Sanity: the root is served, so the refusals below are confinement, not a dead route.
    let (status, body) = raw(daemon.addr, "/assets/app.js").await;
    assert_eq!(status, 200, "{body}");

    let absolute = outside.to_string_lossy().trim_start_matches('/').to_owned();
    let mut attempts: Vec<String> = [
        "/../outside-secret.txt",
        "/assets/../../outside-secret.txt",
        "/./../outside-secret.txt",
        "/%2e%2e/outside-secret.txt",
        "/%2E%2E/outside-secret.txt",
        "/assets/%2e%2e/%2e%2e/outside-secret.txt",
        "/..%2foutside-secret.txt",
        "/%2e%2e%2foutside-secret.txt",
        "/%252e%252e/outside-secret.txt",
        "/..%5coutside-secret.txt",
        "//outside-secret.txt",
        "/outside-secret.txt%00.html",
        #[cfg(unix)]
        "/link.txt",
        #[cfg(unix)]
        "/assets/dirlink/inner.txt",
        #[cfg(unix)]
        "/assets/dirlink/../inner.txt",
    ]
    .iter()
    .map(|path| (*path).to_owned())
    .collect();
    attempts.push(format!("/{absolute}"));
    attempts.push(format!("//{absolute}"));
    attempts.push(format!("/%2f{}", absolute.replace('/', "%2f")));
    for path in attempts {
        let (status, body) = raw(daemon.addr, &path).await;
        assert!(
            !body.contains("TOP-SECRET-OUTSIDE"),
            "{path} leaked a file outside the UI root (status {status})"
        );
    }
    daemon.shutdown().await;
}
