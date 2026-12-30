//! The plain-HTTP party guest listener and automatic ports of the embedded
//! server: a guest joins and adds a track over plain HTTP; every owner,
//! paired-device and management endpoint is refused there; the Host header is
//! checked; the listener can be switched off (party links then use HTTPS).
#![cfg(not(windows))]
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, EmbeddedHost, InviteRequest},
    start,
    web::{Role, UiAssets},
    DaemonConfig, RunningDaemon,
};
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};

/// The "host": a standalone daemon used only as a source of services (its
/// own listener is never used), standing in for the desktop's ServiceCtx.
async fn host_services(dir: &Path) -> RunningDaemon {
    services(dir, false).await
}

async fn services(dir: &Path, remote_manage: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    config.remote_manage = remote_manage;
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
    config.plain_http = true;
    config.plain_port = 0;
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

fn seed(source: &RunningDaemon, dir: &Path, name: &str, explicit: bool) -> String {
    seed_audio(source, dir, name, explicit, false)
}

fn seed_audio(source: &RunningDaemon, dir: &Path, name: &str, explicit: bool, mp3: bool) -> String {
    let path = dir.join(format!("{name}.{}", if mp3 { "mp3" } else { "wav" }));
    let codec = if mp3 { "mp3" } else { "pcm_s16le" };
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
    if mp3 {
        // Silent MPEG-1 layer III frames, 128 kbps at 44.1 kHz.
        let mut frame = [0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc0]);
        bytes = frame.repeat(39);
    }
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
            hash: if mp3 {
                burrata_providers::media::hash_file(&path).unwrap()
            } else {
                format!("hash-{name}")
            },
            source_codec: codec.into(),
            final_codec: codec.into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(if mp3 { 44_100 } else { 8_000 }),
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

async fn plain_base(host: &EmbeddedHost) -> String {
    let addr = host.plain_addr().await.expect("plain listener");
    format!("http://127.0.0.1:{}", addr.port())
}

struct Guest {
    http: Client,
    base: String,
}

impl Guest {
    fn new(base: String) -> Self {
        Self {
            http: Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            base,
        }
    }

    async fn join(&self, code: &str, name: &str) -> (u16, Value, String) {
        let response = self
            .http
            .post(format!("{}/v1/web/pair", self.base))
            .header("x-burrata-request", "1")
            .header("origin", &self.base)
            .json(&json!({"code": code, "name": name, "client": "client-plain-0001"}))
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

    async fn call(&self, cookie: &str, name: &str, args: Value) -> (u16, Value) {
        let response = self
            .http
            .post(format!("{}/v1/call", self.base))
            .header("x-burrata-request", "1")
            .header("origin", &self.base)
            .header("cookie", cookie)
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }
}

async fn wait_for_tls(host: &EmbeddedHost) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while host.status()["tls"]["state"] == "pending" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_joins_and_adds_a_track_over_plain_http_and_nothing_else_is_reachable() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let ids: Vec<String> = ["t1", "t2"]
        .iter()
        .map(|name| seed(&source, source_dir.path(), name, false))
        .collect();
    let host = share(&source, share_dir.path()).await.unwrap();
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let plain = plain_base(&host).await;
    let status = host.status();
    assert_eq!(status["plainHttp"]["enabled"], true, "{status}");
    assert_ne!(
        status["plainHttp"]["port"].as_u64(),
        Some(host.addr().port() as u64)
    );

    // The party link uses the plain listener at once (no certificate wait).
    let started = https
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth(&owner)
        .json(&json!({"name": "party_start", "arguments": {"autoStart": false, "rateLimitSeconds": 1, "queueLimit": 3}}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let link = &result(&started)["link"];
    assert_eq!(link["plainHttp"], true, "{link}");
    assert!(
        link["link"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{plain}/#party=")),
        "{link}"
    );
    let code = link["code"].as_str().unwrap().to_owned();

    let guest = Guest::new(plain.clone());
    // The UI is served; the status line is public.
    let page = guest.http.get(format!("{plain}/")).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("embedded ui"));
    let status: Value = guest
        .http
        .get(format!("{plain}/v1/web/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["party"], true);

    // Joining with the party code works; the session is a party guest.
    let (joined, body, cookie) = guest.join(&code, "Ann").await;
    assert_eq!(joined, 200, "{body}");
    assert_eq!(body["party"], true);
    let (code_status, state) = guest.call(&cookie, "get_party_state", json!({})).await;
    assert_eq!(code_status, 200);
    assert_eq!(result(&state)["active"], true);
    // The host shares its library while Ann adds one of its tracks, and stops again.
    let share = |on: bool| json!({ "shareLibrary": on });
    result(&call(&https, &host, &owner, "set_party_settings", share(true)).await);
    let (added, reply) = guest
        .call(&cookie, "party_add_to_queue", json!({"trackId": ids[0]}))
        .await;
    assert_eq!(added, 200, "{reply}");
    result(&reply);
    result(&call(&https, &host, &owner, "set_party_settings", share(false)).await);
    // "Up next" counts what is still to come.
    let (_, state) = guest.call(&cookie, "get_party_state", json!({})).await;
    assert_eq!(result(&state)["queueTotal"], 1, "{state}");

    // What the guest may not do: owner tools are refused by the party gate.
    let (_, denied) = guest
        .call(
            &cookie,
            "start_device_sync",
            json!({"action":"setAiKey","enabled":true}),
        )
        .await;
    assert!(
        ["TOKEN_SCOPE_DENIED", "REMOTE_FORBIDDEN"].contains(&error_code(&denied).as_str()),
        "{denied}"
    );
    for tool in [
        "get_network_share",
        "create_share_invite",
        "list_playlists",
        "queue_tracks",
    ] {
        let (_, body) = guest
            .call(&cookie, tool, json!({"trackIds": [ids[1]]}))
            .await;
        assert!(
            ["TOKEN_SCOPE_DENIED", "REMOTE_FORBIDDEN"].contains(&error_code(&body).as_str()),
            "{tool}: {body}"
        );
    }

    // Owner and device endpoints are refused over plain HTTP: 403 PLAIN_HTTP_SCOPE.
    for (method, path) in [
        ("POST", "/v1/pair/device"),
        ("POST", "/v1/web/invitations"),
        ("GET", "/v1/web/setup"),
        ("GET", "/v1/web/ca.crt"),
        ("GET", "/v1/commands"),
        ("GET", "/automation/tools"),
        ("POST", "/automation/call"),
    ] {
        let request = guest
            .http
            .request(method.parse().unwrap(), format!("{plain}{path}"))
            .header("cookie", &cookie)
            .header("x-burrata-request", "1")
            .header("origin", &plain)
            .json(&json!({}));
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 403, "{method} {path}");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["error"]["code"], "PLAIN_HTTP_SCOPE", "{path}");
    }
    // A bearer token (owner or paired device) is never accepted in the clear.
    let bearer = guest
        .http
        .post(format!("{plain}/v1/call"))
        .bearer_auth(&owner)
        .json(&json!({"name": "get_party", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(bearer.status(), 403);
    assert_eq!(
        bearer.json::<Value>().await.unwrap()["error"]["code"],
        "PLAIN_HTTP_SCOPE"
    );
    // No session, no API.
    let (anonymous, _) = guest.call("", "get_party_state", json!({})).await;
    assert_eq!(anonymous, 401);

    // An owner pairing code is not redeemable over plain HTTP, and is not
    // used up by the attempt: it still pairs over HTTPS.
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let owner_code = invite["code"].as_str().unwrap().to_owned();
    let (refused, body, no_cookie) = guest.join(&owner_code, "Intruder").await;
    assert_eq!(refused, 401, "{body}");
    assert!(no_cookie.is_empty());
    let paired = https
        .post(format!("{}/v1/pair/device", base(&host)))
        .json(&json!({"code": owner_code, "name": "phone"}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), 200);
    // An ordinary guest code and the open-network guest are refused too.
    let guest_invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: Some(true),
        })
        .unwrap();
    let (refused, _, _) = guest
        .join(guest_invite["code"].as_str().unwrap(), "G")
        .await;
    assert_eq!(refused, 401);
    let open = guest
        .http
        .post(format!("{plain}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", &plain)
        .json(&json!({"guest": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), 401);

    // The HTTPS listener still serves owners as before.
    let reply = call(&https, &host, &owner, "get_party", json!({})).await;
    assert_eq!(result(&reply)["active"], true);
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_header_must_be_the_listener_address() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let addr = host.plain_addr().await.unwrap();
    let http = Client::new();
    let get = |host_header: &str| {
        http.get(format!("http://127.0.0.1:{}/", addr.port()))
            .header("host", host_header.to_owned())
            .send()
    };
    assert_eq!(
        get(&format!("127.0.0.1:{}", addr.port()))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        get(&format!("localhost:{}", addr.port()))
            .await
            .unwrap()
            .status(),
        200
    );
    // Another name (a DNS-rebinding page), another port, or no port: refused.
    for bad in [
        format!("evil.example:{}", addr.port()),
        format!("192.168.1.9:{}", addr.port()),
        "127.0.0.1:1".to_owned(),
        "127.0.0.1".to_owned(),
        format!("user@127.0.0.1:{}", addr.port()),
    ] {
        assert_eq!(get(&bad).await.unwrap().status(), 421, "{bad}");
    }
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_plain_http_off_returns_party_links_to_https_and_closes_the_port() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let first = plain_base(&host).await;
    assert_eq!(host.set_plain_http(false, 0).await.unwrap(), None);
    assert!(host.plain_addr().await.is_none());
    assert_eq!(host.status()["plainHttp"]["enabled"], false);
    assert!(Client::new().get(&first).send().await.is_err());
    let started = call(&https, &host, &owner, "party_start", json!({})).await;
    let link = &result(&started)["link"];
    assert_eq!(link["plainHttp"], false);
    assert!(
        link["link"].as_str().unwrap().starts_with("https://"),
        "{link}"
    );
    // Back on: the link follows and the listener answers again.
    let port = host.set_plain_http(true, 0).await.unwrap().unwrap();
    let again = call(&https, &host, &owner, "get_party", json!({})).await;
    assert_eq!(result(&again)["link"]["plainHttp"], true);
    assert!(result(&again)["link"]["link"]
        .as_str()
        .unwrap()
        .contains(&format!(":{port}/#party=")));
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_port_moves_the_server_to_the_next_free_one() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = blocker.local_addr().unwrap().port();
    // A fixed port that is taken is an error naming the port.
    let mut strict = config(share_dir.path());
    strict.port = busy;
    let error = start_embedded(source.service.ctx.clone(), source.bus.clone(), strict)
        .await
        .err()
        .expect("the port is taken");
    assert!(error.contains(&busy.to_string()), "{error}");
    // An automatic port tries the following ones.
    let mut automatic = config(share_dir.path());
    automatic.port = busy;
    automatic.port_search = 20;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), automatic)
        .await
        .unwrap();
    assert!(host.addr().port() > busy && host.addr().port() <= busy + 20);
    assert_eq!(host.status()["port"], host.addr().port());
    // The plain listener never takes the HTTPS port.
    let plain = host.plain_addr().await.unwrap().port();
    assert_ne!(plain, host.addr().port());
    host.stop().await;
}

/// A raw HTTP exchange (for request forms a client library would normalise):
/// the response status line and the whole text.
async fn raw(addr: std::net::SocketAddr, request: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn status_of(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

async fn start_party(host: &EmbeddedHost, https: &Client, owner: &str, settings: Value) -> String {
    let started = call(https, host, owner, "party_start", settings).await;
    result(&started)["link"]["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn post_json(
    http: &Client,
    base: &str,
    path: &str,
    cookie: &str,
    body: Value,
) -> (u16, Value) {
    let response = http
        .post(format!("{base}{path}"))
        .header("x-burrata-request", "1")
        .header("origin", base)
        .header("cookie", cookie)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

async fn check_party_downloads(
    host: &EmbeddedHost,
    https: &Client,
    cookie: &str,
    id: &str,
) -> String {
    use burrata_daemon::stream::{device_authorizer, router, StreamSigner};
    let origin = base(host);
    let (status, body) = post_json(
        https,
        &origin,
        "/v1/stream/sign",
        cookie,
        json!({"trackId":id}),
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.get("downloadUrl").is_none());
    let url = format!("{origin}{}", body["url"].as_str().unwrap());
    let member = reqwest::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == "dev")
        .unwrap()
        .1
        .into_owned();
    assert_eq!(https.get(url).send().await.unwrap().status(), 200);
    for suffix in ["", "?prepare=1"] {
        let response = https
            .get(format!("{origin}/v1/stream/{id}/download{suffix}"))
            .header("origin", &origin)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    let (status, _) = post_json(
        https,
        &origin,
        "/v1/zip",
        cookie,
        json!({"tracks":[{"id":id}]}),
    )
    .await;
    assert_eq!(status, 403);

    // Supply a valid download signature independently of the signing endpoint.
    let signer = Arc::new(StreamSigner::new(vec![1; 32], host.devices().clone()));
    let app = router(
        host.service.clone(),
        device_authorizer(host.devices().clone()),
        signer.clone(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let link = signer.sign(id, &member, true, chrono::Utc::now().timestamp() as u64);
    for suffix in ["", "&prepare=1"] {
        let response = reqwest::get(format!("http://{address}{link}{suffix}"))
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error_code(&error), "TOKEN_SCOPE_DENIED");
    }
    server.abort();
    member
}

/// F1: a party guest may sign and stream only tracks in the party queue (the
/// host's copy only when the host queued it), unless the host shares the library; on both listeners.
#[tokio::test(flavor = "multi_thread")]
async fn a_party_guest_signs_and_streams_only_queued_tracks() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let ids: Vec<String> = ["q1", "q2"]
        .iter()
        .map(|name| seed_audio(&source, source_dir.path(), name, false, true))
        .collect();
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let plain = plain_base(&host).await;
    let code = start_party(
        &host,
        &https,
        &owner,
        json!({"autoStart": false, "rateLimitSeconds": 1, "queueLimit": 3, "shareLibrary": false}),
    )
    .await;

    // The same guest rules on both listeners.
    let guest = Guest::new(plain.clone());
    let (status, body, plain_cookie) = guest.join(&code, "Ann").await;
    assert_eq!(status, 200, "{body}");
    let https_base = base(&host);
    let joined = https
        .post(format!("{https_base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", &https_base)
        .json(&json!({"code": code, "name": "Bo", "client": "client-https-0001"}))
        .send()
        .await
        .unwrap();
    assert_eq!(joined.status(), 200);
    let https_cookie = joined.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert!(
        https_cookie.starts_with("burrata_session="),
        "{https_cookie}"
    );
    assert!(plain_cookie.starts_with("burrata_party="), "{plain_cookie}");

    let sign = |http: &Client, base: String, cookie: String, id: String| {
        let http = http.clone();
        async move {
            post_json(
                &http,
                &base,
                "/v1/stream/sign",
                &cookie,
                json!({"trackId": id}),
            )
            .await
        }
    };
    // Not queued: refused, by session and by id.
    let (status, body) = sign(
        &guest.http,
        plain.clone(),
        plain_cookie.clone(),
        ids[0].clone(),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "TOKEN_SCOPE_DENIED");
    let (status, _) = sign(
        &https,
        https_base.clone(),
        https_cookie.clone(),
        ids[0].clone(),
    )
    .await;
    assert_eq!(status, 403);
    for (http, base, cookie) in [
        (&guest.http, plain.clone(), plain_cookie.clone()),
        (&https, https_base.clone(), https_cookie.clone()),
    ] {
        let direct = http
            .get(format!("{base}/v1/stream/{}", ids[0]))
            .header("origin", &base)
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(direct.status(), 403, "{base}");
    }

    // A guest who knows the id of the host's file can neither queue it nor get the file.
    let (added, reply) = guest
        .call(
            &plain_cookie,
            "party_add_to_queue",
            json!({"trackId": ids[0]}),
        )
        .await;
    assert_eq!(added, 200, "{reply}");
    assert_eq!(error_code(&reply), "NOT_FOUND", "{reply}");
    let (status, _) = sign(
        &guest.http,
        plain.clone(),
        plain_cookie.clone(),
        ids[0].clone(),
    )
    .await;
    assert_eq!(status, 403);

    // Queued by the host: signing works and the stream is not refused by the party rule.
    let queued = call(
        &https,
        &host,
        &owner,
        "queue_tracks",
        json!({"trackIds": [ids[0]]}),
    )
    .await;
    result(&queued);
    for (http, base, cookie) in [
        (&guest.http, plain.clone(), plain_cookie.clone()),
        (&https, https_base.clone(), https_cookie.clone()),
    ] {
        let (status, body) = post_json(
            http,
            &base,
            "/v1/stream/sign",
            &cookie,
            json!({"trackId": ids[0]}),
        )
        .await;
        assert_eq!(status, 200, "{base}: {body}");
        let direct = http
            .get(format!("{base}/v1/stream/{}", ids[0]))
            .header("origin", &base)
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert!(
            ![401, 403].contains(&direct.status().as_u16()),
            "{base}: {}",
            direct.status()
        );
        // The second track is still not in the queue.
        let (status, _) = post_json(
            http,
            &base,
            "/v1/stream/sign",
            &cookie,
            json!({"trackId": ids[1]}),
        )
        .await;
        assert_eq!(status, 403, "{base}");
    }
    check_party_downloads(&host, &https, &https_cookie, &ids[0]).await;
    // A downloadable link is refused for the unqueued track too (HTTPS only).
    let download = https
        .get(format!("{https_base}/v1/stream/{}/download", ids[1]))
        .header("origin", &https_base)
        .header("cookie", &https_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), 403);

    // The host shares the library: any track may be signed and streamed.
    let shared = call(
        &https,
        &host,
        &owner,
        "set_party_settings",
        json!({"shareLibrary": true}),
    )
    .await;
    result(&shared);
    let (status, body) = sign(
        &guest.http,
        plain.clone(),
        plain_cookie.clone(),
        ids[1].clone(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let direct = guest
        .http
        .get(format!("{plain}/v1/stream/{}", ids[1]))
        .header("origin", &plain)
        .header("cookie", &plain_cookie)
        .send()
        .await
        .unwrap();
    assert!(![401, 403].contains(&direct.status().as_u16()));
    let member = check_party_downloads(&host, &https, &https_cookie, &ids[0]).await;
    // A control-tier owner can hand over hosting from a browser session.
    let (_, browser, _) = host.web().mint_session(Role::Owner, "Browser").unwrap();
    let state = call(
        &https,
        &host,
        &browser,
        "party_control",
        json!({"action":"state"}),
    )
    .await;
    let roles = result(&state);
    let handoff = call(
        &https,
        &host,
        &browser,
        "party_control",
        json!({
            "action": "give", "target": member,
            "partyId": roles["partyId"], "revision": roles["revision"]
        }),
    )
    .await;
    assert_eq!(result(&handoff)["host"], member);
    check_party_downloads(&host, &https, &https_cookie, &ids[0]).await;
    // The owner is never limited by the queue.
    let owner_stream = https
        .get(format!("{https_base}/v1/stream/{}", ids[1]))
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert!(![401, 403].contains(&owner_stream.status().as_u16()));
    host.stop().await;
}

/// F2 + cookie names: a flood of wrong party codes on the plain listener
/// locks only that listener, with Retry-After; owner pairing over HTTPS works.
#[tokio::test(flavor = "multi_thread")]
async fn a_flood_on_the_plain_listener_does_not_lock_owner_pairing() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let plain = plain_base(&host).await;
    let guest = Guest::new(plain.clone());
    let mut locked = None;
    for _ in 0..12 {
        let response = guest
            .http
            .post(format!("{plain}/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", &plain)
            .json(&json!({"code": "ZZZZ2222"}))
            .send()
            .await
            .unwrap();
        if response.status() == 429 {
            locked = Some(response);
            break;
        }
    }
    let locked = locked.expect("the plain listener locks after repeated wrong codes");
    let wait: u64 = locked.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(
        locked.json::<Value>().await.unwrap()["error"]["code"],
        "PAIRING_LOCKED"
    );
    // The same peer pairs the owner over HTTPS (device pairing and browser).
    let token = owner_token(&host, &https).await;
    assert!(token.starts_with("brt_") || !token.is_empty());
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let https_base = base(&host);
    let paired = https
        .post(format!("{https_base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", &https_base)
        .json(&json!({"code": invite["code"], "name": "browser"}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), 200);
    host.stop().await;
}

/// Cookies never cross between the listeners, and an owner session is no
/// party session even when renamed.
#[tokio::test(flavor = "multi_thread")]
async fn each_listener_ignores_the_other_listeners_cookie() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let plain = plain_base(&host).await;
    let https_base = base(&host);
    let code = start_party(&host, &https, &owner, json!({"autoStart": false})).await;
    let guest = Guest::new(plain.clone());
    let (_, _, party_cookie) = guest.join(&code, "Ann").await;
    assert!(party_cookie.starts_with("burrata_party="));
    let party_token = party_cookie.trim_start_matches("burrata_party=").to_owned();

    // The route of a guest's history and likes is reached, and refuses a party guest.
    let records = reqwest::Client::new()
        .post(format!("{plain}/v1/web/records/visible"))
        .header("cookie", &party_cookie)
        .header("x-burrata-request", "1")
        .header("origin", &plain)
        .json(&json!({"trackIds":["local:x"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(records.status(), 403);
    assert!(records
        .text()
        .await
        .unwrap()
        .contains("listening guests only"));

    // An owner browser session (cookie from HTTPS pairing).
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired = https
        .post(format!("{https_base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", &https_base)
        .json(&json!({"code": invite["code"], "name": "browser"}))
        .send()
        .await
        .unwrap();
    let owner_cookie = paired.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert!(owner_cookie.starts_with("burrata_session="));
    let owner_token_value = owner_cookie
        .trim_start_matches("burrata_session=")
        .to_owned();

    // HTTPS cookie on the plain listener: not seen at all (401, no session).
    let (status, _) = guest
        .call(&owner_cookie, "get_party_state", json!({}))
        .await;
    assert_eq!(status, 401);
    // The owner token smuggled under the plain cookie name: not a guest session on this
    // listener at all, so it is refused as unauthorized.
    let (status, body) = guest
        .call(
            &format!("burrata_party={owner_token_value}"),
            "get_party_state",
            json!({}),
        )
        .await;
    assert_eq!(status, 401, "{body}");
    // Both cookies together: the HTTPS one is dropped, the plain one used.
    let (status, _) = guest
        .call(
            &format!("{owner_cookie}; {party_cookie}"),
            "get_party_state",
            json!({}),
        )
        .await;
    assert_eq!(status, 200);
    // The plain cookie on HTTPS: not seen (401).
    let (status, _) = post_json(
        &https,
        &https_base,
        "/v1/call",
        &format!("burrata_party={party_token}"),
        json!({"name": "get_party_state", "arguments": {}}),
    )
    .await;
    assert_eq!(status, 401);
    host.stop().await;
}

/// Events over plain HTTP are for party guests only.
#[tokio::test(flavor = "multi_thread")]
async fn events_over_plain_http_are_limited_to_party_guests() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let plain = plain_base(&host).await;
    let code = start_party(&host, &https, &owner, json!({"autoStart": false})).await;
    let guest = Guest::new(plain.clone());
    let (_, _, cookie) = guest.join(&code, "Ann").await;
    let events = |cookie: String, origin: String, path: &'static str| {
        let http = guest.http.clone();
        let url = format!("{plain}{path}");
        async move {
            http.get(url)
                .header("cookie", cookie)
                .header("origin", origin)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    // No session: 401; an owner token under the party cookie name is no guest session: 401.
    assert_eq!(
        events(String::new(), plain.clone(), "/v1/events").await,
        401
    );
    assert_eq!(
        events(
            format!("burrata_party={owner}"),
            plain.clone(),
            "/v1/events"
        )
        .await,
        401
    );
    // A party guest gets the stream; a foreign Origin does not.
    assert_eq!(
        events(cookie.clone(), plain.clone(), "/v1/events").await,
        200
    );
    let foreign = events(cookie.clone(), "http://evil.example".into(), "/v1/events").await;
    assert!(foreign == 401 || foreign == 403, "{foreign}");
    // The WebSocket route needs the same session.
    let upgrade = |cookie: &str| {
        format!(
            "GET /v1/events/ws HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nOrigin: {plain}\r\nCookie: {cookie}\r\n\r\n",
            plain.trim_start_matches("http://")
        )
    };
    let addr = host.plain_addr().await.unwrap();
    assert_eq!(status_of(&raw(addr, &upgrade("")).await), 401);
    assert_eq!(
        status_of(&raw(addr, &upgrade(&format!("burrata_party={owner}"))).await),
        401
    );
    assert_eq!(status_of(&raw(addr, &upgrade(&cookie)).await), 101);
    host.stop().await;
}

/// F4: loopback peers and proxied requests are refused; nothing advertises a
/// loopback link.
#[tokio::test(flavor = "multi_thread")]
async fn the_production_plain_listener_refuses_loopback_and_proxied_requests() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    // Production peer rule: a client on this very machine is dropped.
    let mut strict = config(share_dir.path());
    strict.lan_only = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), strict)
        .await
        .unwrap();
    let addr = host.plain_addr().await.expect("the listener runs");
    let attempt = Client::new()
        .get(format!("http://127.0.0.1:{}/", addr.port()))
        .send()
        .await;
    assert!(attempt.is_err(), "a loopback peer must be refused");
    // No loopback address is ever offered to guests: no plain link, and why.
    let status = host.status();
    assert_eq!(status["plainHttp"]["enabled"], false, "{status}");
    assert!(status["plainHttp"]["url"].is_null());
    assert!(
        status["plainHttp"]["reason"]
            .as_str()
            .unwrap()
            .contains("no plain-HTTP guest link"),
        "{status}"
    );
    host.stop().await;

    // Forwarding headers: refused, whatever the peer.
    let share_dir = tempfile::tempdir().unwrap();
    let host = share(&source, share_dir.path()).await.unwrap();
    let plain = plain_base(&host).await;
    let http = Client::new();
    for (name, value) in [
        ("x-forwarded-for", "203.0.113.9"),
        ("x-forwarded-host", "party.example"),
        ("x-forwarded-proto", "https"),
        ("forwarded", "for=203.0.113.9"),
        ("x-real-ip", "203.0.113.9"),
        ("via", "1.1 proxy"),
    ] {
        let response = http
            .get(format!("{plain}/"))
            .header(name, value)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "{name}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "PLAIN_HTTP_SCOPE"
        );
    }
    assert_eq!(
        http.get(format!("{plain}/")).send().await.unwrap().status(),
        200
    );
    host.stop().await;
}

/// Host header forms and odd request lines on the plain listener.
#[tokio::test(flavor = "multi_thread")]
async fn odd_hosts_paths_and_methods_reach_nothing() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let code = start_party(&host, &https, &owner, json!({"autoStart": false})).await;
    let addr = host.plain_addr().await.unwrap();
    let port = addr.port();
    let plain = format!("http://127.0.0.1:{port}");
    let guest = Guest::new(plain.clone());
    let (_, _, cookie) = guest.join(&code, "Ann").await;

    // Host forms: IPv6 literal, IPv4-mapped IPv6, duplicate, absolute-form mismatch.
    let get = |host_lines: &str, target: &str| {
        format!("GET {target} HTTP/1.1\r\n{host_lines}Connection: close\r\n\r\n")
    };
    for (label, request) in [
        ("ipv6 literal", get(&format!("Host: [::1]:{port}\r\n"), "/")),
        (
            "ipv4-mapped",
            get(&format!("Host: [::ffff:127.0.0.1]:{port}\r\n"), "/"),
        ),
        (
            "duplicate host",
            get(
                &format!("Host: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\n"),
                "/",
            ),
        ),
        (
            "absolute form for another authority",
            get(
                &format!("Host: 127.0.0.1:{port}\r\n"),
                &format!("http://evil.example:{port}/"),
            ),
        ),
        ("no host", get("", "/")),
    ] {
        let response = raw(addr, &request).await;
        let status = status_of(&response);
        assert!(
            [400, 421].contains(&status),
            "{label}: {}",
            response.lines().next().unwrap_or_default()
        );
    }
    // Forwarded-for style data never changes the rate-limit key: the header
    // is refused outright.
    let ok_host = format!("Host: 127.0.0.1:{port}\r\n");

    // Methods: only GET/HEAD for pages, POST for the API.
    for method in ["OPTIONS", "TRACE", "PUT", "DELETE", "PATCH", "CONNECT"] {
        let response = raw(
            addr,
            &format!("{method} /v1/call HTTP/1.1\r\n{ok_host}Cookie: {cookie}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        let status = status_of(&response);
        assert!(
            [400, 403, 405].contains(&status),
            "{method}: {}",
            response.lines().next().unwrap_or_default()
        );
    }
    let head = raw(
        addr,
        &format!(
            "HEAD /v1/call HTTP/1.1\r\n{ok_host}Cookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status_of(&head), 403);

    // Odd paths never reach the API, even with a valid party session: a
    // POST is refused, a GET gets the page or nothing, never tool data.
    for path in [
        "//v1/call",
        "/v1//call",
        "/v1/call/",
        "/V1/call",
        "/%76%31/call",
        "/v1/%63all",
        "/v1/../v1/call",
        "/./v1/call",
        "/v1/call?x=1#frag",
        "/automation//call",
    ] {
        let body = r#"{"name":"get_party_state","arguments":{}}"#;
        let post = raw(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\n{ok_host}Cookie: {cookie}\r\nX-Burrata-Request: 1\r\nOrigin: {plain}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;
        let status = status_of(&post);
        // `/v1/call?x=1` is the real route with a query; every other form is refused.
        if path.starts_with("/v1/call?") {
            assert_eq!(status, 200, "{path}");
            continue;
        }
        assert!(
            [301, 308, 400, 403, 404, 405].contains(&status),
            "POST {path}: {}",
            post.lines().next().unwrap_or_default()
        );
        assert!(
            !post.contains("\"active\""),
            "POST {path} reached the tool: {post}"
        );
        let page = raw(
            addr,
            &format!(
                "GET {path} HTTP/1.1\r\n{ok_host}Cookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(!page.contains("\"tools\""), "GET {path}: {page}");
        assert!(!page.contains("\"active\""), "GET {path}: {page}");
    }
    host.stop().await;
}

/// F7: concurrent changes leave exactly one listener; a bind failure is
/// reported in the status and leaves HTTPS sharing up.
#[tokio::test(flavor = "multi_thread")]
async fn plain_listener_changes_are_serialised_and_failures_are_reported() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let (first, second) = tokio::join!(host.set_plain_http(true, 0), host.set_plain_http(true, 0));
    let ports = [first.unwrap().unwrap(), second.unwrap().unwrap()];
    let current = host.plain_addr().await.unwrap().port();
    assert!(ports.contains(&current));
    for port in ports.into_iter().filter(|port| *port != current) {
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err(),
            "port {port} was leaked by a concurrent change"
        );
    }
    host.stop().await;

    // Every port in the search range busy: the share still runs.
    let (_blockers, start) = 'search: {
        // Outside the ephemeral range, where parallel tests keep taking ports
        // and a run of 51 free ones is often impossible to find.
        let seed = std::process::id() as u32
            ^ std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos();
        for attempt in 0..400u32 {
            let start = 20_000 + ((seed.wrapping_add(attempt.wrapping_mul(7_919))) % 12_000) as u16;
            let Ok(probe) = std::net::TcpListener::bind(("127.0.0.1", start)) else {
                continue;
            };
            let mut held = vec![probe];
            let mut ok = true;
            for port in start + 1..=start + 50 {
                match std::net::TcpListener::bind(("127.0.0.1", port)) {
                    Ok(listener) => held.push(listener),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                break 'search (held, start);
            }
        }
        panic!("could not reserve a port range");
    };
    let share_dir = tempfile::tempdir().unwrap();
    let mut busy = config(share_dir.path());
    busy.plain_port = start;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), busy)
        .await
        .unwrap();
    let status = host.status();
    assert_eq!(status["running"], true);
    assert_eq!(status["plainHttp"]["enabled"], false, "{status}");
    assert_eq!(status["plainHttp"]["running"], false);
    assert!(
        status["plainHttp"]["error"]
            .as_str()
            .unwrap()
            .contains("cannot open the guest link listener"),
        "{status}"
    );
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let started = call(&https, &host, &owner, "party_start", json!({})).await;
    let link = &result(&started)["link"];
    assert_eq!(link["plainHttp"], false);
    assert!(
        link["link"].as_str().unwrap().starts_with("https://"),
        "{link}"
    );
    assert!(link["plainHttpReason"]
        .as_str()
        .unwrap()
        .contains("cannot open the guest link listener"));
    host.stop().await;
}

/// Manual end-to-end helper (not part of the normal run): serves the built web
/// UI on the embedded server with a party running, writes the guest link and
/// addresses to `$BURRATA_E2E_OUT`, and stays up until `$BURRATA_E2E_OUT.stop`
/// exists. `scripts/dev/party-plain-http-check.mjs` drives a headless browser
/// against it.
///
/// `BURRATA_E2E_UI_DIR=dist BURRATA_E2E_OUT=/tmp/e2e.json cargo test -p burrata-daemon --test plain_http -- --ignored e2e_serve`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn e2e_serve() {
    let ui = std::env::var("BURRATA_E2E_UI_DIR").expect("BURRATA_E2E_UI_DIR");
    let out = std::path::PathBuf::from(std::env::var("BURRATA_E2E_OUT").expect("BURRATA_E2E_OUT"));
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = services(source_dir.path(), true).await;
    let id = seed(&source, source_dir.path(), "guestsong", false);
    let mut options = config(share_dir.path());
    options.remote_manage = true;
    options.ui_assets = None;
    options.ui_dir = Some(ui.into());
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), options)
        .await
        .unwrap();
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let started = call(
        &https,
        &host,
        &owner,
        "party_start",
        json!({"autoStart": false, "shareLibrary": true, "rateLimitSeconds": 1}),
    )
    .await;
    let link = result(&started)["link"].clone();
    // Ordinary guests may come in at `<plain>/#guest`, see one playlist and save its songs.
    let owned = |name: &'static str, args| call(&https, &host, &owner, name, args);
    let created = owned("create_playlist", json!({"name": "Guest mix"})).await;
    let playlist = result(&created)["playlistId"].clone();
    let songs = [&id, &seed(&source, source_dir.path(), "second", false)].map(Clone::clone);
    let added = json!({"playlistId": playlist, "trackIds": songs});
    result(&owned("add_tracks_to_playlist", added).await);
    let access = json!({"admission": "start", "permissions": {"requireCode": false, "saveToDevice": true,
        "libraryAccess": {"playlists": {"mode": "selected", "playlists": [playlist]}}}});
    result(&owned("set_guest_access", access).await);
    let owner_invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    std::fs::write(
        &out,
        json!({
            "plain": plain_base(&host).await,
            "https": base(&host),
            "partyLink": link["link"],
            "ownerToken": owner,
            "ownerCode": owner_invite["code"],
            "trackId": id,
        })
        .to_string(),
    )
    .unwrap();
    let stop = out.with_extension("json.stop");
    tokio::time::timeout(Duration::from_secs(900), async {
        while !stop.exists() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .ok();
    host.stop().await;
}

/// Settings, Connections, Deleting and Allow all except deletion need the encrypted listener: an owner's own
/// token is refused for every tool on the plain-HTTP listener, and an owner code cannot sign in there.
#[tokio::test(flavor = "multi_thread")]
async fn settings_connections_deleting_and_full_access_are_refused_on_the_plain_listener() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let https = client(share_dir.path());
    let owner = owner_token(&host, &https).await;
    let plain = plain_base(&host).await;
    let plain_client = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let device = host.status()["clients"][0]["id"]
        .as_str()
        .unwrap_or("x")
        .to_owned();
    let attempts = [
        ("update_settings", json!({})),
        ("connect_jellyfin", json!({})),
        ("save_connections", json!({})),
        ("delete_track_file", json!({})),
        (
            "update_paired_device",
            json!({"deviceId": device, "access": {"preset": "full"}}),
        ),
    ];
    for (name, args) in attempts {
        let response = plain_client
            .post(format!("{plain}/v1/call"))
            .bearer_auth(&owner)
            .header("x-burrata-request", "1")
            .header("origin", &plain)
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        assert!(
            status >= 400 && body.get("result").is_none(),
            "{name} over plain HTTP must be refused: {status} {body}"
        );
    }
    // The same call over HTTPS is the owner's own and reaches the tool (the tool then answers for itself).
    let over_https = https
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth(&owner)
        .json(&json!({"name": "get_settings", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(over_https.status(), 200);
    // An owner code cannot start a browser session on the plain listener.
    let code = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _, cookie) = Guest::new(plain.clone())
        .join(&code, "owner on plain")
        .await;
    assert!(status >= 400 && cookie.is_empty(), "{status}");
    host.stop().await;
    source.shutdown().await;
}

/// The desktop's plain LAN listener serves the ordinary guest entry (no code by default),
/// `lanGuestLink` points at it, and the entry follows the owner's admission switch.
#[tokio::test(flavor = "multi_thread")]
async fn the_plain_listener_serves_the_guest_entry_and_the_link_points_at_it() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = {
        let mut config = DaemonConfig::new(source_dir.path().to_path_buf());
        config.use_memory_credentials();
        burrata_engine::native_output::use_null_output_for_tests();
        config.start_playback = true;
        config.remote_manage = true;
        start(config).await.unwrap()
    };
    let mut managed = config(share_dir.path());
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    wait_for_tls(&host).await;
    let https = client(share_dir.path());
    let (_, owner) = host
        .devices()
        .create("Guest admin", burrata_daemon::tokens::Tier::Manage)
        .unwrap();
    let plain = plain_base(&host).await;
    let http = Client::new();
    let status = || async {
        http.get(format!("{plain}/v1/web/status"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let enter = || async {
        http.post(format!("{plain}/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", plain.clone())
            .json(&json!({"guest_entry": true, "code": null}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };

    // Closed: the listener says it is a LAN guest listener and refuses entry.
    let closed = status().await;
    assert_eq!(closed["lanGuest"], true, "{closed}");
    assert_eq!(closed["guestEntryOpen"], false);
    assert_eq!(enter().await, 401);
    let access = call(&https, &host, &owner, "get_guest_access", json!({})).await;
    assert_eq!(
        result(&access)["lanGuestLink"],
        json!(format!("{plain}/#guest"))
    );
    assert!(result(&access)["lanGuestQrSvg"].is_string());

    // Open without a code: entry works over plain HTTP.
    let opened = call(
        &https,
        &host,
        &owner,
        "set_guest_access",
        json!({"permissions": {"requireCode": false}, "admission": "start"}),
    )
    .await;
    result(&opened);
    let open = status().await;
    assert_eq!(open["guestEntryOpen"], true, "{open}");
    assert_eq!(open["guestEntryRequiresCode"], false);
    assert_eq!(enter().await, 200);

    // Closed again: refused again. Owner endpoints are never reachable here.
    let stopped = call(
        &https,
        &host,
        &owner,
        "set_guest_access",
        json!({"permissions": {"requireCode": false}, "admission": "stop"}),
    )
    .await;
    result(&stopped);
    assert_eq!(status().await["guestEntryOpen"], false);
    assert_eq!(enter().await, 401);
    let refused = http
        .post(format!("{plain}/v1/pair/device"))
        .json(&json!({"code": "12345678"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status().as_u16(), 403);

    // Switching the listener off removes the link.
    host.set_plain_http(false, 0).await.unwrap();
    let access = call(&https, &host, &owner, "get_guest_access", json!({})).await;
    assert!(result(&access)["lanGuestLink"].is_null());
    host.stop().await;
}

/// The save window of an iPhone's home-screen app: a second port that comes and goes with the
/// guest listener, knows no session, and gives a guest's songs to that guest's window only.
#[tokio::test(flavor = "multi_thread")]
async fn the_save_window_has_its_own_port_beside_the_guest_listener() {
    async fn bounded<T>(step: &str, work: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), work)
            .await
            .unwrap_or_else(|_| panic!("save window timed out while {step}"))
    }

    let dir = tempfile::tempdir().unwrap();
    let share_dir = dir.path().join("share");
    let source = bounded(
        "starting the source daemon",
        services(&dir.path().join("src"), true),
    )
    .await;
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = bounded(
        "starting the guest and save listeners",
        start_embedded(source.service.ctx.clone(), source.bus.clone(), managed),
    )
    .await
    .unwrap();
    wait_for_tls(&host).await;
    let https = client(&share_dir);
    let (_, owner) = host
        .devices()
        .create("Guest admin", burrata_daemon::tokens::Tier::Manage)
        .unwrap();
    let song = seed(&source, dir.path(), "song", false);
    let allow = |save: bool| {
        json!({"permissions": {"requireCode": false, "saveToDevice": save,
            "libraryAccess": {"playlists": {"mode": "all"}, "library": true}}, "admission": "start"})
    };
    let created = call(
        &https,
        &host,
        &owner,
        "create_playlist",
        json!({"name": "Shared"}),
    )
    .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap().to_owned();
    let added = json!({"playlistId": playlist, "trackIds": [&song]});
    result(&call(&https, &host, &owner, "add_tracks_to_playlist", added).await);
    let mut open = allow(true);
    open["permissions"]["libraryAccess"] =
        json!({"playlists": {"mode": "selected", "playlists": [playlist]}});
    result(&call(&https, &host, &owner, "set_guest_access", open.clone()).await);

    let plain = bounded("reading the guest address", plain_base(&host)).await;
    let http = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let join = || async {
        let joined = http
            .post(format!("{plain}/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", &plain)
            .json(&json!({"guest_entry": true, "code": null}))
            .send()
            .await
            .expect("joining the guest listener");
        assert_eq!(joined.status(), 200);
        let cookie = joined.headers()["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    };
    let cookie = join().await;
    let session: Value = http
        .get(format!("{plain}/v1/web/session"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("requesting the guest session")
        .json()
        .await
        .expect("reading the guest session");
    let port = session["saveWindowPort"].as_u64().expect("a port") as u16;
    let guest_port = bounded("reading the guest port", host.plain_addr())
        .await
        .unwrap()
        .port();
    assert!(port > guest_port && port != host.addr().port());
    let window = format!("http://127.0.0.1:{port}");
    let get = |path: &str| http.get(format!("{window}{path}")).send();

    // The page, with a policy that allows its own files only and no cookie.
    let page = get("/").await.expect("opening the save window");
    assert_eq!(page.status(), 200);
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.starts_with("default-src 'none'; script-src 'self';"));
    assert!(!policy.contains("unsafe") && policy.contains("frame-ancestors 'none'"));
    assert!(page.headers().get("set-cookie").is_none());
    for path in ["/window.js", "/window.css"] {
        assert_eq!(get(path).await.unwrap().status(), 200, "{path}");
    }
    // Nothing of the guest listener, even with the guest's own cookie.
    for path in [
        "/index.html",
        "/v1/web/session",
        "/v1/web/status",
        "/v1/tools",
        "/v1/zip/x",
    ] {
        let asked = http
            .get(format!("{window}{path}"))
            .header("cookie", &cookie);
        assert_eq!(asked.send().await.unwrap().status(), 404, "{path}");
    }
    let asked = http
        .post(format!("{window}/v1/call"))
        .header("cookie", &cookie)
        .header("x-burrata-request", "1")
        .header("origin", &window)
        .json(&json!({"name": "get_my_permissions", "arguments": {}}));
    assert_eq!(asked.send().await.unwrap().status(), 404);
    // Another host name (DNS rebinding) and a proxy.
    let renamed = http
        .get(&window)
        .header("host", format!("evil.example:{port}"));
    assert_eq!(renamed.send().await.unwrap().status(), 421);
    let proxied = http.get(&window).header("x-forwarded-for", "8.8.8.8");
    assert_eq!(proxied.send().await.unwrap().status(), 403);

    let name = |cookie: &str, body: Value| {
        http.post(format!("{plain}/v1/save-window"))
            .header("x-burrata-request", "1")
            .header("origin", &plain)
            .header("cookie", cookie)
            .json(&body)
            .send()
    };
    let ask = |ticket: &str| {
        let asked = get(&format!("/v1/save-window/{ticket}"));
        async move { asked.await.unwrap().json::<Value>().await.unwrap() }
    };
    let ticket = |n: u8| format!("{n:032x}");
    // The window is open before the app has said what it is for.
    assert_eq!(ask(&ticket(1)).await["state"], "waiting");
    let body = json!({"ticket": ticket(1), "trackId": song, "format": "safari"});
    assert_eq!(name("", body.clone()).await.unwrap().status(), 401);
    let foreign_page = http
        .post(format!("{plain}/v1/save-window"))
        .header("origin", &window)
        .header("x-burrata-request", "1")
        .header("cookie", &cookie)
        .json(&body);
    assert_eq!(foreign_page.send().await.unwrap().status(), 403);
    assert_eq!(name(&cookie, body.clone()).await.unwrap().status(), 202);
    // Another guest cannot put something else into the window.
    let other = join().await;
    assert_eq!(name(&other, body.clone()).await.unwrap().status(), 409);
    let answer = ask(&ticket(1)).await;
    let link = answer["downloadUrl"].as_str().expect("a link").to_owned();
    assert!(link.ends_with("&format=safari"), "{link}");
    assert_eq!(ask(&ticket(1)).await["state"], "waiting", "told once");
    let prepared = get(&format!("{link}&prepare=1")).await.unwrap();
    assert_eq!(prepared.json::<Value>().await.unwrap(), json!({"ok": true}));
    let file = get(&link).await.unwrap();
    assert_eq!(file.status(), 200);
    let saved_as = file.headers()["content-disposition"].to_str().unwrap();
    assert!(saved_as.starts_with("attachment"), "{saved_as}");
    // Another device's name in the link, and the listening link of the same song.
    let (head, tail) = link.split_once("dev=").unwrap();
    let forged = format!("{head}dev=other&{}", tail.split_once('&').unwrap().1);
    assert_eq!(get(&forged).await.unwrap().status(), 403);
    let listening = link.replace("/download?", "?");
    assert_eq!(get(&listening).await.unwrap().status(), 404);

    // A refused zip file is explained in the window as well.
    let many: Vec<_> = (0..201).map(|n| json!({"id": format!("x:{n}")})).collect();
    let refused = json!({"ticket": ticket(2), "zip": {"name": "Big", "tracks": many}});
    assert_eq!(name(&cookie, refused).await.unwrap().status(), 413);
    let told = ask(&ticket(2)).await;
    assert_eq!(told["error"]["code"], "TOO_MANY_SONGS", "{told}");
    let nothing = json!({"ticket": ticket(3)});
    assert_eq!(name(&cookie, nothing).await.unwrap().status(), 202);
    assert_eq!(ask(&ticket(3)).await["error"]["code"], "NO_SONGS");

    // Online songs count like signing one for listening; nothing is looked up for a name.
    let mut counted = 0;
    let refused = loop {
        assert!(counted <= 60, "save window did not rate-limit online songs");
        let online = json!({"ticket": ticket(100 + counted), "trackId": "youtube:fixture0001"});
        let answer = name(&other, online)
            .await
            .expect("checking the online song limit");
        if answer.status() != 202 {
            break answer;
        }
        counted += 1;
    };
    assert_eq!((counted, refused.status().as_u16()), (60, 429));
    let told = ask(&ticket(160)).await;
    assert_eq!(told["error"]["code"], "RATE_LIMITED", "{told}");
    // A song the host shared does not.
    let shared = json!({"ticket": ticket(200), "trackId": song});
    assert_eq!(name(&other, shared).await.unwrap().status(), 202);

    // Switched off by the host: the link given before stops, and so does a new ticket.
    let guests = call(&https, &host, &owner, "get_guest_access", json!({})).await;
    for guest in result(&guests)["guests"].as_array().unwrap() {
        let mut off = open.clone();
        off["permissions"]["saveToDevice"] = json!(false);
        off["guestId"] = guest["id"].clone();
        off.as_object_mut().unwrap().remove("admission");
        result(&call(&https, &host, &owner, "set_guest_access", off).await);
    }
    assert_eq!(get(&link).await.unwrap().status(), 403);
    let late = json!({"ticket": ticket(4), "trackId": song});
    assert_eq!(name(&cookie, late).await.unwrap().status(), 202);
    let late = ask(&ticket(4)).await;
    assert_eq!(late["error"]["code"], "TOKEN_SCOPE_DENIED");
    assert!(late.get("downloadUrl").is_none());
    // A removed device: its ticket and links are over.
    let body = json!({"ticket": ticket(5), "trackId": song});
    assert_eq!(name(&cookie, body).await.unwrap().status(), 202);
    for guest in result(&guests)["guests"].as_array().unwrap() {
        host.devices()
            .revoke(guest["id"].as_str().unwrap())
            .unwrap();
    }
    assert_eq!(ask(&ticket(5)).await["state"], "failed");
    assert_eq!(get(&link).await.unwrap().status(), 403);

    // Off, on and gone together with the guest listener.
    drop(file);
    drop(page);
    // Probe with a fresh socket so an idle connection reset cannot pass as a closed port.
    let probe = || tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port));
    bounded("disabling guest HTTP", host.set_plain_http(false, 0))
        .await
        .unwrap();
    assert!(
        bounded("checking the disabled save port", probe())
            .await
            .is_err(),
        "expected a closed save port"
    );
    let reopened = bounded(
        "restarting guest HTTP",
        host.set_plain_http(true, guest_port),
    )
    .await
    .unwrap();
    assert_eq!(reopened, Some(guest_port), "guest port changed on restart");
    assert_eq!(
        get("/")
            .await
            .expect("opening the restarted save window")
            .status(),
        200,
        "the same port again"
    );
    bounded("stopping the embedded host", host.stop()).await;
    assert!(
        bounded("checking the stopped save port", probe())
            .await
            .is_err(),
        "expected a closed save port after host stop"
    );
    bounded("shutting down the source daemon", source.shutdown()).await;
}
