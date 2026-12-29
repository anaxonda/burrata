//! The browser surface: served web UI, pairing codes, cookie sessions, CSRF,
//! guest scope and the artwork route.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use reqwest::{header, Client, Method, RequestBuilder, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

struct Web {
    _dir: tempfile::TempDir,
    ui: tempfile::TempDir,
    daemon: RunningDaemon,
    client: Client,
    base: String,
}

fn write_ui(dir: &Path) {
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>Burrata</title>",
    )
    .unwrap();
    std::fs::write(dir.join("assets/app-abc123.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join("assets/app.css"), "body{}").unwrap();
    std::fs::write(dir.join("assets/logo.svg"), "<svg/>").unwrap();
    std::fs::write(dir.join("manifest.webmanifest"), "{\"name\":\"Burrata\"}").unwrap();
    std::fs::write(dir.join("icon-192.png"), [0x89, b'P', b'N', b'G']).unwrap();
}

async fn web(with_ui: bool, remote_manage: bool) -> Web {
    let dir = tempfile::tempdir().unwrap();
    let ui = tempfile::tempdir().unwrap();
    write_ui(ui.path());
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = remote_manage;
    if with_ui {
        config.web_ui = Some(ui.path().to_path_buf());
    }
    let daemon = start(config).await.unwrap();
    Web {
        base: format!("http://{}", daemon.addr),
        client: Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap(),
        _dir: dir,
        ui,
        daemon,
    }
}

impl Web {
    fn req(&self, method: Method, path: &str) -> RequestBuilder {
        self.client.request(method, format!("{}{path}", self.base))
    }

    /// A browser-style POST: custom header, same-origin Origin.
    fn browser_post(&self, path: &str, cookie: Option<&str>) -> RequestBuilder {
        let mut request = self
            .req(Method::POST, path)
            .header("x-burrata-request", "1")
            .header(header::ORIGIN, self.base.clone());
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        request
    }

    async fn invitation(&self, body: Value) -> Value {
        let response = self
            .req(Method::POST, "/v1/web/invitations")
            .bearer_auth(&self.daemon.tokens.full)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        response.json().await.unwrap()
    }

    async fn redeem(&self, code: &str) -> (StatusCode, Option<String>, Value) {
        let response = self
            .browser_post("/v1/web/pair", None)
            .json(&json!({"code": code}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .map(|value| value.to_str().unwrap().to_owned());
        (status, cookie, response.json().await.unwrap_or(Value::Null))
    }

    async fn pair(&self, role: &str, extra: Value) -> String {
        let mut body = json!({"role": role});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let invitation = self.invitation(body).await;
        let (status, cookie, _) = self.redeem(invitation["code"].as_str().unwrap()).await;
        assert_eq!(status, 200);
        cookie_pair(&cookie.unwrap())
    }

    // Owner invitations always mint at the server's owner tier.
    fn reader_cookie(&self) -> String {
        let (info, token) = self
            .daemon
            .devices
            .create("reader", burrata_daemon::tokens::Tier::Read)
            .unwrap();
        self.daemon
            .devices
            .set_device_type(&info.id, burrata_daemon::device_access::DeviceType::Browser)
            .unwrap();
        format!("burrata_session={token}")
    }

    async fn call(&self, cookie: &str, name: &str, arguments: Value) -> (StatusCode, Value) {
        let response = self
            .browser_post("/v1/call", Some(cookie))
            .json(&json!({"name":name,"arguments":arguments}))
            .send()
            .await
            .unwrap();
        (
            response.status(),
            response.json().await.unwrap_or(Value::Null),
        )
    }
}

/// `burrata_session=...` from a Set-Cookie value.
fn cookie_pair(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().to_owned()
}

fn error_code(body: &Value) -> &str {
    body["structuredContent"]["error"]["code"]
        .as_str()
        .or_else(|| body["error"]["code"].as_str())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn serves_the_ui_with_mime_types_csp_and_spa_fallback() {
    let w = web(true, false).await;
    let index = w.req(Method::GET, "/").send().await.unwrap();
    assert_eq!(index.status(), 200);
    assert_eq!(
        index.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    let csp = index.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(index.headers()[header::CACHE_CONTROL], "no-cache");
    assert!(index
        .text()
        .await
        .unwrap()
        .contains("<title>Burrata</title>"));

    let js = w
        .req(Method::GET, "/assets/app-abc123.js")
        .send()
        .await
        .unwrap();
    assert_eq!(
        js.headers()[header::CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );
    assert!(js.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("immutable"));
    for (path, mime) in [
        ("/assets/app.css", "text/css; charset=utf-8"),
        ("/assets/logo.svg", "image/svg+xml"),
        // Installable web app: served without a session, so guest and party pages can install too.
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon-192.png", "image/png"),
    ] {
        let response = w.req(Method::GET, path).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], mime, "{path}");
    }
    let head = w.req(Method::HEAD, "/assets/app.css").send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert!(head.text().await.unwrap().is_empty());

    // Client-side routes get the app shell; missing files and API paths do not.
    let route = w
        .req(Method::GET, "/library/albums/42")
        .send()
        .await
        .unwrap();
    assert_eq!(route.status(), 200);
    assert!(route
        .text()
        .await
        .unwrap()
        .contains("<title>Burrata</title>"));
    assert_eq!(
        w.req(Method::GET, "/assets/missing.js")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        w.req(Method::GET, "/v1/nothing")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        w.req(Method::POST, "/library")
            .send()
            .await
            .unwrap()
            .status(),
        405
    );

    // No escape from the root, encoded or not.
    std::fs::write(
        w.ui.path().parent().unwrap().join("burrata-web-secret.txt"),
        "s",
    )
    .unwrap();
    for path in [
        "/%2e%2e/burrata-web-secret.txt",
        "/assets/%2e%2e/%2e%2e/burrata-web-secret.txt",
        "/..%2fburrata-web-secret.txt",
    ] {
        let response = w.req(Method::GET, path).send().await.unwrap();
        let text = response.text().await.unwrap();
        assert_ne!(text, "s", "{path} leaked a file outside the UI root");
    }
    let _ = std::fs::remove_file(w.ui.path().parent().unwrap().join("burrata-web-secret.txt"));

    // The automation API still needs credentials.
    assert_eq!(
        w.req(Method::GET, "/v1/tools")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_ui_directory_nothing_is_served() {
    let w = web(false, false).await;
    assert_eq!(w.req(Method::GET, "/").send().await.unwrap().status(), 404);
    let status: Value = w
        .req(Method::GET, "/v1/web/status")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["ui"], false);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_pairing_code_is_single_use_and_expires() {
    let w = web(true, false).await;
    // Only the full local token may create invitations.
    for token in [None, Some(w.daemon.tokens.read_only.clone())] {
        let mut request = w
            .req(Method::POST, "/v1/web/invitations")
            .json(&json!({"role":"owner"}));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        assert_eq!(request.send().await.unwrap().status(), 401);
    }
    let invitation = w.invitation(json!({"role":"owner"})).await;
    let code = invitation["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 8);
    assert_eq!(invitation["expiresInSeconds"], 300);
    assert_eq!(invitation["singleUse"], true);
    assert!(invitation["display"].as_str().unwrap().contains(' '));

    // CSRF: a request without the custom header is refused, and does not burn the code.
    let no_header = w
        .req(Method::POST, "/v1/web/pair")
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_header.status(), 403);
    // A cross-site Origin is refused too.
    let cross = w
        .req(Method::POST, "/v1/web/pair")
        .header("x-burrata-request", "1")
        .header(header::ORIGIN, "http://evil.test")
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), 403);

    // Typed lower-case with a dash, as a person would.
    let typed = format!("{}-{}", &code[..4], &code[4..]).to_lowercase();
    let (status, cookie, body) = w.redeem(&typed).await;
    assert_eq!(status, 200);
    assert_eq!(body["role"], "owner");
    assert_eq!(body["tier"], "control");
    let cookie = cookie.unwrap();
    for attribute in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(attribute), "{cookie}");
    }
    assert!(
        !cookie.contains("Secure"),
        "loopback HTTP cookie is not Secure: {cookie}"
    );
    // The token in the cookie is stored hashed like every device token.
    let secret = cookie_pair(&cookie).rsplit('_').next().unwrap().to_owned();
    let stored = std::fs::read_to_string(w._dir.path().join("device-tokens.json")).unwrap();
    assert!(!stored.contains(&secret));
    let digest: String = Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(stored.contains(&digest));

    // Single use.
    let (again, _, body) = w.redeem(&code).await;
    assert_eq!(again, 401);
    assert_eq!(body["error"]["code"], "INVALID_CODE");

    // TTL.
    let short = w.invitation(json!({"role":"owner","ttlSeconds":1})).await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(w.redeem(short["code"].as_str().unwrap()).await.0, 401);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_codes_lock_the_endpoint() {
    let w = web(true, false).await;
    let invitation = w.invitation(json!({"role":"owner"})).await;
    for _ in 0..8 {
        w.redeem("ZZZZZZZZ").await;
    }
    let (status, _, body) = w.redeem(invitation["code"].as_str().unwrap()).await;
    assert_eq!(status, 429);
    assert_eq!(body["error"]["code"], "PAIRING_LOCKED");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cookie_sessions_authenticate_need_csrf_and_log_out() {
    let w = web(true, false).await;
    let cookie = w.pair("owner", json!({})).await;

    let session: Value = w
        .req(Method::GET, "/v1/web/session")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, w.base.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["role"], "owner");
    assert_eq!(session["remoteManage"], false);
    assert_eq!(
        w.req(Method::GET, "/v1/web/session")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // Reads and control calls work like a control-tier device token.
    let (status, body) = w.call(&cookie, "library_stats", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(body["isError"], false);
    let (_, created) = w
        .call(&cookie, "create_playlist", json!({"name":"Mine"}))
        .await;
    assert_eq!(created["isError"], false, "{created}");
    // Manage-scoped tools stay off without remoteManage.
    let (_, manage) = w
        .call(&cookie, "set_download_layout", json!({"layout":"x"}))
        .await;
    assert_eq!(manage["isError"], true);

    // CSRF: the cookie alone (no custom header) cannot call.
    let bare = w
        .req(Method::POST, "/v1/call")
        .header(header::COOKIE, &cookie)
        .json(&json!({"name":"library_stats","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), 403);
    // A foreign Origin does not authenticate a cookie on loopback.
    let foreign = w
        .req(Method::POST, "/v1/call")
        .header(header::COOKIE, &cookie)
        .header("x-burrata-request", "1")
        .header(header::ORIGIN, "http://evil.test")
        .json(&json!({"name":"library_stats","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 401);
    // Events accept the cookie too (EventSource cannot send headers).
    let mut events = w
        .req(Method::GET, "/v1/events?names=x")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), 200);
    let _ = tokio::time::timeout(Duration::from_millis(50), events.chunk()).await;
    drop(events);

    // Logout: clears the cookie and revokes the token.
    let out = w
        .browser_post("/v1/web/logout", Some(&cookie))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), 200);
    assert!(out.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert_eq!(w.call(&cookie, "library_stats", json!({})).await.0, 401);
    assert!(w.daemon.devices.list().unwrap().is_empty());
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_is_manage_tier_only_with_remote_manage() {
    let w = web(true, true).await;
    let body: Value = {
        let invitation = w.invitation(json!({"role":"owner"})).await;
        w.redeem(invitation["code"].as_str().unwrap()).await.2
    };
    assert_eq!(body["tier"], "manage");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_read_but_cannot_change_the_server() {
    let w = web(true, false).await;
    let invitation = w.invitation(json!({"role":"guest","ttlSeconds":600})).await;
    assert_eq!(invitation["singleUse"], false);
    let code = invitation["code"].as_str().unwrap();
    // A guest code is reusable: two guests, two sessions.
    let (s1, c1, b1) = w.redeem(code).await;
    let (s2, c2, _) = w.redeem(code).await;
    assert_eq!((s1.as_u16(), s2.as_u16()), (200, 200));
    assert_eq!(b1["role"], "guest");
    assert_eq!(b1["tier"], "read");
    let cookie = cookie_pair(&c1.unwrap());
    let c2 = c2.unwrap();
    assert_ne!(cookie, cookie_pair(&c2));

    let session: Value = w
        .req(Method::GET, "/v1/web/session")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["role"], "guest");
    // Every guest of this host is told the same id: the browser keeps history and likes under it.
    let other: Value = w
        .req(Method::GET, "/v1/web/session")
        .header(header::COOKIE, cookie_pair(&c2))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!session["hostId"].as_str().unwrap().is_empty());
    assert_eq!(session["hostId"], other["hostId"]);

    // What the browser remembers is shown only if this guest may still hear it.
    let asked = |cookie: &str| {
        w.req(Method::POST, "/v1/web/records/visible")
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, w.base.clone())
            .header("X-Burrata-Request", "1")
            .json(&json!({"trackIds":["local:gone"]}))
            .send()
    };
    let answer: Value = asked(&cookie).await.unwrap().json().await.unwrap();
    assert_eq!(answer, json!({"visible":[],"tracks":[]}));
    let owner = w.pair("owner", json!({})).await;
    assert_eq!(asked(&owner).await.unwrap().status(), 403);

    // Nothing is shared yet: the host's own counts are not a guest's to read.
    let (_, refused) = w.call(&cookie, "library_stats", json!({})).await;
    assert_eq!(refused["isError"], true);
    for (tool, arguments) in [
        ("create_playlist", json!({"name":"x"})),
        ("play_tracks", json!({"trackIds":["a"]})),
        ("pause_playback", json!({})),
        ("set_volume", json!({"volume":0.5})),
        ("download_candidate", json!({})),
        ("set_note", json!({"kind":"track","trackId":"a","body":"b"})),
    ] {
        let (_, body) = w.call(&cookie, tool, arguments).await;
        assert_eq!(body["isError"], true, "{tool}");
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{tool}: {body}");
    }
    // Control tools are not even listed.
    let tools: Value = w
        .req(Method::GET, "/v1/tools")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, w.base.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"library_stats"));
    assert!(!names.contains(&"create_playlist") && !names.contains(&"download_candidate"));
    // A guest cannot mint invitations or tokens.
    assert_eq!(
        w.req(Method::POST, "/v1/web/invitations")
            .header(header::COOKIE, &cookie)
            .json(&json!({"role":"owner"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_sessions_expire() {
    let w = web(true, false).await;
    // An expired token never authenticates (the store enforces it).
    let (_, token) = w
        .daemon
        .devices
        .create_expiring(
            "guest-old",
            burrata_daemon::tokens::Tier::Read,
            Some(chrono::Utc::now() - chrono::Duration::seconds(1)),
        )
        .unwrap();
    let cookie = format!("burrata_session={token}");
    assert_eq!(w.call(&cookie, "library_stats", json!({})).await.0, 401);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_wide_guest_access_needs_no_code_while_open() {
    let w = web(true, false).await;
    let closed = w
        .browser_post("/v1/web/pair", None)
        .json(&json!({"guest": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(closed.status(), 401);
    let status: Value = w
        .req(Method::GET, "/v1/web/status")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["guestOpen"], false);

    let invitation = w
        .invitation(json!({"role":"guest","networkWide":true,"ttlSeconds":600}))
        .await;
    assert_eq!(invitation["networkWide"], true);
    let status: Value = w
        .req(Method::GET, "/v1/web/status")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["guestOpen"], true);
    let open = w
        .browser_post("/v1/web/pair", None)
        .json(&json!({"guest": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), 200);
    assert_eq!(open.json::<Value>().await.unwrap()["role"], "guest");
    // networkWide is guest-only.
    let bad = w
        .req(Method::POST, "/v1/web/invitations")
        .bearer_auth(&w.daemon.tokens.full)
        .json(&json!({"role":"owner","networkWide":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_cli_json_returns_the_invitation_without_terminal_formatting() {
    let w = web(false, false).await;
    let dir = w._dir.path().to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        burrata_daemon::admin::run_web_command(&dir, "pair", &["--json".into()])
    })
    .await
    .unwrap()
    .unwrap();
    let invitation: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(invitation["role"], "owner");
    assert!(invitation["code"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(invitation["singleUse"], true);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_cli_opens_keeps_and_explicitly_closes_the_network_wide_window() {
    let w = web(false, false).await;
    let dir = w._dir.path().to_path_buf();
    let run = |args: &'static [&'static str]| {
        let dir = dir.clone();
        async move {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            tokio::task::spawn_blocking(move || {
                burrata_daemon::admin::run_web_command(&dir, "guest", &args)
            })
            .await
            .unwrap()
        }
    };
    let opened = run(&["create", "--network-wide"]).await.unwrap();
    assert!(
        opened.contains("Network-wide guest access is OPEN"),
        "{opened}"
    );
    // A plain create leaves the window as it is and says so.
    let plain = run(&["create"]).await.unwrap();
    assert!(
        plain.contains("Network-wide guest access is OPEN"),
        "{plain}"
    );
    let closed = run(&["create", "--close-network-wide"]).await.unwrap();
    assert!(
        closed.contains("Network-wide guest access is closed"),
        "{closed}"
    );
    let after = run(&["create"]).await.unwrap();
    assert!(
        after.contains("Network-wide guest access is closed"),
        "{after}"
    );
    let status: Value = w
        .req(Method::GET, "/v1/web/status")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["guestOpen"], false);
    assert!(run(&["create", "--network-wide", "--close-network-wide"])
        .await
        .is_err());
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn artwork_route_serves_only_cached_files_to_readers() {
    let w = web(true, false).await;
    let cookie = w.pair("owner", json!({"tier": "read"})).await;
    let key = "https://img.example/cover.jpg";
    let bytes = b"\x89PNG\r\n\x1a\nfake".to_vec();
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let lookup: String = Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let directory = w._dir.path().join("artwork");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(format!("{hash}.png")), &bytes).unwrap();
    std::fs::write(
        directory.join(format!("{lookup}.lookup")),
        format!("{hash}.png"),
    )
    .unwrap();
    // A secret outside the cache that a path-shaped lookup must never reach.
    std::fs::write(w._dir.path().join("burrata.secret"), "secret").unwrap();
    std::fs::write(
        directory.join(format!(
            "{}.lookup",
            Sha256::digest(b"evil")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )),
        "../burrata.secret",
    )
    .unwrap();

    let url = |key: &str| format!("/v1/assets/artwork?key={}", urlencoding(key));
    assert_eq!(
        w.req(Method::GET, &url(key)).send().await.unwrap().status(),
        401
    );
    let ok = w
        .req(Method::GET, &url(key))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.headers()[header::CONTENT_TYPE], "image/png");
    assert!(ok.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("immutable"));
    let etag = ok.headers()[header::ETAG].clone();
    assert_eq!(ok.bytes().await.unwrap().to_vec(), bytes);
    let again = w
        .req(Method::GET, &url(key))
        .header(header::COOKIE, &cookie)
        .header(header::IF_NONE_MATCH, etag)
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 304);
    // Uncached keys and path-shaped keys are 404; a poisoned lookup cannot escape.
    for key in [
        "ftp://img.example/other.jpg",
        "/etc/passwd",
        "../../burrata.secret",
        "evil",
    ] {
        let response = w
            .req(Method::GET, &url(key))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404, "{key}");
    }
    // A read-tier device cannot make the daemon fetch a URL; the same key is
    // simply "not cached". A guest may not ask by key at all, cached or not.
    let guest = w.pair("guest", json!({})).await;
    let uncached = "http://127.0.0.1:9/never.png";
    let response = w
        .req(Method::GET, &url(uncached))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    for key in [uncached, key] {
        let response = w
            .req(Method::GET, &url(key))
            .header(header::COOKIE, &guest)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "{key}");
    }
    // Loopback discovery tokens work as readers too.
    let by_token = w
        .req(Method::GET, &url(key))
        .bearer_auth(&w.daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    assert_eq!(by_token.status(), 200);
    w.daemon.shutdown().await;
}

#[tokio::test]
async fn signed_artwork_urls_work_without_headers_and_cannot_be_tampered_with() {
    let w = web(true, false).await;
    let cookie = w.pair("owner", json!({"tier": "read"})).await;
    let key = "https://img.example/cover.jpg";
    let bytes = b"\x89PNG\r\n\x1a\nfake".to_vec();
    let hex = |data: &[u8]| -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let directory = w._dir.path().join("artwork");
    std::fs::create_dir_all(&directory).unwrap();
    let hash = hex(&bytes);
    std::fs::write(directory.join(format!("{hash}.png")), &bytes).unwrap();
    std::fs::write(
        directory.join(format!("{}.lookup", hex(key.as_bytes()))),
        format!("{hash}.png"),
    )
    .unwrap();
    std::fs::write(w._dir.path().join("burrata.secret"), "secret").unwrap();

    // Minting needs a credential and, for a cookie, the CSRF header.
    let sign = |keys: Value| json!({ "keys": keys });
    let anonymous = w
        .req(Method::POST, "/v1/assets/artwork/sign")
        .json(&sign(json!([key])))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let no_csrf = w
        .req(Method::POST, "/v1/assets/artwork/sign")
        .header(header::COOKIE, &cookie)
        .json(&sign(json!([key])))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);
    for bad in [json!([]), json!([""])] {
        let response = w
            .browser_post("/v1/assets/artwork/sign", Some(&cookie))
            .json(&sign(bad))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
    let minted: Value = w
        .browser_post("/v1/assets/artwork/sign", Some(&cookie))
        .json(&sign(json!([key, "../burrata.secret", "/etc/passwd"])))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(minted["expiresInSeconds"], 3600);
    let signed = minted["urls"][key].as_str().unwrap().to_owned();
    assert!(signed.contains("exp=") && signed.contains("sig="));
    assert!(!signed.contains(w._dir.path().to_str().unwrap()));

    // No cookie, no header: the signature is the credential.
    let ok = w.req(Method::GET, &signed).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(ok.bytes().await.unwrap().to_vec(), bytes);

    // Tampering: another key, a flipped signature, a longer lifetime, half a link.
    let other = signed.replace("cover.jpg", "other.jpg");
    assert_eq!(
        w.req(Method::GET, &other).send().await.unwrap().status(),
        403
    );
    let flipped = if signed.ends_with('0') {
        format!("{}1", &signed[..signed.len() - 1])
    } else {
        format!("{}0", &signed[..signed.len() - 1])
    };
    assert_eq!(
        w.req(Method::GET, &flipped).send().await.unwrap().status(),
        403
    );
    let exp = signed
        .split("exp=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let longer = signed.replace(
        &format!("exp={exp}"),
        &format!("exp={}", exp.parse::<u64>().unwrap() + 86400),
    );
    assert_eq!(
        w.req(Method::GET, &longer).send().await.unwrap().status(),
        403
    );
    let unsigned_exp = format!("/v1/assets/artwork?key={}&exp={exp}", urlencoding(key));
    assert_eq!(
        w.req(Method::GET, &unsigned_exp)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // An already-expired link (signed for the past) is refused as expired.
    let secret = std::fs::read(w._dir.path().join("secrets/url-hmac")).unwrap();
    let past = 1_000u64;
    let expired = format!(
        "/v1/assets/artwork?key={}&exp={past}&sig={}",
        urlencoding(key),
        burrata_daemon::artwork::signature(&secret, key, past)
    );
    let response = w.req(Method::GET, &expired).send().await.unwrap();
    assert_eq!(response.status(), 403);
    assert_eq!(
        error_code(&response.json::<Value>().await.unwrap()),
        "LINK_EXPIRED"
    );
    // Path-shaped keys sign fine but resolve to nothing: no file leaks.
    for key in ["../burrata.secret", "/etc/passwd"] {
        let url = minted["urls"][key].as_str().unwrap();
        let response = w.req(Method::GET, url).send().await.unwrap();
        assert_eq!(response.status(), 404, "{key}");
        assert!(!response.text().await.unwrap().contains("secret"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(w._dir.path().join("secrets/url-hmac"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    w.daemon.shutdown().await;
}

fn urlencoding(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_https_listener_serves_the_ui_and_sets_secure_cookies() {
    let dir = tempfile::tempdir().unwrap();
    let ui = tempfile::tempdir().unwrap();
    write_ui(ui.path());
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    config.tls_sans.push("share.example".into());
    config.chain.disable_tailscale = true;
    config.web_ui = Some(ui.path().to_path_buf());
    let daemon = start(config).await.unwrap();
    let cert = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let client = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port());
    assert_eq!(
        client
            .get(format!("{base}/"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/some/route"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Invitations are loopback-only: the network listener does not mount them.
    let loopback = format!("http://{}", daemon.addr);
    for _ in 0..100 {
        let setup: Value = client
            .get(format!("{loopback}/v1/web/setup"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if setup["state"] != "pending" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let invitation: Value = client
        .post(format!("{loopback}/v1/web/invitations"))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"role":"owner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(invitation["urls"]
        .as_array()
        .unwrap()
        .iter()
        .any(|u| u.as_str().unwrap().starts_with("https://")));
    assert!(invitation["links"][0].as_str().unwrap().contains("/#pair="));
    let network_invitation = client
        .post(format!("{base}/v1/web/invitations"))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"role":"owner"}))
        .send()
        .await
        .unwrap();
    assert_ne!(network_invitation.status(), 200);

    let pair = client
        .post(format!("{base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header(header::ORIGIN, base.clone())
        .json(&json!({"code": invitation["code"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(pair.status(), 200);
    let set_cookie = pair.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        set_cookie.contains("Secure")
            && set_cookie.contains("HttpOnly")
            && set_cookie.contains("SameSite=Strict")
    );
    let cookie = cookie_pair(&set_cookie);
    let call = client
        .post(format!("{base}/v1/call"))
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, base.clone())
        .header("x-burrata-request", "1")
        .json(&json!({"name":"library_stats","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(call.status(), 200);
    assert_eq!(call.json::<Value>().await.unwrap()["isError"], false);
    let no_header = client
        .post(format!("{base}/v1/call"))
        .header(header::COOKIE, &cookie)
        .json(&json!({"name":"library_stats","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_header.status(), 403);
    daemon.shutdown().await;
}

fn seed_flac(w: &Web, id: &str, bytes: &[u8]) {
    seed_flac_duration(w, id, bytes, 4.);
}

fn seed_flac_duration(w: &Web, id: &str, bytes: &[u8], duration: f64) {
    use burrata_core::models::{LocalAsset, Track};
    let path = w._dir.path().join(format!("{id}.flac"));
    std::fs::write(&path, bytes).unwrap();
    // Imports store the canonical path, and analysis accepts no other.
    let path = std::fs::canonicalize(path).unwrap();
    let path = path.to_string_lossy().into_owned();
    let item = Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        source_url: format!("local:{id}"),
        title: "Song".into(),
        artist: "Artist".into(),
        duration_seconds: Some(duration),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    let store = &w.daemon.service.ctx.store;
    store.save_track(&item).unwrap();
    store
        .save_asset(&LocalAsset {
            id: format!("asset-{id}"),
            recording_id: format!("local:{id}"),
            path,
            hash: format!("{:x}", Sha256::digest(bytes)),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(duration),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track: item,
        })
        .unwrap();
}

fn fake_flac(len: usize) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    bytes.extend((0..len).map(|i| (i % 251) as u8));
    bytes
}

#[tokio::test(flavor = "multi_thread")]
async fn cookie_sessions_stream_and_signed_stream_urls_need_no_headers() {
    let w = web(true, false).await;
    let bytes = fake_flac(2000);
    seed_flac(&w, "c1", &bytes);
    seed_flac(&w, "c2", &fake_flac(500));
    let device = w.pair("owner", json!({"tier": "read"})).await;

    // A cookie session streams with a plain GET (no custom header: an <audio>
    // element cannot send one), but never from another origin.
    let ok = w
        .req(Method::GET, "/v1/stream/local:c1")
        .header(header::COOKIE, &device)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.bytes().await.unwrap().to_vec(), bytes);
    let foreign = w
        .req(Method::GET, "/v1/stream/local:c1")
        .header(header::COOKIE, &device)
        .header(header::ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 401);
    let anonymous = w
        .req(Method::GET, "/v1/stream/local:c1")
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);

    // Minting: credential and CSRF header required, bad ids refused.
    let sign = json!({"trackId": "local:c1"});
    let no_credential = w
        .req(Method::POST, "/v1/stream/sign")
        .json(&sign)
        .send()
        .await
        .unwrap();
    assert_eq!(no_credential.status(), 401);
    let no_csrf = w
        .req(Method::POST, "/v1/stream/sign")
        .header(header::COOKIE, &device)
        .json(&sign)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);
    let bad = w
        .browser_post("/v1/stream/sign", Some(&device))
        .json(&json!({"trackId": ""}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let minted: Value = w
        .browser_post("/v1/stream/sign", Some(&device))
        .json(&sign)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(minted.get("info").is_none(), "no probe unless asked");
    let probed: Value = w
        .browser_post("/v1/stream/sign", Some(&device))
        .json(&json!({"trackId": "local:c1", "probe": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probed["info"]["transcoded"], false, "{probed}");
    assert_eq!(probed["info"]["mimeType"], "audio/flac");
    assert_eq!(minted["expiresInSeconds"], 3600);
    let url = minted["url"].as_str().unwrap().to_owned();
    let download = minted["downloadUrl"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with("/v1/stream/local%3Ac1?dev=")
            || url.starts_with("/v1/stream/local:c1?dev="),
        "{url}"
    );
    assert!(!url.contains(w._dir.path().to_str().unwrap()));

    // The signature is the credential: no cookie, no header, with Range.
    let signed = w.req(Method::GET, &url).send().await.unwrap();
    assert_eq!(signed.status(), 200);
    assert_eq!(signed.bytes().await.unwrap().to_vec(), bytes);
    let ranged = w
        .req(Method::GET, &url)
        .header(header::RANGE, "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), 206);
    assert_eq!(ranged.bytes().await.unwrap().to_vec(), bytes[10..20]);
    let attachment = w.req(Method::GET, &download).send().await.unwrap();
    assert_eq!(attachment.status(), 200);
    assert!(attachment.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("attachment"));

    // Not re-targetable: another track, the other variant, a flipped
    // signature, a changed expiry or device, half a link.
    let other_track = url.replace("c1", "c2");
    let as_download = url
        .replace("/v1/stream/local:c1", "/v1/stream/local:c1/download")
        .replace("/v1/stream/local%3Ac1", "/v1/stream/local%3Ac1/download");
    let flipped = {
        let sig = url.rsplit("sig=").next().unwrap();
        let mut chars: Vec<char> = sig.chars().collect();
        chars[0] = if chars[0] == '0' { '1' } else { '0' };
        url.replace(sig, &chars.into_iter().collect::<String>())
    };
    let longer = {
        let exp = url.split("exp=").nth(1).unwrap().split('&').next().unwrap();
        url.replace(
            &format!("exp={exp}"),
            &format!("exp={}", exp.parse::<u64>().unwrap() + 7200),
        )
    };
    let other_device = url.replace("dev=", "dev=x");
    let no_sig = url.split("&sig=").next().unwrap().to_owned();
    for bad in [other_track, as_download, flipped, longer, other_device] {
        let response = w.req(Method::GET, &bad).send().await.unwrap();
        assert_eq!(response.status(), 403, "{bad}");
    }
    // Without `sig` it is an ordinary credential-less request.
    assert_eq!(
        w.req(Method::GET, &no_sig).send().await.unwrap().status(),
        401
    );

    // Revoking the device ends its links at once.
    let device = url
        .split("dev=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();
    w.daemon.devices.revoke(&device).unwrap();
    assert_eq!(w.req(Method::GET, &url).send().await.unwrap().status(), 403);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_never_use_the_server_speakers_and_owners_see_their_status() {
    let w = web(true, false).await;
    let owner = w.pair("owner", json!({})).await;
    let guest = w.pair("guest", json!({})).await;
    for tool in ["speakers_status", "speakers_take", "speakers_release"] {
        let (_, refused) = w.call(&guest, tool, json!({"deviceId":"g"})).await;
        assert_eq!(refused["isError"], json!(true), "{tool}: {refused}");
        assert_eq!(
            refused["structuredContent"]["error"]["code"], "TOKEN_SCOPE_DENIED",
            "{tool}: {refused}"
        );
    }
    let (status, answer) = w.call(&owner, "speakers_status", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let result = &answer["structuredContent"]["result"];
    assert!(result["available"].is_boolean(), "{answer}");
    assert!(result["owner"].is_null(), "{answer}");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_sessions_save_and_hand_over_between_devices() {
    let w = web(true, false).await;
    let owner = w.pair("owner", json!({})).await;
    let guest = w.pair("guest", json!({})).await;
    let session = json!({"queue":[{"id":"local:c1","title":"A","artist":"B"}],"index":0,"position":12.5,"repeat":"off","shuffle":false,"volume":1});
    let (status, saved) = w
        .call(
            &owner,
            "session_save",
            json!({"deviceId":"dev-a","deviceName":"Chrome on Linux","session":session}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (_, other) = w
        .call(&owner, "session_get", json!({"excludeDeviceId":"dev-b"}))
        .await;
    assert_eq!(
        other["structuredContent"]["result"]["deviceName"],
        "Chrome on Linux"
    );
    assert_eq!(
        other["structuredContent"]["result"]["session"]["position"],
        12.5
    );
    // The device itself is excluded from "continue on another device".
    let (_, own_excluded) = w
        .call(&owner, "session_get", json!({"excludeDeviceId":"dev-a"}))
        .await;
    assert!(
        own_excluded["structuredContent"]["result"].is_null(),
        "{own_excluded}"
    );
    let (_, by_id) = w
        .call(&owner, "session_get", json!({"deviceId":"dev-a"}))
        .await;
    assert_eq!(by_id["structuredContent"]["result"]["session"]["index"], 0);
    // Oversized or malformed sessions are refused.
    let (_, bad) = w
        .call(
            &owner,
            "session_save",
            json!({"deviceId":"dev-a","session":{"queue":"no"}}),
        )
        .await;
    assert_eq!(bad["isError"], json!(true), "{bad}");
    // Guests are read tier: they cannot write the server (their queue stays in the browser).
    let (_, refused) = w
        .call(
            &guest,
            "session_save",
            json!({"deviceId":"g","session":session}),
        )
        .await;
    assert_eq!(refused["isError"], json!(true), "{refused}");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn position_saves_name_the_stored_queue_and_old_sessions_are_still_read() {
    let w = web(true, false).await;
    let owner = w.pair("owner", json!({})).await;
    let store = burrata_store::storage::Store::open(
        &w._dir.path().join("burrata.sqlite"),
        burrata_daemon::hooks::store_hooks(),
    )
    .unwrap();
    let queue: Vec<Value> = (0..400)
        .map(|n| json!({"id":format!("local:{n}"),"title":"x".repeat(200),"artist":"B"}))
        .collect();
    let old = json!([{"deviceId":"dev-old","deviceName":"Old","updatedAt":"2026-01-01T00:00:00.000Z",
        "session":{"queue":[{"id":"local:o","title":"O","artist":"B"}],"index":0,"position":3.0}}]);
    store
        .set_json_preference("clientSessions.v1", &old)
        .unwrap();
    let get = |id: &str| json!({ "deviceId": id });
    let (_, found) = w.call(&owner, "session_get", get("dev-old")).await;
    assert_eq!(
        found["structuredContent"]["result"]["session"]["queue"][0]["id"],
        "local:o"
    );

    let update = |name: &str, position: f64| json!({"deviceId":"dev-a","session":{"queueRef":name,"index":1,"position":position,"volume":1}});
    let (_, unknown) = w.call(&owner, "session_save", update("q1", 1.0)).await;
    assert_eq!(unknown["structuredContent"]["result"]["needQueue"], true);
    let (_, saved) = w
        .call(
            &owner,
            "session_save",
            json!({"deviceId":"dev-a","session":{"queue":queue,"queueRef":"q1","index":0,"position":0.0,"volume":1,"gone":true}}),
        )
        .await;
    assert_eq!(
        saved["structuredContent"]["result"]["positionUpdates"], true,
        "{saved}"
    );
    let (_, moved) = w.call(&owner, "session_save", update("q1", 42.0)).await;
    assert!(
        moved["structuredContent"]["result"]["needQueue"].is_null(),
        "{moved}"
    );
    // Another device resumes it whole.
    let (_, other) = w
        .call(&owner, "session_get", json!({"excludeDeviceId":"dev-b"}))
        .await;
    let session = &other["structuredContent"]["result"]["session"];
    assert_eq!(session["position"], 42.0);
    assert_eq!(session["volume"], 1);
    assert_eq!(session["queue"].as_array().unwrap().len(), 400);
    assert!(session["gone"].is_null(), "a left-out field stays");
    // What a position save rewrites holds no queue, and the old record is untouched.
    let index = store
        .get_json_preference("clientSessions.v2")
        .unwrap()
        .unwrap();
    assert!(index.to_string().len() < 1_000, "{index}");
    assert_eq!(
        store.get_json_preference("clientSessions.v1").unwrap(),
        Some(old)
    );
    let (_, found) = w.call(&owner, "session_get", get("dev-old")).await;
    assert_eq!(
        found["structuredContent"]["result"]["session"]["queue"][0]["id"],
        "local:o"
    );
    let (_, stale) = w.call(&owner, "session_save", update("q0", 1.0)).await;
    assert_eq!(stale["structuredContent"]["result"]["needQueue"], true);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_save_older_than_the_stored_one_is_ignored() {
    let w = web(true, false).await;
    let owner = w.pair("owner", json!({})).await;
    let save = |revision: u64, id: &str, position: f64| {
        json!({"deviceId":"dev-a","session":{"queue":[{"id":id,"title":"T","artist":"B"}],"queueRef":id,
            "index":0,"position":position,"revision":revision}})
    };
    let update = |revision: u64, name: &str, position: f64| json!({"deviceId":"dev-a","session":{"queueRef":name,"index":0,"position":position,"revision":revision}});
    let (_, _) = w
        .call(&owner, "session_save", save(20, "local:new", 1.0))
        .await;
    // A delayed full save and delayed position saves, for its queue or another.
    for late in [
        save(10, "local:old", 2.0),
        update(11, "local:new", 3.0),
        update(12, "local:old", 4.0),
    ] {
        let (_, answer) = w.call(&owner, "session_save", late).await;
        let result = &answer["structuredContent"]["result"];
        assert_eq!(result["stale"], true, "{answer}");
        assert_eq!(result["revision"], 20, "{answer}");
        assert!(result["positionUpdates"].is_null(), "{answer}");
        assert!(result["needQueue"].is_null(), "{answer}");
    }
    let stored = |answer: &Value| answer["structuredContent"]["result"]["session"].clone();
    let get = || w.call(&owner, "session_get", json!({"deviceId":"dev-a"}));
    let session = stored(&get().await.1);
    assert_eq!(session["queue"][0]["id"], "local:new");
    assert_eq!(session["position"], 1.0);
    // A save without a number works as before and keeps the order known.
    let plain = json!({"deviceId":"dev-a","session":{"queue":[{"id":"local:plain","title":"T","artist":"B"}],"index":0,"position":5.0}});
    let (_, _) = w.call(&owner, "session_save", plain).await;
    let (_, late) = w
        .call(&owner, "session_save", save(19, "local:old", 2.0))
        .await;
    assert_eq!(late["structuredContent"]["result"]["stale"], true, "{late}");
    assert_eq!(stored(&get().await.1)["queue"][0]["id"], "local:plain");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_are_last_writer_wins_per_device_and_bounded() {
    let w = web(true, false).await;
    let owner = w.pair("owner", json!({})).await;
    let save = |position: f64| json!({"queue":[{"id":"local:c1","title":"A","artist":"B"}],"index":0,"position":position,"repeat":"off","shuffle":false,"volume":1});
    // The same device saving twice keeps one entry holding the later write.
    for position in [1.0, 2.0] {
        let (status, _) = w
            .call(
                &owner,
                "session_save",
                json!({"deviceId":"dev-a","session":save(position)}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }
    // Two devices: the most recent write is "the latest" for a third device.
    let (_, _) = w
        .call(
            &owner,
            "session_save",
            json!({"deviceId":"dev-b","deviceName":"B","session":save(9.0)}),
        )
        .await;
    let (_, latest) = w
        .call(&owner, "session_get", json!({"excludeDeviceId":"dev-c"}))
        .await;
    assert_eq!(latest["structuredContent"]["result"]["deviceId"], "dev-b");
    let (_, a) = w
        .call(&owner, "session_get", json!({"deviceId":"dev-a"}))
        .await;
    assert_eq!(a["structuredContent"]["result"]["session"]["position"], 2.0);
    // Concurrent writers for one device never corrupt the store: one wins.
    let writes: Vec<_> = (0..6)
        .map(|n| {
            w.call(
                &owner,
                "session_save",
                json!({"deviceId":"dev-race","session":save(f64::from(n))}),
            )
        })
        .collect();
    for (status, _) in futures_util::future::join_all(writes).await {
        assert_eq!(status, StatusCode::OK);
    }
    let (_, race) = w
        .call(&owner, "session_get", json!({"deviceId":"dev-race"}))
        .await;
    let position = race["structuredContent"]["result"]["session"]["position"]
        .as_f64()
        .unwrap();
    assert!((0.0..6.0).contains(&position), "{race}");
    // Only the newest 20 devices are kept.
    for n in 0..22 {
        w.call(
            &owner,
            "session_save",
            json!({"deviceId":format!("many-{n}"),"session":save(0.0)}),
        )
        .await;
    }
    let (_, evicted) = w
        .call(&owner, "session_get", json!({"deviceId":"dev-a"}))
        .await;
    assert!(
        evicted["structuredContent"]["result"].is_null(),
        "{evicted}"
    );
    let (_, kept) = w
        .call(&owner, "session_get", json!({"deviceId":"many-21"}))
        .await;
    assert!(!kept["structuredContent"]["result"].is_null(), "{kept}");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_owner_sessions_expire_with_their_cookie_but_native_devices_do_not() {
    let w = web(true, false).await;
    let _cookie = w.pair("owner", json!({})).await;
    let invitation = w.invitation(json!({"role":"owner"})).await;
    let native: Value = w
        .req(Method::POST, "/v1/pair/device")
        .json(&json!({"code": invitation["code"], "name": "Burrata app"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed = w.daemon.devices.list().unwrap();
    let browser = listed.iter().find(|d| d.name == "Browser").unwrap();
    let deadline = browser
        .expires_at
        .expect("the browser record carries its deadline");
    let days = (deadline - chrono::Utc::now()).num_days();
    assert!((29..=30).contains(&days), "{days}");
    let app = listed.iter().find(|d| d.id == native["deviceId"]).unwrap();
    assert!(app.expires_at.is_none(), "native pairing stays durable");
    w.daemon.shutdown().await;
}

/// The browser companion on the same phone pairs with a code and then calls tools with the
/// device token as a bearer, from an extension origin that is not a loopback page.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_token_calls_tools_on_the_loopback_listener_from_an_extension_origin() {
    let w = web(true, true).await;
    let invitation = w.invitation(json!({"role":"owner"})).await;
    let native: Value = w
        .req(Method::POST, "/v1/pair/device")
        .json(&json!({"code": invitation["code"], "name": "Browser companion"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = native["token"].as_str().unwrap().to_owned();
    assert_eq!(native["tier"], "manage");
    let call = |bearer: &str, tool: &str| {
        w.req(Method::POST, "/v1/call")
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .header(
                header::ORIGIN,
                "moz-extension://5f2c0c1e-0000-4000-8000-000000000000",
            )
            .json(&json!({"name": tool, "arguments": {}}))
            .send()
    };
    let ok: Value = call(&token, "get_capabilities")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok["isError"], false, "{ok}");
    // The collection-import tools the companion uses exist for this tier (the host decides availability).
    let listed: Value = w
        .req(Method::GET, "/v1/commands")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for tool in [
        "preview_browser_snapshot",
        "apply_collection_import",
        "list_playlists",
    ] {
        assert!(names.contains(&tool), "{tool} missing from {names:?}");
    }
    let wrong = call("not-a-token", "get_capabilities").await.unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    w.daemon.shutdown().await;
}

/// The daemon (headless and Android) answers the browser-snapshot import tools exactly as the
/// desktop host does: the desktop wraps the same `ServiceHost`, so each supported site's snapshot
/// (produced by the extension's real parsers, see extension/tests/host-snapshots.test.mjs) must
/// give the same preview and the same applied result through the daemon and through the host.
#[tokio::test(flavor = "multi_thread")]
async fn daemon_snapshot_import_matches_the_shared_host_for_every_supported_site() {
    use burrata_service::{collection_imports::ServiceHost, CollectionImportHost};
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser_snapshots");
    let mut files: Vec<_> = std::fs::read_dir(&fixtures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    assert_eq!(
        files.len(),
        18,
        "one fixture per supported site and page type: {files:?}"
    );
    let direct_dir = tempfile::tempdir().unwrap();
    let store =
        burrata_engine::storage_open::open_store(&direct_dir.path().join("library.db")).unwrap();
    let host = ServiceHost;
    let w = web(true, true).await;
    let invitation = w.invitation(json!({"role":"owner"})).await;
    let paired: Value = w
        .req(Method::POST, "/v1/pair/device")
        .json(&json!({"code": invitation["code"], "name": "Browser companion"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_owned();
    let call = |name: &str, arguments: Value| {
        let name = name.to_owned();
        let request = w
            .req(Method::POST, "/v1/call")
            .bearer_auth(&token)
            .json(&json!({"name": name, "arguments": arguments}));
        async move {
            let reply: Value = request.send().await.unwrap().json().await.unwrap();
            assert_eq!(reply["isError"], false, "{name}: {reply}");
            reply["structuredContent"]["result"].clone()
        }
    };
    let strip = |mut value: Value, keys: &[&str]| {
        for key in keys {
            value.as_object_mut().unwrap().remove(*key);
        }
        value
    };
    for file in files {
        let site = file.file_stem().unwrap().to_string_lossy().into_owned();
        let snapshot: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        // Desktop path: the host called directly on its own store.
        let direct_preview = host
            .preview_snapshot(&store, snapshot.clone())
            .unwrap_or_else(|error| panic!("{site}: host refused the snapshot: {error:?}"));
        let direct_applied = host
            .apply(&store, direct_preview["previewId"].as_str().unwrap())
            .unwrap();
        // Daemon path.
        let preview = call("preview_browser_snapshot", json!({"snapshot": snapshot})).await;
        let applied = call(
            "apply_collection_import",
            json!({"previewId": preview["previewId"]}),
        )
        .await;
        assert!(preview["capturedCount"].as_u64().unwrap() > 0, "{site}");
        assert_eq!(
            strip(preview, &["previewId"]),
            strip(direct_preview, &["previewId"]),
            "{site}: preview differs"
        );
        let volatile = ["id", "fetchedAt", "collectionId"];
        assert_eq!(
            strip(applied, &volatile),
            strip(direct_applied, &volatile),
            "{site}: applied result differs"
        );
    }
    w.daemon.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn logout_reports_a_revocation_that_could_not_be_saved_and_the_server_retries() {
    use std::os::unix::fs::PermissionsExt;
    let w = web(true, false).await;
    let cookie = w.pair("owner", json!({})).await;
    let data = w._dir.path().to_path_buf();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::File::create(data.join("probe")).is_ok() {
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: directory permissions are not enforced (root?)");
        w.daemon.shutdown().await;
        return;
    }
    let out = w
        .browser_post("/v1/web/logout", Some(&cookie))
        .send()
        .await
        .unwrap();
    // The cookie is cleared either way, but success is not claimed.
    assert!(out.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert_eq!(out.status(), 503);
    let body: Value = out.json().await.unwrap();
    assert_eq!(body["error"]["code"], "REVOCATION_PENDING");
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    w.daemon.devices.flush();
    assert!(!w.daemon.devices.revocation_pending());
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_lockout_is_per_peer_and_the_aggregate_limit_remains() {
    use burrata_daemon::web::{Invitations, RedeemError, Role};
    use std::time::Instant;
    let invites = Invitations::default();
    let now = Instant::now();
    let (code, _) = invites.issue_at(Role::Owner, Duration::from_secs(300), false, now);
    let noisy: std::net::IpAddr = "203.0.113.7".parse().unwrap();
    let friend: std::net::IpAddr = "198.51.100.9".parse().unwrap();
    for _ in 0..8 {
        let _ = invites.redeem_from(Some(noisy), "WRONGCDE", now);
    }
    assert_eq!(
        invites.redeem_from(Some(noisy), &code, now),
        Err(RedeemError::Locked),
        "the noisy peer is locked"
    );
    assert_eq!(
        invites.redeem_from(Some(friend), &code, now),
        Ok(Role::Owner),
        "an unrelated peer is not"
    );
    // Many peers together still hit the aggregate guessing limit.
    let (code, _) = invites.issue_at(Role::Owner, Duration::from_secs(300), false, now);
    for i in 0..80u8 {
        let peer: std::net::IpAddr = format!("192.0.2.{i}").parse().unwrap();
        let _ = invites.redeem_from(Some(peer), "WRONGCDE", now);
    }
    assert_eq!(
        invites.redeem_from(Some(friend), &code, now),
        Err(RedeemError::Locked)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_mutations_need_this_servers_exact_origin() {
    let w = web(true, false).await;
    let invitation = w.invitation(json!({"role":"owner"})).await;
    let code = invitation["code"].as_str().unwrap().to_owned();
    // No Origin at all: refused.
    let missing = w
        .req(Method::POST, "/v1/web/pair")
        .header("x-burrata-request", "1")
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 403);
    // Right authority, wrong scheme (this listener is plain HTTP).
    let scheme = w
        .req(Method::POST, "/v1/web/pair")
        .header("x-burrata-request", "1")
        .header(header::ORIGIN, w.base.replace("http://", "https://"))
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(scheme.status(), 403);
    // Opaque origin.
    let opaque = w
        .req(Method::POST, "/v1/web/pair")
        .header("x-burrata-request", "1")
        .header(header::ORIGIN, "null")
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(opaque.status(), 403);
    // The code survived the refusals.
    assert_eq!(w.redeem(&code).await.0, 200);
    // A cookie tool call and an event stream from a foreign origin are refused.
    let cookie = w.pair("owner", json!({})).await;
    let foreign = w
        .req(Method::GET, "/v1/events?names=x")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, "http://evil.test")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 401);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_cannot_read_the_owners_listening_history() {
    use burrata_daemon::remote::guest_allows;
    let registry = burrata_service::catalog::registry();
    let spec = registry.lookup("get_track_library_summary").unwrap();
    assert!(!guest_allows(spec));
}

#[tokio::test]
async fn https_negotiates_h2_compresses_json_and_never_audio() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    config.chain.disable_tailscale = true;
    let daemon = start(config).await.unwrap();
    let cert = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let port = daemon.network_addr.unwrap().port();

    // ALPN: h2 when offered, http/1.1 otherwise.
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&cert).unwrap())
        .unwrap();
    for (offer, expect) in [
        (vec![b"h2".to_vec(), b"http/1.1".to_vec()], b"h2".to_vec()),
        (vec![b"http/1.1".to_vec()], b"http/1.1".to_vec()),
    ] {
        let mut client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
        client.alpn_protocols = offer;
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
            .await
            .unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(expect.as_slice()));
    }

    // An HTTP/2 request has no Host header (only :authority): the host guard
    // must still accept it. Needs a real h2 client: use raw h2 via hyper.
    {
        use hyper_util::rt::{TokioExecutor, TokioIo};
        let mut client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
        client.alpn_protocols = vec![b"h2".to_vec()];
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
            .await
            .unwrap();
        let (mut sender, connection) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
                .await
                .unwrap();
        tokio::spawn(connection);
        let request = hyper::Request::builder()
            .uri(format!("https://127.0.0.1:{port}/v1/web/status"))
            .body(http_body_util_empty())
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200, "h2 request refused");
    }

    // JSON answers are gzip-compressed when asked for.
    let client = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{port}");
    let (_, token) = daemon
        .devices
        .create("compress", burrata_daemon::tokens::Tier::Read)
        .unwrap();
    let call = client
        .post(format!("{base}/v1/call"))
        .bearer_auth(&token)
        .header(header::ACCEPT_ENCODING, "gzip")
        .json(&json!({"name":"library_stats","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(call.status(), 200);
    assert_eq!(
        call.headers()
            .get(header::CONTENT_ENCODING)
            .map(|v| v.to_str().unwrap()),
        Some("gzip")
    );
    daemon.shutdown().await;
}

fn http_body_util_empty() -> axum::body::Body {
    axum::body::Body::empty()
}

/// A stand-in for the AI service: its address, and how often it was asked.
async fn ai_service(answer: Value) -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let body = json!({"choices": [{"message": {"content": answer.to_string()}}]});
    let app = axum::Router::new().fallback(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let body = body.clone();
        async move { axum::Json(body) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (address, asked)
}

/// A new artist text is paid for by the owner: only a device that may control things asks for one.
#[tokio::test(flavor = "multi_thread")]
async fn only_an_owners_device_has_an_artist_text_written() {
    use burrata_providers::connections::{ArtistTexts, ConnectionSettings, ConnectionUpdate};
    let w = web(true, false).await;
    let text = "Annelise is a singer.";
    let (address, asked) = ai_service(json!({"known": true, "text": text, "names": []})).await;
    let mut settings = ConnectionSettings::default();
    settings.lyrics_translation.base_url = address;
    settings.lyrics_translation.model = "test/model".into();
    settings.lyrics_translation.task_models.information = "test/model".into();
    settings.lyrics_translation.artist_texts = ArtistTexts::On;
    w.daemon
        .service
        .ctx
        .connections
        .update(ConnectionUpdate {
            settings,
            lyrics_translation_api_key: Some("key".into()),
            ..ConnectionUpdate::default()
        })
        .unwrap();
    let reader = w.reader_cookie();
    let guest = w.pair("guest", json!({})).await;
    let devices = &w.daemon.devices;
    let id = devices
        .list()
        .unwrap()
        .into_iter()
        .find(|d| d.name.starts_with("guest-"))
        .unwrap()
        .id;
    let online = serde_json::from_value(json!({"searchOnline": true})).unwrap();
    devices.set_guest_permissions(&id, online).unwrap();
    let owner = w.pair("owner", json!({})).await;
    let song = json!({"track": {"title": "Paper Lantern", "artist": "Annelise"}});
    let read = |cookie: String| {
        let (w, song) = (&w, song.clone());
        async move {
            let (_, body) = w.call(&cookie, "get_artist_ai_text", song).await;
            assert_eq!(body["isError"], false, "{body}");
            body["structuredContent"]["result"]["text"].clone()
        }
    };
    for (role, cookie) in [("reader", &reader), ("guest", &guest)] {
        assert_eq!(read(cookie.clone()).await, Value::Null, "{role}");
        assert_eq!(asked.load(Ordering::SeqCst), 0, "{role}");
    }
    assert_eq!(read(owner).await, text);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // Once it is written, everybody may read it.
    for cookie in [&reader, &guest] {
        assert_eq!(read(cookie.clone()).await, text);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    w.daemon.shutdown().await;
}

/// "Not the right song" in the owner's browser, with changes from other devices left off.
#[tokio::test(flavor = "multi_thread")]
async fn an_owners_browser_may_refuse_the_ais_choice_without_remote_manage() {
    let w = web(true, false).await;
    let store = w.daemon.service.ctx.store.clone();
    let upload = "youtube:bbbbbbbbbbb";
    store
        .remember_ai_match("spotify:1", upload, &json!({"id": upload}))
        .unwrap();
    let refuse = json!({"trackId": "spotify:1", "candidateId": upload});
    let reader = w.reader_cookie();
    let guest = w.pair("guest", json!({})).await;
    for cookie in [&reader, &guest] {
        let (_, body) = w.call(cookie, "reject_ai_match", refuse.clone()).await;
        assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{body}");
    }
    assert_eq!(
        store.ai_match_record("spotify:1").unwrap()["match"]["id"],
        upload
    );
    let owner = w.pair("owner", json!({})).await;
    // A browser token presented as a bearer has no browser-session exception.
    let denied: Value = w
        .req(Method::POST, "/v1/call")
        .bearer_auth(owner.strip_prefix("burrata_session=").unwrap())
        .json(&json!({"name":"reject_ai_match","arguments":refuse}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(error_code(&denied), "TOKEN_SCOPE_DENIED", "{denied}");
    let (_, body) = w.call(&owner, "reject_ai_match", refuse).await;
    assert_eq!(body["isError"], false, "{body}");
    let record = store.ai_match_record("spotify:1").unwrap();
    assert!(record["match"].is_null(), "{record}");
    assert_eq!(record["rejectedByUser"], json!([upload]));
    // Nothing else of the kind opens up.
    let other = json!({"trackId": "spotify:1"});
    let (_, body) = w
        .call(&owner, "clear_user_chosen_playback_source", other)
        .await;
    assert_eq!(body["isError"], true, "{body}");
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_beats_use_signed_song_without_a_playback_device() {
    let Ok(clicks) = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            r"aevalsrc=if(lt(mod(t+0.25\,0.5)\,0.02)\,sin(2*PI*1000*t)\,0):s=44100:d=30",
            "-f",
            "flac",
            "pipe:1",
        ])
        .output()
    else {
        return;
    };
    assert!(clicks.status.success());
    let w = web(true, false).await;
    seed_flac_duration(&w, "clicks", &clicks.stdout, 30.);
    let owner = w.pair("owner", json!({})).await;
    let guest = w.pair("guest", json!({})).await;
    let sign = |cookie: &str| {
        w.browser_post("/v1/stream/sign", Some(cookie))
            .json(&json!({"trackId":"local:clicks","probe":true}))
    };
    let anonymous: Value = sign(&guest).send().await.unwrap().json().await.unwrap();
    assert!(anonymous["info"].get("beatKey").is_none());
    let signed: Value = sign(&owner).send().await.unwrap().json().await.unwrap();
    let key = &signed["info"]["beatKey"];
    assert!(key.is_string(), "{signed}");
    let req = json!({"key":key,"clientId":uuid::Uuid::new_v4(),"mode":"light"});
    let (_, refused) = w.call(&guest, "get_stream_beats", req.clone()).await;
    // Beats are on for new guests, but the owner's song is not theirs to analyse.
    assert_eq!(error_code(&refused), "NOT_FOUND", "{refused}");
    let mut result = Value::Null;
    for _ in 0..30 {
        let (_, body) = w.call(&owner, "get_stream_beats", req.clone()).await;
        assert_eq!(body["isError"], false, "{body}");
        result = body["structuredContent"]["result"].clone();
        if result["done"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(result["beatGrid"]["version"], 1, "{result}");
    let cached = burrata_engine::stream_analysis::registered_grid(
        &w.daemon.service.ctx.store,
        "asset-clicks",
        None,
        &|| true,
    )
    .unwrap();
    assert_eq!(json!(cached), result["beatGrid"]);
    w.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_beats_follow_the_switch_and_the_shared_songs() {
    let Ok(clicks) = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            r"aevalsrc=if(lt(mod(t+0.25\,0.5)\,0.02)\,sin(2*PI*1000*t)\,0):s=44100:d=30",
            "-f",
            "flac",
            "pipe:1",
        ])
        .output()
    else {
        return;
    };
    assert!(clicks.status.success());
    let w = web(true, false).await;
    seed_flac_duration(&w, "clicks", &clicks.stdout, 30.);
    let guest = w.pair("guest", json!({})).await;
    let id = w
        .daemon
        .devices
        .list()
        .unwrap()
        .into_iter()
        .find(|d| d.name.starts_with("guest-"))
        .unwrap()
        .id;
    let set = |value: Value| {
        w.daemon
            .devices
            .set_guest_permissions(&id, serde_json::from_value(value).unwrap())
            .unwrap();
    };
    let sign = || async {
        let response = w
            .browser_post("/v1/stream/sign", Some(&guest))
            .json(&json!({"trackId":"local:clicks","probe":true}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        (status, response.json::<Value>().await.unwrap())
    };
    let request = |key: &Value| json!({"key":key,"clientId":uuid::Uuid::new_v4(),"mode":"light"});
    let library = json!({"savedLibrary": true});
    // Shared, but without the switch (an older record has no such field).
    set(json!({"libraryAccess": library}));
    let (status, signed) = sign().await;
    assert_eq!(status, StatusCode::OK, "{signed}");
    assert!(signed["info"].get("beatKey").is_none(), "{signed}");
    let (_, refused) = w
        .call(
            &guest,
            "get_stream_beats",
            request(&json!(uuid::Uuid::new_v4())),
        )
        .await;
    assert_eq!(error_code(&refused), "TOKEN_SCOPE_DENIED", "{refused}");
    // The switch, but not this song: no link and so no ticket.
    set(json!({"beats": true}));
    let (status, _) = sign().await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Both.
    set(json!({"libraryAccess": library, "beats": true}));
    let (_, signed) = sign().await;
    let key = &signed["info"]["beatKey"];
    assert!(key.is_string(), "{signed}");
    let req = request(key);
    let mut result = Value::Null;
    for _ in 0..60 {
        let (_, body) = w.call(&guest, "get_stream_beats", req.clone()).await;
        assert_eq!(body["isError"], false, "{body}");
        result = body["structuredContent"]["result"].clone();
        if result["done"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(result["beatGrid"]["version"], 1, "{result}");
    // What the host saved for the shared song answers the first poll.
    let store = &w.daemon.service.ctx.store;
    burrata_engine::stream_analysis::registered_grid(store, "asset-clicks", None, &|| true)
        .unwrap();
    let mut row = store
        .list_analysis_records_for_assets(&["asset-clicks".into()])
        .unwrap()
        .remove(0);
    let grid = json!({"method":"beat-this-small0","version":3,"firstBeatMs":120.0,
        "beatsPerBar":4,"downbeatOffsetMs":null,"downbeatConfidence":0.0,"beatCount":3,
        "sections":[],"beatDeltasMs":[700,700]});
    row["payload"]["analysis"]["beatGrid"] = grid.clone();
    store
        .save_analysis_record(
            "asset-clicks",
            row["inputHash"].as_str().unwrap(),
            row["version"].as_str().unwrap(),
            "completed",
            &row["payload"],
        )
        .unwrap();
    let (_, signed) = sign().await;
    let saved = request(&signed["info"]["beatKey"]);
    let (_, body) = w.call(&guest, "get_stream_beats", saved).await;
    let answer = &body["structuredContent"]["result"];
    assert_eq!(answer["done"], true, "{body}");
    // Better than what the first ticket left in the guests' cache, and with the
    // levels of the file, which its analysis record does not hold.
    let mut found = answer["beatGrid"].clone();
    let levels = found.as_object_mut().unwrap().remove("levels");
    assert!(levels.is_some_and(|l| l["values"].is_string()), "{body}");
    assert_eq!(found, grid, "{body}");
    // Off again while the page is open: the old ticket is dead at once, and
    // stays dead when the switch returns.
    set(json!({"libraryAccess": library}));
    let (_, body) = w.call(&guest, "get_stream_beats", req.clone()).await;
    assert_eq!(error_code(&body), "TOKEN_SCOPE_DENIED", "{body}");
    set(json!({"libraryAccess": library, "beats": true}));
    let (_, body) = w.call(&guest, "get_stream_beats", req).await;
    assert_eq!(error_code(&body), "NOT_FOUND", "{body}");
    w.daemon.shutdown().await;
}

/// At the session cap a new guest is turned away; nobody already in is signed out to make room.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_server_refuses_a_new_guest_and_keeps_everyone_signed_in() {
    let w = web(true, false).await;
    let first = w.pair("guest", json!({})).await;
    for n in 1..200 {
        w.daemon
            .devices
            .create_guest(
                &format!("guest-filler-{n}"),
                burrata_daemon::tokens::Tier::Read,
                None,
                None,
            )
            .unwrap();
    }
    let invitation = w.invitation(json!({"role":"guest"})).await;
    let (status, cookie, body) = w.redeem(invitation["code"].as_str().unwrap()).await;
    assert_ne!(status, 200, "{body}");
    assert!(cookie.is_none());
    let (status, body) = w.call(&first, "get_my_permissions", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        w.daemon
            .devices
            .list()
            .unwrap()
            .iter()
            .filter(|device| device.name.starts_with("guest-"))
            .count(),
        200
    );
}
