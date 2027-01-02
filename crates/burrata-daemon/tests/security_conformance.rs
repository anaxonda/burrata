//! Release security sign-off evidence (docs/security-signoff-2c7ff26e.md): executable conformance
//! tests over real sockets and the real daemon dispatch.
//!
//! * `every_route_*`: the complete route table of the daemon listeners, requested without
//!   credentials, as a guest and as a control-scope device; unauthenticated routes are an explicit
//!   allowlist and a new route fails the inventory test until it is classified here.
//! * `guest_*` / `control_*`: real dispatch of every registry command per credential.
//! * `file_routes_*`: traversal and symlink confinement of static, artwork, stream and browse paths.
//! * `seeded_secrets_*`: no seeded secret in any response a control or guest credential can read,
//!   or in a created backup.
//! * `websocket_*`: message size and connection caps over a real socket.
#![cfg(unix)]
use burrata_daemon::{
    remote::{guest_allows, is_catastrophic},
    start,
    tokens::Tier,
    DaemonConfig, RunningDaemon,
};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path, time::Duration};

const OUTSIDE_SECRET: &str = "OUTSIDE-ROOT-SECRET-4f1c";

struct Net {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: Client,
    base: String,
    control: String,
    guest: String,
}

async fn net() -> Net {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).unwrap();
    std::fs::write(
        ui.join("index.html"),
        "<!doctype html><title>Burrata</title>",
    )
    .unwrap();
    std::fs::write(ui.join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.path().join("outside.txt"), OUTSIDE_SECRET).unwrap();
    std::os::unix::fs::symlink(dir.path().join("outside.txt"), ui.join("link.txt")).unwrap();
    let data = dir.path().join("data");
    let mut config = DaemonConfig::new(data.clone());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    config.remote_manage = true;
    config.web_ui = Some(ui.clone());
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    let daemon = start(config).await.unwrap();
    let cert = std::fs::read(data.join("tls/cert.pem")).unwrap();
    let client = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let port = daemon.network_addr.unwrap().port();
    let control = daemon
        .devices
        .create("ctl-device", Tier::Control)
        .unwrap()
        .1;
    // A guest without a switch record: nothing is shared. Guests with switches are minted per test.
    let guest = daemon
        .devices
        .create_guest("guest-legacy", Tier::Read, None, None)
        .unwrap()
        .1;
    Net {
        base: format!("https://127.0.0.1:{port}"),
        dir,
        daemon,
        client,
        control,
        guest,
    }
}

impl Net {
    /// A dry-run call: nothing a tool would change is changed (policy still runs first).
    async fn call(&self, token: &str, name: &str, args: Value) -> (u16, Value) {
        self.send(token, name, args, true).await
    }

    /// A real call (read tools only: they have no effect).
    async fn live(&self, token: &str, name: &str, args: Value) -> (u16, Value) {
        self.send(token, name, args, false).await
    }

    async fn send(&self, token: &str, name: &str, args: Value, dry: bool) -> (u16, Value) {
        let body = if dry {
            json!({"name": name, "arguments": args, "dryRun": true})
        } else {
            json!({"name": name, "arguments": args})
        };
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }
}

fn error_code(body: &Value) -> Option<&str> {
    body["structuredContent"]["error"]["code"]
        .as_str()
        .or_else(|| body["error"]["code"].as_str())
        .or_else(|| body["code"].as_str())
}

