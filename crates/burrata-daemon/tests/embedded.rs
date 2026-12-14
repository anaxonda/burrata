//! The daemon's server embedded in another host (the desktop's "Share on
//! network"): start/stop, binding, auth, pairing/guests, UI assets, the
//! daemon lock and that a web client drives the host's own services.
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
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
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

fn seed(source: &RunningDaemon, dir: &Path, name: &str) -> String {
    let path = dir.join(format!("{name}.wav"));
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

#[tokio::test(flavor = "multi_thread")]
async fn starts_binds_requires_auth_and_stops_cleanly() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let port = host.addr().port();
    assert_ne!(port, 0);
    assert_eq!(host.addr().ip().to_string(), "127.0.0.1");

    let status = host.status();
    assert_eq!(status["running"], true);
    assert_eq!(status["port"], port);
    assert!(status["fingerprint"]
        .as_str()
        .unwrap()
        .starts_with("SHA256:"));
    assert_eq!(status["party"], false);

    // The embedded UI is served without credentials; the API is not.
    let page = http.get(base(&host)).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("embedded ui"));
    let spa = http
        .get(format!("{}/some/route", base(&host)))
        .send()
        .await
        .unwrap();
    assert!(spa.text().await.unwrap().contains("embedded ui"));
    assert_eq!(
        http.get(format!("{}/assets/missing.js", base(&host)))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let anonymous = http
        .post(format!("{}/v1/call", base(&host)))
        .json(&json!({"name": "library_stats", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let wrong = http
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth("brt_deadbeef_nope")
        .json(&json!({"name": "library_stats", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    // The loopback discovery tokens of the host never work on this listener.
    let discovery = http
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth(&source.tokens.full)
        .json(&json!({"name": "library_stats", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(discovery.status(), 401);

    let token = owner_token(&host, &http).await;
    let ok = call(&http, &host, &token, "get_network_share", json!({})).await;
    assert_eq!(ok["structuredContent"]["result"]["running"], true, "{ok}");
    // Turning sharing off is manage-scoped (and a desktop action): a paired owner cannot.
    let off = call(
        &http,
        &host,
        &token,
        "set_network_share",
        json!({"enabled": false}),
    )
    .await;
    assert!(off.to_string().contains("TOKEN_SCOPE_DENIED"), "{off}");

    host.stop().await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "the port is released after stop"
    );
    // And it can start again (the same pairings survive on disk).
    let again = share(&source, share_dir.path()).await.unwrap();
    assert_eq!(again.status()["pairedDevices"], 1);
    again.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_web_client_drives_the_hosts_own_queue_and_library() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let a = seed(&source, source_dir.path(), "a");
    let b = seed(&source, source_dir.path(), "b");
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let token = owner_token(&host, &http).await;

    let reply = call(
        &http,
        &host,
        &token,
        "queue_tracks",
        json!({"trackIds":[a, b],"mode":"append"}),
    )
    .await;
    assert!(
        reply.get("error").is_none() && reply["isError"] != true,
        "{reply}"
    );
    // The host's own playback service holds the web client's queue.
    let playback = source.service.ctx.playback.as_ref().expect("engine");
    let snapshot = playback.snapshot();
    let ids: Vec<&str> = snapshot["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![a.as_str(), b.as_str()], "{snapshot}");
    // The same state reads back through the web API.
    let state = call(&http, &host, &token, "snapshot_queue", json!({})).await;
    assert_eq!(
        state["structuredContent"]["result"]["queueTotal"], 2,
        "{state}"
    );
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_are_read_only_and_owner_codes_work_once() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());

    // The native code is available immediately. Browser links wait for TLS.
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.status()["tls"]["state"] == "pending" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let owner = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: Some(Duration::from_secs(120)),
            network_wide: None,
        })
        .unwrap();
    assert!(owner["qrSvg"].as_str().unwrap().starts_with("<svg"));
    assert!(owner["appQrSvg"].as_str().unwrap().starts_with("<svg"));
    assert!(owner["appLink"]
        .as_str()
        .unwrap()
        .starts_with("burrata://pair?"));
    assert_eq!(owner["expiresInSeconds"], 120);
    assert!(owner["link"].as_str().unwrap().contains("#pair="));
    // Open exactly the advertised URL, with test DNS and only the CA trusted.
    let advertised = reqwest::Url::parse(owner["link"].as_str().unwrap()).unwrap();
    let root = std::fs::read(burrata_daemon::ca::ca_cert_path(share_dir.path())).unwrap();
    let browser = Client::builder()
        .no_proxy()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&root).unwrap())
        .resolve(advertised.domain().unwrap(), host.addr())
        .build()
        .unwrap();
    let page = browser.get(advertised).send().await.unwrap();
    assert!(page.text().await.unwrap().contains("embedded ui"));
    assert_eq!(
        http.get(base(&host))
            .header("host", format!("unknown.example:{}", host.addr().port()))
            .send()
            .await
            .unwrap()
            .status(),
        421
    );
    let redeem_once = |code: String| {
        let http = http.clone();
        let url = format!("{}/v1/pair/device", base(&host));
        async move {
            http.post(url)
                .json(&json!({"code": code, "name": "x"}))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    let code = owner["code"].as_str().unwrap().to_owned();
    assert_eq!(redeem_once(code.clone()).await, 200);
    assert_ne!(redeem_once(code).await, 200, "single use");

    let link = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: Some(false),
        })
        .unwrap();
    let pair: Value = http
        .post(format!("{}/v1/pair/device", base(&host)))
        .json(&json!({"code":link["code"],"name":"Desktop fixture","downloadsOnly":true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pair["tier"], "downloads");

    // A guest code is refused by the app-pairing endpoint but joins the web.
    let guest = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    assert_eq!(guest["singleUse"], false);
    assert!(guest["appLink"].is_null());
    let browser = http
        .post(format!("{}/v1/web/pair", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"code": guest["code"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(browser.status(), 200);
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired = http
        .post(format!("{}/v1/web/pair", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"code":invite["code"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), 200);
    let status = host.status();
    let clients = status["clients"].as_array().unwrap();
    // Includes the downloads-only desktop link paired above.
    assert_eq!(clients.len(), 4);
    assert_eq!(clients.iter().filter(|c| c["guest"] == true).count(), 1);
    for expiring in [true, false] {
        assert!(clients
            .iter()
            .any(|c| c["guest"] == false && c["expiresAt"].is_number() == expiring));
    }
    let cookie = browser.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let denied = http
        .post(format!("{}/v1/call", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .header("cookie", &cookie)
        .json(&json!({"name": "pause_playback", "arguments": {}}))
        .send()
        .await
        .unwrap();
    let body: Value = denied.json().await.unwrap();
    assert!(body.to_string().contains("TOKEN_SCOPE_DENIED"), "{body}");
    let invite_denied = http
        .post(format!("{}/v1/call", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .header("cookie", &cookie)
        .json(&json!({"name": "create_share_invite", "arguments": {}}))
        .send()
        .await
        .unwrap();
    let body: Value = invite_denied.json().await.unwrap();
    assert!(body.to_string().contains("TOKEN_SCOPE_DENIED"), "{body}");

    let status = host.status();
    assert!(status["clients"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["guest"] == true));
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_to_start_when_a_daemon_owns_the_directory_or_the_port_is_taken() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    // A burrata-daemon serving the same directory.
    let other = DaemonConfig {
        start_playback: false,
        ..DaemonConfig::new(share_dir.path().to_path_buf())
    };
    let daemon = start(other).await.unwrap();
    let error = share(&source, share_dir.path())
        .await
        .err()
        .expect("refused");
    assert!(error.contains("another burrata-daemon"), "{error}");
    daemon.shutdown().await;

    // The share holds the lock, so a daemon cannot start on it either.
    let host = share(&source, share_dir.path()).await.unwrap();
    let error = start(DaemonConfig {
        start_playback: false,
        ..DaemonConfig::new(share_dir.path().to_path_buf())
    })
    .await
    .err()
    .expect("refused");
    assert!(error.contains("another burrata-daemon"), "{error}");

    // A taken port is reported in plain words.
    let taken = tempfile::tempdir().unwrap();
    let mut conflicting = config(taken.path());
    conflicting.port = host.addr().port();
    let error = start_embedded(source.service.ctx.clone(), source.bus.clone(), conflicting)
        .await
        .err()
        .expect("refused");
    assert!(error.contains("already in use"), "{error}");
    host.stop().await;
    source.shutdown().await;
}

#[test]
fn the_qr_is_a_self_contained_svg() {
    let svg = burrata_daemon::embedded::qr_svg("https://192.168.1.5:8787/#pair=ABCDEFGH").unwrap();
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    assert!(!svg.contains("<script") && !svg.contains("href"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_embedded_listener_negotiates_the_contract_and_stamps_responses() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let token = owner_token(&host, &http).await;
    let old = http
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth(&token)
        .header("X-Burrata-Client", "app=0.0.1; build=old; contract=0")
        .json(&json!({"name": "library_stats", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), 426, "a contract below the minimum is refused");
    let fine = http
        .post(format!("{}/v1/call", base(&host)))
        .bearer_auth(&token)
        .json(&json!({"name": "library_stats", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert!(fine.headers().contains_key("X-Burrata-Server"));
    host.stop().await;
    source.shutdown().await;
}

/// An authenticated event WebSocket, opened by hand over TLS.
async fn open_event_socket(
    host: &EmbeddedHost,
    share_dir: &Path,
    token: &str,
) -> tokio_rustls::client::TlsStream<tokio::net::TcpStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let pem = std::fs::read(share_dir.join("tls/cert.pem")).unwrap();
    let der = x509_parser::pem::parse_x509_pem(&pem).unwrap().1.contents;
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(der))
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(host.addr()).await.unwrap();
    let name = rustls::pki_types::ServerName::IpAddress(
        "127.0.0.1".parse::<std::net::IpAddr>().unwrap().into(),
    );
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .unwrap();
    let request = format!(
        "GET /v1/events/ws HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {token}\r\n\r\n",
        host.addr().port()
    );
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") {
        tls.read_exact(&mut byte).await.unwrap();
        seen.push(byte[0]);
    }
    assert!(
        String::from_utf8_lossy(&seen).starts_with("HTTP/1.1 101"),
        "{}",
        String::from_utf8_lossy(&seen)
    );
    tls
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_sharing_ends_upgraded_event_sockets() {
    use tokio::io::AsyncReadExt;
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let token = owner_token(&host, &http).await;
    let mut socket = open_event_socket(&host, share_dir.path(), &token).await;
    let reader = tokio::spawn(async move {
        let mut buffer = [0u8; 256];
        // Ping frames may arrive first; the connection must then end.
        loop {
            match socket.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    });
    host.stop().await;
    tokio::time::timeout(Duration::from_secs(10), reader)
        .await
        .expect("the upgraded socket must close when sharing stops")
        .unwrap();
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_device_cannot_invite_an_owner_with_manage_access() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    // Paired while remote management is off: the device holds Control.
    let first = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    let token = owner_token(&first, &http).await;
    first.stop().await;
    // The desktop later opts into remote management; the pairing keeps Control.
    let mut managed = config(share_dir.path());
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let owner = call(
        &http,
        &host,
        &token,
        "create_share_invite",
        json!({"role": "owner"}),
    )
    .await;
    assert!(
        owner.to_string().contains("cannot invite owners"),
        "a Control device must not mint a Manage owner: {owner}"
    );
    let guest = call(
        &http,
        &host,
        &token,
        "create_share_invite",
        json!({"role": "guest"}),
    )
    .await;
    assert!(
        guest["structuredContent"]["result"]["code"].is_string(),
        "{guest}"
    );
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unchecking_code_free_guest_access_closes_it() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let guest = |wide: bool| InviteRequest {
        role: Role::Guest,
        ttl: None,
        network_wide: Some(wide),
    };
    host.invite(InviteRequest {
        ttl: Some(Duration::from_secs(60)),
        ..guest(true)
    })
    .unwrap();
    let expiry = host.status()["guestOpenUntil"].as_u64().unwrap();
    let invite = host
        .invite(InviteRequest {
            network_wide: None,
            ..guest(false)
        })
        .unwrap();
    assert!(invite["guestOpenUntil"].as_u64().unwrap().abs_diff(expiry) <= 1);
    assert_eq!(host.status()["guestOpen"], true);
    host.invite(guest(false)).unwrap();
    assert_eq!(host.status()["guestOpen"], false);
    let http = client(share_dir.path());
    let join = http
        .post(format!("{}/v1/web/pair", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(join.status(), 401, "a code-free join must fail once closed");
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_embedded_app_invite_never_redeems_on_the_network_listener() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let host = share(&source, share_dir.path()).await.unwrap();
    let http = client(share_dir.path());
    // Only the shell process can issue this role; the invitation tool refuses it by name.
    let (code, _) =
        host.web()
            .invites
            .issue(Role::Embedded, std::time::Duration::from_secs(60), false);
    let refused = http
        .post(format!("{}/v1/web/pair", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        refused.status(),
        403,
        "the TLS door must not mint the on-device session"
    );
    assert!(refused.headers().get("set-cookie").is_none());
    let tool = call(
        &http,
        &host,
        &owner_token(&host, &http).await,
        "create_share_invite",
        json!({"role": "embedded"}),
    )
    .await;
    assert!(
        tool.to_string().contains("role must be owner or guest"),
        "{tool}"
    );
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_browser_session_gets_the_two_step_while_bearer_tokens_keep_the_refusal() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let mut managed = config(share_dir.path());
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let http = client(share_dir.path());
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired = http
        .post(format!("{}/v1/web/pair", base(&host)))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"code": invite["code"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), 200);
    let cookie = paired
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let browser_call = |body: Value| {
        let http = http.clone();
        let url = format!("{}/v1/call", base(&host));
        let cookie = cookie.clone();
        let origin = base(&host);
        async move {
            http.post(url)
                .header("cookie", cookie)
                .header("x-burrata-request", "1")
                .header("origin", origin)
                .json(&body)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let arguments = json!({"id": "00000000-0000-0000-0000-000000000000"});
    let plain =
        browser_call(json!({"name": "delete_track_bookmark", "arguments": arguments})).await;
    assert!(
        plain.to_string().contains("CONFIRMATION_REQUIRED"),
        "an owner's browser session must be offered the two-step, not refused: {plain}"
    );
    let preview = browser_call(
        json!({"name": "delete_track_bookmark", "arguments": arguments, "dryRun": true}),
    )
    .await;
    // The preview itself runs the tool's dry run (this test host has manage disabled in the service); it must not be refused by policy.
    let text = preview.to_string();
    assert!(
        !text.contains("TOKEN_SCOPE_DENIED") && !text.contains("REMOTE_FORBIDDEN"),
        "the preview must pass the policy gate: {text}"
    );
    // A bearer manage token is unchanged: still the plain refusal.
    let token = owner_token(&host, &http).await;
    let refused = call(&http, &host, &token, "delete_track_bookmark", arguments).await;
    assert!(
        refused
            .to_string()
            .contains("remote deletions need an admin token"),
        "{refused}"
    );
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_embedded_server_answers_visibility_like_a_headless_one() {
    let source_dir = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let source = host_services(source_dir.path()).await;
    let mut options = config(share_dir.path());
    options.visible = Some(burrata_daemon::visibility::VisibleOn {
        tailscale: false,
        local_network: true,
    });
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), options)
        .await
        .unwrap();
    let status = host
        .visibility_status(
            Some(burrata_daemon::visibility::VisibleOn {
                tailscale: false,
                local_network: true,
            }),
            true,
        )
        .await;
    assert_eq!(status["visibleOn"]["localNetwork"], true);
    assert_eq!(status["visibleOn"]["tailscale"], false);
    assert_eq!(status["running"]["tailscale"], false);
    assert!(status["running"]["listening"]
        .as_array()
        .is_some_and(|l| !l.is_empty()));
    // The same shape a headless server returns.
    for key in ["guestHttp", "available", "canRestart", "port"] {
        assert!(status.get(key).is_some(), "{key}");
    }
    host.stop().await;
    source.shutdown().await;
}
