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
    let mut config = DaemonConfig::new(dir.to_path_buf());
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
    let (added, reply) = guest
        .call(&cookie, "party_add_to_queue", json!({"trackId": ids[0]}))
        .await;
    assert_eq!(added, 200, "{reply}");
    result(&reply);
    // "Up next" counts what is still to come.
    let (_, state) = guest.call(&cookie, "get_party_state", json!({})).await;
    assert_eq!(result(&state)["queueTotal"], 1, "{state}");

    // What the guest may not do: owner tools are refused by the party gate.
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
    let source = host_services(source_dir.path()).await;
    let id = seed(&source, source_dir.path(), "guestsong", false);
    let mut options = config(share_dir.path());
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