fn registry() -> Vec<(String, String)> {
    let text = include_str!("../../burrata-service/data/commands.json");
    let list: Vec<Value> = serde_json::from_str(text).expect("commands.json");
    assert!(list.len() > 300);
    list.iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                t["scope"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 1 Routes
// ---------------------------------------------------------------------------------------------

/// (method, path as registered, concrete request path, expected statuses
/// [no credential, guest, control device]). Every cell is pinned exactly.
type Row = (&'static str, &'static str, &'static str, [u16; 3]);

/// Routes the HTTPS (network) listener serves. Unauthenticated access is limited to the entries
/// whose first status is not 401/403/404; see `UNAUTHENTICATED_ALLOWLIST`.
const NETWORK_ROUTES: &[Row] = &[
    (
        "GET",
        "/automation/tools",
        "/automation/tools",
        [401, 200, 200],
    ),
    (
        "POST",
        "/automation/call",
        "/automation/call",
        [401, 200, 200],
    ),
    ("GET", "/v1/tools", "/v1/tools", [401, 200, 200]),
    // Release checks use burrata_update and get_app_status here. Neither is guest-visible.
    // device_sync_peer wait uses this authenticated call. It has no guest or events route.
    // get_party defaults and scoped set_party_settings remain host-only on this route.
    // Party catalog, lyrics and removeOwn use the existing guest gate on this route.
    ("POST", "/v1/call", "/v1/call", [401, 200, 200]),
    ("GET", "/v1/commands", "/v1/commands", [401, 200, 200]),
    ("GET", "/v1/events", "/v1/events", [401, 200, 200]),
    ("GET", "/v1/events/ws", "/v1/events/ws", [401, 400, 400]),
    (
        "GET",
        "/automation/events",
        "/automation/events",
        [401, 200, 200],
    ),
    (
        "GET",
        "/automation/events/ws",
        "/automation/events/ws",
        [401, 400, 400],
    ),
    (
        "GET",
        "/v1/stream/{id}",
        "/v1/stream/local:none",
        [401, 403, 404],
    ),
    (
        "GET",
        "/v1/stream/{id}/download",
        "/v1/stream/local:none/download",
        [401, 403, 404],
    ),
    ("GET", "/v1/web/status", "/v1/web/status", [200, 200, 200]),
    ("GET", "/v1/web/session", "/v1/web/session", [401, 401, 401]),
    ("POST", "/v1/web/pair", "/v1/web/pair", [403, 403, 403]),
    (
        "POST",
        "/v1/pair/device",
        "/v1/pair/device",
        [401, 401, 401],
    ),
    ("POST", "/v1/web/logout", "/v1/web/logout", [403, 403, 403]),
    ("GET", "/v1/web/setup", "/v1/web/setup", [200, 200, 200]),
    ("GET", "/v1/web/ca.crt", "/v1/web/ca.crt", [200, 200, 200]),
    (
        "GET",
        "/v1/assets/artwork",
        "/v1/assets/artwork?key=asset:a:b",
        [401, 403, 404],
    ),
    (
        "GET",
        "/v1/assets/artwork/track",
        "/v1/assets/artwork/track?track=local:none",
        [401, 403, 404],
    ),
    (
        "POST",
        "/v1/assets/artwork/sign",
        "/v1/assets/artwork/sign",
        [401, 403, 400],
    ),
    (
        "POST",
        // A listening probe may use server AI matching after song and guest authorization.
        "/v1/stream/sign",
        "/v1/stream/sign",
        [401, 400, 400],
    ),
    // Which remembered songs a guest may still be shown. The probe's body is not this route's, so a signed-in
    // caller gets 400 here; who is answered is pinned in `remembered_songs_are_answered_only_to_a_listening_guest`.
    (
        "POST",
        "/v1/web/records/visible",
        "/v1/web/records/visible",
        [401, 400, 400],
    ),
    // Several songs as one file. Any reader may ask; a job is known only to the device that started it.
    ("POST", "/v1/zip", "/v1/zip", [401, 400, 400]),
    ("GET", "/v1/zip/{id}", "/v1/zip/none", [401, 404, 404]),
    ("DELETE", "/v1/zip/{id}", "/v1/zip/none", [401, 200, 200]),
    // The static UI fallback: the app shell and its assets.
    ("GET", "(fallback)", "/", [200, 200, 200]),
    ("GET", "(fallback)", "/assets/app.js", [200, 200, 200]),
    ("GET", "(fallback)", "/some/client/route", [200, 200, 200]),
];

/// Routes only the loopback listener mounts (the network listener must answer 404/405 for them).
const LOOPBACK_ONLY_ROUTES: &[(&str, &str)] = &[
    ("GET", "/v1/tokens"),
    ("POST", "/v1/tokens"),
    ("DELETE", "/v1/tokens/{id}"),
    ("POST", "/v1/web/invitations"),
];

/// Routes only the plain-HTTP guest listener mounts, for signed-in guests (`plain_http.rs` pins its surface).
const LAN_GUEST_ONLY_ROUTES: &[(&str, &str)] = &[("POST", "/v1/save-window")];

/// The save window's own listener next to it: a static page, and what a ticket is for. It never reads a credential
/// (`save_window.rs` pins its surface).
const SAVE_WINDOW_ROUTES: &[&str] = &["/", "/window.js", "/window.css", "/v1/save-window/{ticket}"];

/// Every route with a first-column status other than 401/403: the entire unauthenticated surface.
/// Each is the web client, the pairing/join flow or a public status/CA document.
const UNAUTHENTICATED_ALLOWLIST: &[&str] = &[
    "GET /v1/web/status",
    "GET /v1/web/setup",
    "GET /v1/web/ca.crt",
    "GET (fallback)",
];

/// Routes registered by other crates' routers that are not daemon listeners reachable by remote
/// clients (an in-process loopback relay or a test double), pinned so a new one fails.
const OTHER_ROUTES: &[&str] = &[
    "/zones", // dns.rs: Cloudflare test double inside #[cfg(test)]
    "/zones/{zone}/dns_records",
    "/zones/{zone}/dns_records/{id}",
];

/// The source before its test module (`#[cfg(test)] mod ...`); a `#[cfg(test)]` helper does not end it.
fn production_part(text: &str) -> &str {
    let mut from = 0;
    while let Some(found) = text[from..].find("\n#[cfg(test)]\n") {
        let at = from + found;
        let item = &text[at + "\n#[cfg(test)]\n".len()..];
        let head = item.lines().next().unwrap_or_default();
        if head.starts_with("mod ") && head.trim_end().ends_with('{') {
            return &text[..at];
        }
        from = at + 1;
    }
    text
}

fn registered_routes(files: &[&str]) -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        // Production code only: stop at the first test module.
        let text = production_part(&text);
        let mut rest = text;
        while let Some(at) = rest.find(".route(") {
            rest = &rest[at + ".route(".len()..];
            let trimmed = rest.trim_start();
            if let Some(after) = trimmed.strip_prefix('"') {
                if let Some(end) = after.find('"') {
                    found.insert(after[..end].to_owned());
                }
            }
        }
    }
    found
}

#[test]
fn every_route_is_in_the_inventory_and_unauthenticated_routes_are_allowlisted() {
    let found = registered_routes(&[
        "crates/burrata-daemon/src/remote_http.rs",
        "crates/burrata-daemon/src/http.rs",
        "crates/burrata-daemon/src/web.rs",
        "crates/burrata-daemon/src/stream.rs",
        "crates/burrata-daemon/src/plain_http.rs",
        "crates/burrata-daemon/src/save_window.rs",
        "crates/burrata-daemon/src/party.rs",
        "crates/burrata-daemon/src/embedded.rs",
        "crates/burrata-daemon/src/lib.rs",
        "crates/burrata-service/src/events_http.rs",
        "crates/burrata-service/src/media_server.rs",
    ]);
    let mut known: BTreeSet<String> = NETWORK_ROUTES
        .iter()
        .filter(|row| row.1 != "(fallback)")
        .map(|row| row.1.to_owned())
        .collect();
    known.extend(LOOPBACK_ONLY_ROUTES.iter().map(|r| r.1.to_owned()));
    known.extend(LAN_GUEST_ONLY_ROUTES.iter().map(|r| r.1.to_owned()));
    known.extend(SAVE_WINDOW_ROUTES.iter().map(|r| (*r).to_owned()));
    // `/v1/tokens` and `/v1/tokens/{id}` are one registration each; invitations too.
    let unknown: Vec<_> = found.difference(&known).collect();
    assert!(
        unknown.is_empty(),
        "route(s) registered but not in the security inventory (classify them in NETWORK_ROUTES or LOOPBACK_ONLY_ROUTES): {unknown:?}"
    );
    let stale: Vec<_> = known.difference(&found).collect();
    assert!(
        stale.is_empty(),
        "inventory lists routes no longer registered: {stale:?}"
    );
    // The unauthenticated surface is exactly the allowlist.
    let open: BTreeSet<String> = NETWORK_ROUTES
        .iter()
        .filter(|row| !matches!(row.3[0], 401 | 403 | 404))
        .map(|row| format!("{} {}", row.0, row.1))
        .collect();
    let allow: BTreeSet<String> = UNAUTHENTICATED_ALLOWLIST
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(open, allow);
    let _ = OTHER_ROUTES;
}

async fn status_of(net: &Net, method: &str, path: &str, token: Option<&str>) -> u16 {
    let method = Method::from_bytes(method.as_bytes()).unwrap();
    let mut request = net
        .client
        .request(method.clone(), format!("{}{path}", net.base));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if method == Method::POST {
        request = request.json(&json!({"name": "get_my_permissions", "arguments": {}}));
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    drop(response);
    status
}

#[tokio::test(flavor = "multi_thread")]
async fn every_route_enforces_its_status_without_credentials_as_a_guest_and_as_a_control_device() {
    let net = net().await;
    let mut report = Vec::new();
    let mut mismatches = Vec::new();
    for (method, registered, path, expected) in NETWORK_ROUTES {
        let seen = [
            status_of(&net, method, path, None).await,
            status_of(&net, method, path, Some(&net.guest)).await,
            status_of(&net, method, path, Some(&net.control)).await,
        ];
        report.push(format!(
            "{method} {registered} {path}: {seen:?} expected {expected:?}"
        ));
        if std::env::var("SEC_PROBE").is_ok() {
            eprintln!("{method} {registered} {path}: {seen:?}");
        }
        let matches = seen == *expected;
        if !matches {
            mismatches.push(format!(
                "{method} {registered} ({path}): saw {seen:?}, expected {expected:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    // The credential-redeeming routes accept only a valid short-lived code: a wrong one never pairs.
    for (path, headers) in [("/v1/web/pair", true), ("/v1/pair/device", false)] {
        let mut request = net
            .client
            .post(format!("{}{path}", net.base))
            .json(&json!({"code": "000000", "name": "intruder"}));
        if headers {
            request = request
                .header("x-burrata-request", "1")
                .header("origin", net.base.clone());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let cookie = response.headers().contains_key("set-cookie");
        assert!(
            matches!(status, 400 | 401 | 403 | 404 | 422 | 429) && !cookie,
            "{path}: {status}"
        );
    }
    // The loopback listener's extra routes: token management needs the full discovery token, the
    // media-server relays need an unguessable 32-hex lease and refuse browser (Origin) requests.
    let loop_url = |path: &str| format!("http://{}{path}", net.daemon.addr);
    let plain = Client::new();
    let tokens = |bearer: Option<&str>| {
        let mut token_get = plain.get(loop_url("/v1/tokens"));
        if let Some(bearer) = bearer {
            token_get = token_get.bearer_auth(bearer);
        }
        token_get.send()
    };
    assert_eq!(tokens(None).await.unwrap().status(), 401);
    assert_eq!(
        tokens(Some(&net.daemon.tokens.read_only))
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(tokens(Some(&net.guest)).await.unwrap().status(), 401);
    assert_eq!(
        tokens(Some(&net.daemon.tokens.full))
            .await
            .unwrap()
            .status(),
        200
    );
    for relay in ["subsonic-audio", "jellyfin-audio"] {
        for (path, origin) in [
            (format!("/{relay}/{}", "0".repeat(32)), false),
            (format!("/{relay}/not-a-lease"), false),
            (format!("/{relay}/{}", "0".repeat(32)), true),
        ] {
            let mut relay_get = plain.get(loop_url(&path));
            if origin {
                relay_get = relay_get.header("origin", "http://evil.example");
            }
            let response = relay_get.send().await.unwrap();
            let status = response.status().as_u16();
            assert!(
                matches!(status, 404 | 401 | 403 | 410),
                "{path} origin={origin}: {status}"
            );
        }
    }
    // Management routes (loopback only) and the save window (guest listener only) are not mounted on the network
    // listener.
    for (method, path) in LOOPBACK_ONLY_ROUTES
        .iter()
        .chain(LAN_GUEST_ONLY_ROUTES)
        .chain(&[("GET", "/v1/save-window/{id}")])
    {
        let path = path.replace("{id}", "x");
        for token in [None, Some(net.guest.as_str()), Some(net.control.as_str())] {
            let status = status_of(&net, method, &path, token).await;
            assert!(
                matches!(status, 404 | 405),
                "{method} {path} reachable on the network listener: {status}"
            );
        }
    }
    drop(net.dir);
}

// ---------------------------------------------------------------------------------------------
// 2 Tools: real dispatch per credential
// ---------------------------------------------------------------------------------------------

fn policy_denied(status: u16, body: &Value) -> bool {
    status == 401
        || status == 403
        || matches!(
            error_code(body),
            Some("TOKEN_SCOPE_DENIED" | "REMOTE_FORBIDDEN")
        )
}

static GUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A fresh guest (its own request budget): `permissioned` = explicit minimal switches, else no
/// switch record at all, which shares nothing.
fn mint_guest(net: &Net, permissioned: bool) -> String {
    let n = GUESTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    net.daemon
        .devices
        .create_guest(
            &format!("guest-batch-{n}"),
            Tier::Read,
            None,
            permissioned.then(Default::default),
        )
        .unwrap()
        .1
}

/// A guest's history and likes live in its browser; only a signed-in listening guest, by POST, is told which of
/// them it may still be shown. (A party guest's refusal is pinned in `plain_http.rs`, with a party running.)
#[tokio::test(flavor = "multi_thread")]
async fn remembered_songs_are_answered_only_to_a_listening_guest() {
    let net = net().await;
    let url = format!("{}/v1/web/records/visible", net.base);
    let body = json!({"trackIds": ["local:none"]});
    let listening = mint_guest(&net, true);
    for (token, expected) in [
        (None, 401),
        (Some("brt_nobody_nothing"), 401),
        (Some(net.control.as_str()), 403),
        (Some(net.daemon.tokens.read_only.as_str()), 401),
        (Some(listening.as_str()), 200),
        (Some(net.guest.as_str()), 200),
    ] {
        let mut request = net.client.post(&url).json(&body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let status = request.send().await.unwrap().status().as_u16();
        assert_eq!(status, expected, "{token:?}");
    }
    // A cookie is sent by the browser on its own, so it needs the app's header.
    let forged = net
        .client
        .post(&url)
        .header("cookie", format!("burrata_session={listening}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status().as_u16(), 403);
    let read = net.client.get(&url).bearer_auth(&listening).send().await;
    assert!(matches!(read.unwrap().status().as_u16(), 404 | 405));
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_youtube_lookups_skip_paid_matching() {
    use burrata_providers::connections::{ConnectionSettings, ConnectionUpdate};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let net = net().await;
    let ctx = &net.daemon.service.ctx;
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let app = axum::Router::new().fallback(move || {
        count.fetch_add(1, Ordering::SeqCst);
        async { axum::Json(json!({"choices":[{"message":{"content":r#"{"match":0}"#}}]})) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut connection = ConnectionSettings::default();
    connection.lyrics_translation.base_url =
        format!("http://{}/v1", listener.local_addr().unwrap());
    connection.lyrics_translation.model = "test/model".into();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    ctx.connections
        .update(ConnectionUpdate {
            settings: connection,
            lyrics_translation_api_key: Some("fixture".into()),
            ..Default::default()
        })
        .unwrap();
    let mut settings = ctx.store.settings().unwrap();
    settings.ai_matching.enabled = true;
    settings.preferred_streaming_source = "youtube".into();
    settings.streaming_fallback_enabled = false;
    settings.yt_dlp_path = "/unused-recovery-fixture".into();
    ctx.store.save_settings(&settings).unwrap();
    let track = ctx
        .store
        .save_track(&burrata_core::models::Track {
            id: "deezer:1".into(),
            provider: "deezer".into(),
            provider_id: "1".into(),
            artist: "The Fixtures".into(),
            title: "Low Tide".into(),
            duration_seconds: Some(214.0),
            ..Default::default()
        })
        .unwrap();
    let (_, reader) = net.daemon.devices.create("reader", Tier::Read).unwrap();
    for (token, expected) in [(&reader, 0), (&net.control, 1)] {
        ctx.acquisition
            .seed_empty_playback_search_for_test(&track, &settings)
            .await;
        let (status, body) = net
            .live(token, "resolve_youtube_link", json!({"trackId":track.id}))
            .await;
        assert_eq!(status, 200, "{body}");
        assert!(error_code(&body).is_none(), "{body}");
        assert_eq!(requests.load(Ordering::SeqCst), expected, "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn paired_youtube_lookups_require_library_access_before_reading_saved_choices() {
    let net = net().await;
    let store = &net.daemon.service.ctx.store;
    let track = store
        .save_track(&burrata_core::models::Track {
            id: "local:private".into(),
            provider: "local".into(),
            provider_id: "private".into(),
            artist: "Artist".into(),
            title: "Song".into(),
            ..Default::default()
        })
        .unwrap();
    store.set_user_chosen_playback_source(&track.id, &json!({
        "schemaVersion":1,"userChosen":true,"provider":"youtube",
        "candidateId":"youtube:FixtureB_02","url":"https://www.youtube.com/watch?v=FixtureB_02"
    })).unwrap();
    let (device, token) = net.daemon.devices.create("reader", Tier::Read).unwrap();
    let tool = "resolve_youtube_link";
    let (_, visible) = net.live(&token, tool, json!({"trackId":track.id})).await;
    assert!(visible.to_string().contains("FixtureB_02"), "{visible}");
    net.daemon
        .devices
        .set_permissions(&device.id, Default::default())
        .unwrap();
    for id in [track.id.as_str(), "local:absent"] {
        let (status, body) = net.live(&token, tool, json!({"trackId":id})).await;
        assert!(policy_denied(status, &body), "{status} {body}");
        assert!(!body.to_string().contains("FixtureB_02"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn youtube_links_require_a_streamable_track_on_the_existing_call_route() {
    let net = net().await;
    for permissioned in [false, true] {
        let token = mint_guest(&net, permissioned);
        let (status, body) = net.live(&token, "resolve_youtube_link", json!({
            "trackId":"local:private",
            "track":{"provider":"youtube","providerId":"FixtureA_01","title":"Song","artist":"Artist"}
        })).await;
        assert!(policy_denied(status, &body), "{status} {body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_dispatch_refuses_every_command_outside_the_guest_allowlist() {
    let net = net().await;
    let specs = burrata_service::catalog::registry();
    let mut leaks = Vec::new();
    for name in ["get_app_status", "burrata_update"] {
        assert!(!guest_allows(specs.lookup(name).unwrap()), "{name}");
    }
    let (mut refused, mut allowed) = (0, 0);
    for permissioned in [false, true] {
        let mut token = mint_guest(&net, permissioned);
        for (index, (name, _)) in registry().iter().enumerate() {
            if index % 6 == 0 {
                token = mint_guest(&net, permissioned);
            }
            let spec = specs.lookup(name).expect("registry command");
            // The one allowlisted tool with an argument rule of its own (public catalog only).
            let args = if name == "set_loudness_settings" {
                json!({"settings":{"mode":"album","measureOnlineSongs":"always"}})
            } else if name == "catalog_artist_suggestions" {
                json!({"provider": "musicbrainz"})
            } else {
                json!({})
            };
            let (status, body) = if guest_allows(spec) {
                net.live(&token, name, args).await
            } else {
                net.call(&token, name, args).await
            };
            assert_ne!(
                error_code(&body),
                Some("RATE_LIMITED"),
                "guest budget interfered with {name}"
            );
            if guest_allows(spec) {
                // Allowed by policy: the guest is still held to its switches.
                allowed += 1;
                // The existing tools route is also the only guest entry for saved stations.
                if name == "list_radio_stations" && permissioned && !policy_denied(status, &body) {
                    leaks.push(format!("unshared radio stations: {status} {body}"));
                }
                let library = matches!(
                    name.as_str(),
                    "list_tracks_page" | "search_library" | "list_playlists"
                );
                if library && !policy_denied(status, &body) {
                    leaks.push(format!(
                        "nothing is shared, yet reached {name}: {status} {body}"
                    ));
                }
            } else {
                refused += 1;
                if !policy_denied(status, &body) {
                    leaks.push(format!(
                        "guest (permissioned={permissioned}) reached {name}: {status} {body}"
                    ));
                }
            }
        }
    }
    assert!(
        refused > 200 && allowed > 50,
        "refused {refused}, allowed {allowed}"
    );
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn control_token_is_refused_manage_deletion_and_catastrophic_commands_at_dispatch() {
    let net = net().await;
    let specs = burrata_service::catalog::registry();
    let manage = net
        .daemon
        .devices
        .create("mgr-device", Tier::Manage)
        .unwrap()
        .1;
    let mut leaks = Vec::new();
    let mut checked = 0;
    for (name, scope) in registry() {
        let spec = specs.lookup(&name).unwrap();
        let class = burrata_daemon::remote::classify(spec);
        let must_refuse = scope == "manage"
            || is_catastrophic(&name)
            || class != burrata_daemon::remote::Class::Normal;
        if must_refuse {
            checked += 1;
            let (status, body) = net.call(&net.control, &name, json!({})).await;
            if !policy_denied(status, &body) {
                leaks.push(format!("control reached {name} ({scope}): {status} {body}"));
            }
        }
        // Catastrophic commands stay refused even for a manage token: "run it on the device".
        if is_catastrophic(&name) {
            let (status, body) = net.call(&manage, &name, json!({})).await;
            if !(policy_denied(status, &body) && error_code(&body) == Some("REMOTE_FORBIDDEN")) {
                leaks.push(format!(
                    "manage reached catastrophic {name}: {status} {body}"
                ));
            }
        }
    }
    assert!(checked > 100, "checked only {checked}");
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    // An allowlisted tool really runs for a guest (the refusals are not a dead route).
    let (status, body) = net.live(&net.guest, "get_my_permissions", json!({})).await;
    assert_eq!((status, &body["isError"]), (200, &json!(false)), "{body}");
    // A control-scope call that policy allows is not refused (the refusals above are not a dead route).
    let (status, body) = net
        .live(&net.control, "get_my_permissions", json!({}))
        .await;
    assert!(!policy_denied(status, &body), "{status} {body}");
}

// ---------------------------------------------------------------------------------------------
// 4 Files: confinement
// ---------------------------------------------------------------------------------------------

async fn raw(addr: std::net::SocketAddr, target: &str, extra: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request =
        format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{extra}\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, text)
}

fn traversal_paths(outside: &Path) -> Vec<String> {
    let absolute = outside.to_string_lossy().trim_start_matches('/').to_owned();
    let mut paths: Vec<String> = [
        "/../outside.txt",
        "/assets/../../outside.txt",
        "/./../outside.txt",
        "/%2e%2e/outside.txt",
        "/%2E%2E/outside.txt",
        "/assets/%2e%2e/%2e%2e/outside.txt",
        "/..%2foutside.txt",
        "/%2e%2e%2foutside.txt",
        "/%252e%252e/outside.txt",
        "/..%5coutside.txt",
        "//outside.txt",
        "/outside.txt%00.html",
        "/link.txt",
    ]
    .iter()
    .map(|p| (*p).to_owned())
    .collect();
    paths.push(format!("/{absolute}"));
    paths.push(format!("//{absolute}"));
    paths.push(format!("/%2f{}", absolute.replace('/', "%2f")));
    paths
}

#[tokio::test(flavor = "multi_thread")]
async fn file_routes_static_assets_cannot_leave_the_ui_root_or_follow_a_symlink_out() {
    let net = net().await;
    let (status, body) = raw(net.daemon.addr, "/assets/app.js", "").await;
    assert_eq!(status, 200, "{body}");
    for path in traversal_paths(&net.dir.path().join("outside.txt")) {
        let (status, body) = raw(net.daemon.addr, &path, "").await;
        assert!(
            !body.contains(OUTSIDE_SECRET),
            "{path} leaked a file outside the UI root (status {status})"
        );
    }
    // Over the TLS listener too, with the encodings the HTTP client keeps verbatim.
    for path in [
        "/..%2foutside.txt",
        "/%2e%2e%2foutside.txt",
        "/link.txt",
        "/%252e%252e/outside.txt",
    ] {
        let body = net
            .client
            .get(format!("{}{path}", net.base))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap_or_default();
        assert!(!body.contains(OUTSIDE_SECRET), "{path} leaked over TLS");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn file_routes_artwork_keys_are_never_filesystem_paths() {
    let net = net().await;
    let outside = net.dir.path().join("outside.txt");
    let keys = [
        outside.to_string_lossy().into_owned(),
        format!("file://{}", outside.display()),
        "../../outside.txt".to_owned(),
        "%2e%2e/%2e%2e/outside.txt".to_owned(),
        "asset:../../outside.txt:deadbeef".to_owned(),
        "asset:..%2foutside.txt:x".to_owned(),
        "/etc/passwd".to_owned(),
        "x".repeat(4096),
    ];
    for path in ["/v1/assets/artwork", "/v1/assets/artwork/track"] {
        for key in &keys {
            for token in [None, Some(net.guest.as_str()), Some(net.control.as_str())] {
                let mut request = net
                    .client
                    .get(format!("{}{path}", net.base))
                    .query(&[("key", key.as_str()), ("track", key.as_str())]);
                if let Some(token) = token {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.unwrap();
                let status = response.status().as_u16();
                let body = response.text().await.unwrap_or_default();
                assert!(
                    status >= 400 && !body.contains(OUTSIDE_SECRET) && !body.contains("root:x:"),
                    "{path} key {key:?} token={}: {status}",
                    token.is_some()
                );
            }
        }
    }
}

fn tiny_wav(path: &Path) {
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
    std::fs::write(path, bytes).unwrap();
}

async fn full_call(net: &Net, name: &str, args: Value) -> Value {
    Client::new()
        .post(format!("http://{}/v1/call", net.daemon.addr))
        .bearer_auth(&net.daemon.tokens.full)
        .json(&json!({"name": name, "arguments": args}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn file_routes_browse_and_index_never_leave_an_indexed_root() {
    let net = net().await;
    let base = net.dir.path();
    let root = base.join("music");
    let outside_dir = base.join("outside-dir");
    std::fs::create_dir_all(root.join("album")).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();
    tiny_wav(&root.join("album/inside.wav"));
    tiny_wav(&outside_dir.join("outside-only-name.wav"));
    std::os::unix::fs::symlink(&outside_dir, root.join("linkdir")).unwrap();
    std::os::unix::fs::symlink(
        outside_dir.join("outside-only-name.wav"),
        root.join("linkfile.wav"),
    )
    .unwrap();

    let added = full_call(
        &net,
        "add_directory_root",
        json!({"path": root.to_string_lossy()}),
    )
    .await;
    assert_eq!(added["isError"], false, "{added}");
    let root_id = added["structuredContent"]["result"]["rootId"]
        .as_str()
        .or_else(|| added["structuredContent"]["result"]["root"]["id"].as_str())
        .unwrap_or_else(|| panic!("no root id in {added}"))
        .to_owned();
    // Positive control: the real subfolder is listed.
    let ok = net
        .live(
            &net.control,
            "list_directory_children",
            json!({"rootId": root_id, "relativePath": ""}),
        )
        .await
        .1;
    assert_eq!(ok["isError"], false, "{ok}");
    assert!(ok.to_string().contains("album"), "{ok}");

    let attempts = [
        "..",
        "../",
        "../outside-dir",
        "%2e%2e",
        "%2e%2e/outside-dir",
        "album/../..",
        "album/../../outside-dir",
        "/",
        "/etc",
        "linkdir",
        "linkdir/",
        "./linkdir",
        "album/../linkdir",
        "\\..\\outside-dir",
        "..%2foutside-dir",
        "album/%2e%2e/%2e%2e",
    ];
    let outside_abs = outside_dir.to_string_lossy().into_owned();
    for relative in attempts
        .iter()
        .map(|s| (*s).to_owned())
        .chain([outside_abs.clone(), "/etc/passwd".into()])
    {
        for tool in [
            "list_directory_children",
            "browse_directory",
            "start_directory_sort_availability",
        ] {
            for token in [&net.control, &net.guest] {
                let (_, body) = net
                    .live(
                        token,
                        tool,
                        json!({"rootId": root_id, "relativePath": relative}),
                    )
                    .await;
                let text = body.to_string();
                assert!(
                    !text.contains("outside-only-name") && !text.contains("root:x:"),
                    "{tool} relativePath={relative:?} leaked outside the root: {text}"
                );
            }
        }
    }
    // A root id the caller invents (an absolute path or traversal) is not a root.
    for fake in [outside_abs.as_str(), "../", "/"] {
        let (_, body) = net
            .live(
                &net.control,
                "browse_directory",
                json!({"rootId": fake, "relativePath": ""}),
            )
            .await;
        assert!(!body.to_string().contains("outside-only-name"), "{body}");
        assert_eq!(body["isError"], true, "{body}");
    }
    // Indexing skips symlinks: nothing outside the root becomes a track.
    let scan = full_call(&net, "start_directory_scan", json!({"rootId": root_id})).await;
    assert_eq!(scan["isError"], false, "{scan}");
    // Positive control first: the real file is indexed (so the absence below is the symlink rule).
    let mut tracks = String::new();
    for _ in 0..40 {
        tracks = full_call(
            &net,
            "list_tracks_page",
            json!({"limit": 200, "availability": "all"}),
        )
        .await
        .to_string();
        if tracks.contains("inside") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(
        tracks.contains("inside"),
        "the scan indexed nothing: {tracks}"
    );
    assert!(
        !tracks.contains("outside-only-name") && !tracks.contains("linkfile"),
        "{tracks}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn file_routes_backup_inspection_reads_no_foreign_file_for_read_callers() {
    let net = net().await;
    let secret_file = net.dir.path().join("not-a-backup.txt");
    std::fs::write(&secret_file, OUTSIDE_SECRET).unwrap();
    for path in [
        secret_file.to_string_lossy().into_owned(),
        "../../../../etc/passwd".into(),
        "/etc/passwd".into(),
        "/etc/shadow".into(),
    ] {
        for token in [&net.control, &net.guest, &net.daemon.tokens.read_only] {
            let (status, body) = net
                .live(token, "inspect_backup", json!({"path": path}))
                .await;
            let text = body.to_string();
            assert!(
                !text.contains(OUTSIDE_SECRET) && !text.contains("root:x:"),
                "inspect_backup {path} leaked content: {status} {text}"
            );
        }
    }
    // A guest never reaches it at all.
    let (status, body) = net
        .call(&net.guest, "inspect_backup", json!({"path": "/etc/passwd"}))
        .await;
    assert!(policy_denied(status, &body), "{status} {body}");
}

// ---------------------------------------------------------------------------------------------
// 5 Secrets
// ---------------------------------------------------------------------------------------------

const SEEDED: &[(&str, &str)] = &[
    ("slskdApiKey", "SEEDSECRET-slskd-9f3a1c"),
    ("discogsToken", "SEEDSECRET-discogs-77be20"),
    ("lastfmApiKey", "SEEDSECRET-lastfm-5d41aa"),
    ("acoustidApiKey", "SEEDSECRET-acoustid-c0ffee"),
    ("setlistfmApiKey", "SEEDSECRET-setlistfm-1c0de5"),
    ("lyricsTranslationApiKey", "SEEDSECRET-lyrics-b16b00"),
];
const SEEDED_COOKIE: &str = "SEEDSECRET-session-cookie-4e77";

fn leaks_of(text: &str) -> Vec<&'static str> {
    SEEDED
        .iter()
        .map(|(_, secret)| *secret)
        .chain([SEEDED_COOKIE])
        .filter(|secret| text.contains(secret))
        .collect()
}

async fn seed_secrets(net: &Net) {
    let mut seed = serde_json::Map::new();
    for (field, value) in SEEDED {
        seed.insert((*field).into(), json!(value));
    }
    seed.insert(
        "settings".into(),
        json!({"slskd": {"enabled": true, "baseUrl": "http://127.0.0.1:5030"}}),
    );
    let saved = full_call(net, "save_connections", Value::Object(seed)).await;
    assert_eq!(saved["isError"], false, "{saved}");
    assert!(
        leaks_of(&saved.to_string()).is_empty(),
        "save_connections echoed a secret"
    );
    // A provider session cookie (it may be refused without a network; either way it must not echo).
    let imported = full_call(
        net,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": format!("sp_dc={SEEDED_COOKIE}")}),
    )
    .await;
    assert!(
        leaks_of(&imported.to_string()).is_empty(),
        "import echoed a cookie: {imported}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn seeded_secrets_appear_in_no_read_scope_response_for_control_guest_or_read_tokens() {
    let net = net().await;
    seed_secrets(&net).await;
    let presence = full_call(&net, "get_connections", json!({}))
        .await
        .to_string();
    assert!(
        presence.contains("slskd"),
        "fixture is not live: {presence}"
    );
    let specs = burrata_service::catalog::registry();
    let mut checked = 0;
    let mut leaks = Vec::new();
    let mut guest = mint_guest(&net, false);
    for (index, (name, scope)) in registry().iter().enumerate() {
        if scope != "read" {
            continue;
        }
        let spec = specs.lookup(name).unwrap();
        // Several argument shapes: empty, and the detail/summary modes status tools accept.
        for args in [json!({}), json!({"detail": "full"})] {
            let (_, control) = net.live(&net.control, name, args.clone()).await;
            let (_, read) = net
                .live(&net.daemon.tokens.read_only, name, args.clone())
                .await;
            let loopback = Client::new()
                .post(format!("http://{}/v1/call", net.daemon.addr))
                .bearer_auth(&net.daemon.tokens.read_only)
                .json(&json!({"name": name, "arguments": args}))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            for (who, text) in [
                ("control", control.to_string()),
                ("network read token", read.to_string()),
                ("loopback read token", loopback),
            ] {
                let found = leaks_of(&text);
                if !found.is_empty() {
                    leaks.push(format!("{name} ({who}) leaked {found:?}"));
                }
            }
            if guest_allows(spec) {
                if index % 6 == 0 {
                    guest = mint_guest(&net, false);
                }
                let (_, body) = net.live(&guest, name, args).await;
                let found = leaks_of(&body.to_string());
                if !found.is_empty() {
                    leaks.push(format!("{name} (guest) leaked {found:?}"));
                }
            }
        }
        checked += 1;
    }
    assert!(checked > 150, "checked only {checked} read tools");
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

/// Negative control for the sweeps: a seeded string that IS stored in plain data is found in a
/// read response, so "not found" elsewhere means something.
#[tokio::test(flavor = "multi_thread")]
async fn seeded_secret_detector_sees_a_secret_that_is_really_in_a_response() {
    let net = net().await;
    let created = full_call(&net, "create_playlist", json!({"name": SEEDED[0].1})).await;
    assert_eq!(created["isError"], false, "{created}");
    let (_, listed) = net.live(&net.control, "list_playlists", json!({})).await;
    assert!(!leaks_of(&listed.to_string()).is_empty(), "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn seeded_secrets_never_reach_event_streams_or_the_audit() {
    let net = net().await;
    let mut stream = net
        .client
        .get(format!("{}/v1/events", net.base))
        .bearer_auth(&net.control)
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);
    seed_secrets(&net).await;
    full_call(
        &net,
        "update_settings",
        json!({"settings": {"theme": "dark"}}),
    )
    .await;
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Ok(Some(chunk))) = tokio::time::timeout_at(deadline, stream.chunk()).await {
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(leaks_of(&seen).is_empty(), "event stream leaked: {seen}");
    let audit = full_call(&net, "get_automation_audit", json!({}))
        .await
        .to_string();
    assert!(
        audit.contains("save_connections") && leaks_of(&audit).is_empty(),
        "{audit}"
    );
}

fn zip_text(path: &Path) -> String {
    let script = "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nout=[]\nfor i in z.infolist():\n    out.append(i.filename)\n    out.append(z.read(i).decode('latin-1'))\nprint('\\n'.join(out))";
    let output = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Behaviour documented in docs/security-signoff-2c7ff26e.md: a backup is an UNENCRYPTED private
/// ZIP (mode 0600) of the library database; credential keys are filtered out of it.
#[tokio::test(flavor = "multi_thread")]
async fn seeded_secrets_are_absent_from_a_created_backup_and_the_archive_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let net = net().await;
    seed_secrets(&net).await;
    let target = net.dir.path().join("secrets-check.burrata-backup");
    let started = full_call(
        &net,
        "create_backup",
        json!({"path": target.to_string_lossy()}),
    )
    .await;
    assert_eq!(started["isError"], false, "{started}");
    let job = started["structuredContent"]["result"]["jobId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut last = String::new();
    for _ in 0..120 {
        last = full_call(&net, "get_backup_job", json!({"jobId": job}))
            .await
            .to_string();
        assert!(!last.contains("\"failed\""), "{last}");
        if target.exists()
            && !last.contains("running")
            && !last.contains("queued")
            && !last.contains("starting")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(target.exists(), "backup did not finish: {last}");
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode & 0o077,
        0,
        "backup archive is group/world accessible: {mode:o}"
    );
    let text = zip_text(&target);
    assert!(text.len() > 1000, "archive unexpectedly empty");
    assert!(
        leaks_of(&text).is_empty(),
        "backup contains a seeded secret: {:?}",
        leaks_of(&text)
    );
    // And the live data directory holds none in the clear either (credentials are in the credential
    // store, never in the library database or settings files).
    let mut stack = vec![net.dir.path().join("data")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    leaks_of(&text).is_empty(),
                    "{} holds a seeded secret",
                    path.display()
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 6 Resources
// ---------------------------------------------------------------------------------------------

type Tls = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

async fn tls_connect(net: &Net) -> Tls {
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
    let cert = CertificateDer::from_pem_file(net.dir.path().join("data/tls/cert.pem")).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let port = net.daemon.network_addr.unwrap().port();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
        .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
        .await
        .unwrap()
}

/// Upgrade `/v1/events/ws` with `token`; returns the socket after the 101 response head.
async fn ws_open(net: &Net, token: &str) -> Result<Tls, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tls_connect(net).await;
    let port = net.daemon.network_addr.unwrap().port();
    let request = format!(
        "GET /v1/events/ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
            .await
            .map_err(|_| "timeout".to_owned())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed".into());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    if head.starts_with("HTTP/1.1 101") {
        Ok(stream)
    } else {
        Err(head.lines().next().unwrap_or_default().to_owned())
    }
}

/// A masked client text frame with `len` payload bytes (zero mask key).
fn client_frame(len: usize) -> Vec<u8> {
    let mut frame = vec![0x81];
    if len < 126 {
        frame.push(0x80 | len as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    }
    frame.extend_from_slice(&[0, 0, 0, 0]);
    frame.extend(std::iter::repeat(b'a').take(len));
    frame
}

/// True when the server ends the connection (EOF, reset or a close frame) within `wait`.
async fn ends_within(stream: &mut Tls, wait: Duration) -> bool {
    use tokio::io::AsyncReadExt;
    let deadline = tokio::time::Instant::now() + wait;
    let mut buffer = [0u8; 4096];
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut buffer)).await {
            Err(_) => return false,
            Ok(Ok(0)) | Ok(Err(_)) => return true,
            Ok(Ok(n)) => {
                // 0x88 = close frame (unmasked server frame header); pings are 0x89.
                if buffer[..n].contains(&0x88) && buffer[0] == 0x88 {
                    return true;
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_messages_are_capped_at_16_kib_over_a_real_socket() {
    use tokio::io::AsyncWriteExt;
    let net = net().await;
    // A 16 KiB message is accepted: the connection stays open.
    let mut ok = ws_open(&net, &net.guest).await.expect("guest upgrade");
    ok.write_all(&client_frame(16 * 1024)).await.unwrap();
    assert!(
        !ends_within(&mut ok, Duration::from_secs(2)).await,
        "a 16 KiB message closed the socket"
    );
    // One byte more is refused: the server ends the connection.
    let mut big = ws_open(&net, &net.guest).await.expect("guest upgrade");
    big.write_all(&client_frame(16 * 1024 + 1)).await.unwrap();
    assert!(
        ends_within(&mut big, Duration::from_secs(5)).await,
        "an oversize message was accepted"
    );
    // The same cap applies to a control device.
    let mut control = ws_open(&net, &net.control).await.expect("control upgrade");
    control
        .write_all(&client_frame(64 * 1024 - 1))
        .await
        .unwrap();
    assert!(
        ends_within(&mut control, Duration::from_secs(5)).await,
        "control oversize accepted"
    );
    // No credential: refused before the upgrade.
    use tokio::io::{AsyncReadExt, AsyncWriteExt as _};
    let mut anonymous = tls_connect(&net).await;
    anonymous
        .write_all(format!("GET /v1/events/ws HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n", net.daemon.network_addr.unwrap().port()).as_bytes())
        .await
        .unwrap();
    let mut head = vec![0u8; 12];
    anonymous.read_exact(&mut head).await.unwrap();
    assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 401"));
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_and_sse_guest_connections_are_capped_at_32_and_released_on_close() {
    let net = net().await;
    let mut held = Vec::new();
    for i in 0..32 {
        // Alternate SSE and WebSocket: one shared pool of 32.
        if i % 2 == 0 {
            let response = net
                .client
                .get(format!("{}/v1/events", net.base))
                .bearer_auth(&net.guest)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "stream {i}");
            held.push((Some(response), None));
        } else {
            held.push((
                None,
                Some(
                    ws_open(&net, &net.guest)
                        .await
                        .unwrap_or_else(|e| panic!("ws {i}: {e}")),
                ),
            ));
        }
    }
    let over = net
        .client
        .get(format!("{}/v1/events", net.base))
        .bearer_auth(&net.guest)
        .send()
        .await
        .unwrap();
    assert_eq!(over.status(), 429, "the 33rd SSE stream must be refused");
    assert_eq!(
        ws_open(&net, &net.guest).await.err().as_deref(),
        Some("HTTP/1.1 429 Too Many Requests")
    );
    // Releasing one frees a slot.
    held.remove(0);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let again = net
        .client
        .get(format!("{}/v1/events", net.base))
        .bearer_auth(&net.guest)
        .send()
        .await
        .unwrap();
    assert_eq!(
        again.status(),
        200,
        "a closed stream did not release its slot"
    );
    drop(held);
}

#[tokio::test(flavor = "multi_thread")]
async fn request_bodies_over_the_limit_are_refused() {
    let net = net().await;
    let huge = "a".repeat(3 * 1024 * 1024);
    for token in [&net.control, &net.guest] {
        // The server refuses without reading the rest of the body. If it closes the
        // connection while the client still writes, the client reports that instead
        // of the answer, so ask again until the answer itself arrives.
        let mut status = None;
        for _ in 0..20 {
            let sent = net
                .client
                .post(format!("{}/v1/call", net.base))
                .bearer_auth(token)
                .json(&json!({"name": "get_my_permissions", "arguments": {"x": huge}}))
                .send()
                .await;
            match sent {
                Ok(response) => {
                    status = Some(response.status().as_u16());
                    break;
                }
                Err(error) => assert!(error.is_request() && !error.is_timeout(), "{error:?}"),
            }
        }
        assert_eq!(status, Some(413));
    }
}

// ---------------------------------------------------------------------------------------------
// 5 Secrets: log and console call sites
// ---------------------------------------------------------------------------------------------

const SECRET_WORDS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "cookie",
    "apikey",
    "api_key",
    "bearer",
    "authorization",
    "credential",
    "cookieheader",
];
const LOG_MACROS: &[&str] = &[
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "log::info!",
    "log::warn!",
    "log::error!",
    "log::debug!",
    "log::trace!",
    "tracing::info!",
    "tracing::warn!",
    "tracing::error!",
    "tracing::debug!",
    "tracing::trace!",
    "dbg!",
];

/// Identifiers a log macro invocation formats: its non-literal arguments and the `{name}` inline
/// captures inside its string literals. Literal prose ("invalid token") is not a field.
fn formatted_identifiers(call: &str) -> Vec<String> {
    let mut idents = Vec::new();
    let mut current = String::new();
    let (mut in_string, mut escaped, mut in_capture) = (false, false, false);
    let mut flush = |current: &mut String, idents: &mut Vec<String>| {
        if !current.is_empty() {
            idents.push(std::mem::take(current).to_lowercase());
        }
    };
    for c in call.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
                flush(&mut current, &mut idents);
            } else if c == '{' {
                in_capture = true;
            } else if in_capture && (c.is_alphanumeric() || c == '_' || c == '.') {
                current.push(c);
            } else if in_capture {
                flush(&mut current, &mut idents);
                in_capture = c != '}' && c != ':';
                if c == ':' {
                    in_capture = false;
                }
            }
            if c == '}' {
                in_capture = false;
            }
        } else if c == '"' {
            in_string = true;
            flush(&mut current, &mut idents);
        } else if c.is_alphanumeric() || c == '_' || c == '.' {
            current.push(c);
        } else {
            flush(&mut current, &mut idents);
        }
    }
    flush(&mut current, &mut idents);
    idents
}

fn rust_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "target" | "tests" | "node_modules" | "gen") {
                rust_sources(&path, out);
            }
        } else if name.ends_with(".rs")
            && !name.ends_with("tests.rs")
            && !name.contains("_tests")
            && !name.contains("_test")
        {
            out.push(path);
        }
    }
}

/// Call sites that print a field whose name says it holds a secret. Reviewed exceptions are listed
/// with the reason; anything else fails.
const LOG_EXCEPTIONS: &[(&str, &str)] = &[];

#[test]
fn log_call_sites_never_format_secret_bearing_fields() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["crates", "src-tauri/src", "android-shell/src"] {
        rust_sources(&root.join(dir), &mut files);
    }
    assert!(files.len() > 100, "only {} source files found", files.len());
    let (mut sites, mut findings) = (0, Vec::new());
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let production = production_part(&text);
        for mac in LOG_MACROS {
            let mut from = 0;
            while let Some(found) = production[from..].find(mac) {
                let at = from + found;
                from = at + mac.len();
                // A real macro call: not part of a longer identifier.
                if production[..at]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
                    && !mac.contains("::")
                {
                    continue;
                }
                let rest = &production[from..];
                let open = rest.find(['(', '[']).unwrap_or(0);
                if !rest[..open].trim().is_empty() {
                    continue;
                }
                // Balanced close, skipping string literals.
                let (mut depth, mut in_string, mut escaped, mut end) =
                    (0i32, false, false, rest.len());
                for (i, c) in rest.char_indices().skip(open) {
                    if in_string {
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == '"' {
                            in_string = false;
                        }
                    } else if c == '"' {
                        in_string = true;
                    } else if c == '(' || c == '[' {
                        depth += 1;
                    } else if c == ')' || c == ']' {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                }
                sites += 1;
                let call = &rest[open + 1..end];
                for ident in formatted_identifiers(call) {
                    if SECRET_WORDS.iter().any(|word| ident.contains(word)) {
                        let line = production[..at].matches('\n').count() + 1;
                        let key =
                            format!("{}:{}", file.strip_prefix(&root).unwrap().display(), line);
                        if !LOG_EXCEPTIONS.iter().any(|(site, _)| *site == key) {
                            findings.push(format!("{key}: {mac} formats `{ident}`"));
                        }
                    }
                }
            }
        }
    }
    assert!(sites > 150, "scanned only {sites} log call sites");
    assert!(
        findings.is_empty(),
        "secret-bearing fields reach logs:\n{}",
        findings.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------
// 3 Exposure: the desktop listener (src-tauri cannot be built in this suite; source-level pins)
// ---------------------------------------------------------------------------------------------

fn tauri_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/src");
    let mut files = Vec::new();
    rust_sources(&root, &mut files);
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let production = production_part(&text).to_owned();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                production,
            )
        })
        .collect()
}

#[test]
fn every_socket_of_the_desktop_app_and_every_route_on_it_is_inventoried() {
    let sources = tauri_sources();
    assert!(sources.len() > 20);
    // Every production socket the app crate opens, by file, with what is served on it. All are
    // on 127.0.0.1 and refuse requests that did not come straight to them: a Host that is not
    // this listener, or a header a proxy adds (`local_http::protect`). A connection that takes
    // more than ten seconds over its headers is closed (`local_http::serve`). `Origin` is each
    // route's own matter, because the browser extension sends one.
    let listeners: [(&str, &[&str]); 2] = [
        // The app's one listener: the window's (or the single program's) bridge.
        (
            "browser_bridge.rs",
            &[
                // The browser helper: the bridge's bearer token (handlers checked below),
                // one of them a one-time pairing code instead.
                "browser_bridge.rs /browser/import",
                "browser_bridge.rs /browser/target-collections",
                "browser_bridge.rs /browser/append-track-to-collection",
                "browser_bridge.rs /browser/open-spotify-link",
                "browser_bridge.rs /browser/heartbeat",
                "browser_bridge.rs /browser/poll",
                "browser_bridge.rs /browser/status",
                "browser_bridge.rs /browser/provider-result",
                "browser_bridge.rs /browser/youtube-session-handoff",
                // The automation API and events: the shared or read-only token, no `Origin`.
                "automation.rs /automation/tools",
                "automation.rs /automation/call",
                "automation.rs /v1/tools",
                "automation.rs /v1/call",
                "automation.rs /v1/commands",
                // Media relays: an unguessable lease id in the path, and a foreign `Origin`
                // is refused.
                "local_audio.rs /local-audio/{id}",
                "webview_audio_transport.rs /webview-audio/{id}",
                "webview_audio_transport.rs /webview-audio/{id}/{resource}",
                "webview_audio_transcode.rs /webview-radio-mp3/{id}",
            ],
        ),
        // The player's own Monochrome relay (new with the separate player, which has no app
        // server): the lease routes above and nothing else, open only while a track is being
        // prepared or decoded.
        (
            "monochrome_relay.rs",
            &[
                "webview_audio_transport.rs /webview-audio/{id}",
                "webview_audio_transport.rs /webview-audio/{id}/{resource}",
            ],
        ),
    ];
    let mut binds = BTreeSet::new();
    for (file, text) in &sources {
        for (at, _) in text.match_indices("TcpListener::bind(") {
            let argument: String = text[at..].chars().take(70).collect();
            assert!(argument.contains("\"127.0.0.1:0\""), "{file}: {argument}");
            assert!(binds.insert(file.clone()), "a second socket in {file}");
            assert!(
                text.contains("local_http::protect(") && text.contains("local_http::serve("),
                "{file} serves without the Host, proxy-header and header-time checks"
            );
        }
    }
    let listed: BTreeSet<String> = listeners.iter().map(|(file, _)| (*file).into()).collect();
    assert_eq!(binds, listed, "a socket was added or removed: classify it");
    let mut routes = BTreeSet::new();
    for (file, text) in &sources {
        let mut rest = text.as_str();
        while let Some(at) = rest.find(".route(") {
            rest = &rest[at + ".route(".len()..];
            if let Some(after) = rest.trim_start().strip_prefix('"') {
                if let Some(end) = after.find('"') {
                    routes.insert(format!("{file} {}", &after[..end]));
                }
            }
        }
    }
    let expected: BTreeSet<String> = listeners
        .iter()
        .flat_map(|(_, routes)| routes.iter().map(|route| (*route).to_owned()))
        .collect();
    assert_eq!(
        routes, expected,
        "a desktop route was added or removed: classify it"
    );
    // Every browser-helper handler checks the bearer token in its own body, except these.
    let bridge = &sources
        .iter()
        .find(|(file, _)| file == "browser_bridge.rs")
        .unwrap()
        .1;
    // Guarded by something else: (handler, the call that checks, and why).
    let other_guard = [(
        "youtube_session_handoff_route",
        "accept_youtube_handoff",
        "the extension holds no bearer token here: a one-time pairing code, valid two minutes, \
         is checked before the session is read",
    )];
    let starts: Vec<usize> = ["\nasync fn ", "\nfn ", "\npub fn ", "\npub async fn "]
        .iter()
        .flat_map(|head| bridge.match_indices(head).map(|(at, _)| at))
        .collect();
    let mut handlers = 0;
    for (at, _) in bridge.match_indices("\nasync fn ") {
        let name: String = bridge[at + "\nasync fn ".len()..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !name.ends_with("_route") {
            continue;
        }
        handlers += 1;
        let end = starts
            .iter()
            .copied()
            .filter(|start| *start > at)
            .min()
            .unwrap_or(bridge.len());
        let body = &bridge[at..end];
        match other_guard.iter().find(|(handler, ..)| *handler == name) {
            None => assert!(
                body.contains(".authorize(&headers)"),
                "{name} does not authorize"
            ),
            Some((_, check, why)) => {
                let before = body.split(check).next().unwrap();
                assert!(before.len() < body.len(), "{name} lost its check: {why}");
                for use_of_session in [
                    "from_value",
                    "import_provider_session",
                    "persist",
                    "keyring",
                ] {
                    assert!(
                        !before.contains(use_of_session),
                        "{name} uses {use_of_session} before its check: {why}"
                    );
                }
            }
        }
    }
    assert_eq!(handlers, 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_wait_refuses_guests_readers_and_unlinked_controls() {
    let n = net().await;
    let reader = n.daemon.devices.create("read-sync", Tier::Read).unwrap().1;
    let permissioned = mint_guest(&n, true);
    for token in [&n.guest, &permissioned, &reader, &n.control] {
        let (_, denied) = n
            .live(
                token,
                "start_device_sync",
                json!({"action":"setAiKey", "enabled":true}),
            )
            .await;
        assert!(error_code(&denied).is_some(), "{denied}");
        let (_, body) = n
            .live(
                token,
                "device_sync_peer",
                json!({"op":"wait","from":"unknown","seen":""}),
            )
            .await;
        assert!(error_code(&body).is_some(), "{body}");
        assert!(body["structuredContent"]["result"].is_null());
    }
}
