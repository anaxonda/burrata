//! The two local values over the real wire: the window's opens the window's loopback routes and
//! nothing else, the tools' value opens the tool routes and not the window's.
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig},
    start, DaemonConfig, RunningDaemon,
};
use burrata_service::discovery::read_window;
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

async fn daemon(dir: &Path, window_access: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = window_access;
    start(config).await.unwrap()
}

/// What the window reads from the player's file.
struct Window {
    url: String,
    token: String,
}

fn window_of(data: &Path) -> Window {
    let (url, value) = read_window(data).expect("the window's value");
    Window {
        url,
        token: value.expose().to_owned(),
    }
}

async fn status(http: &Client, url: String, token: &str) -> u16 {
    http.post(url)
        .bearer_auth(token)
        .json(&json!({"name": "get_settings", "arguments": {}}))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn window_call(http: &Client, window: &Window, name: &str, arguments: Value) -> Value {
    http.post(format!("{}/v1/window/call", window.url))
        .bearer_auth(&window.token)
        .json(&json!({"name": name, "arguments": arguments}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_route_decides_what_the_one_local_value_may_do() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data, true).await;
    let window = window_of(&data);
    let http = Client::new();
    assert_eq!(window.token.len(), 64);

    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let mut config = EmbeddedConfig::new(share_dir.clone(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    let shared = start_embedded(daemon.service.ctx.clone(), daemon.bus.clone(), config)
        .await
        .unwrap();
    let pem = std::fs::read(share_dir.join("tls/cert.pem")).unwrap();
    let tls = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let network = format!("https://127.0.0.1:{}", shared.addr().port());
    let local = window.url.clone();
    assert_ne!(window.token, daemon.tokens.full);
    assert_ne!(window.token, daemon.tokens.read_only);

    // The window's value on tool routes, here and on the network.
    for (http, base) in [(&http, &local), (&tls, &network)] {
        for path in ["v1/call", "automation/call"] {
            let answer = status(http, format!("{base}/{path}"), &window.token).await;
            assert!(matches!(answer, 401 | 404), "{base}/{path}: {answer}");
        }
        for path in ["v1/tools", "v1/commands", "v1/events", "v1/tokens"] {
            let answer = http
                .get(format!("{base}/{path}"))
                .bearer_auth(&window.token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16();
            assert!(matches!(answer, 401 | 404), "{base}/{path}: {answer}");
        }
    }
    let route = status(&tls, format!("{network}/v1/window/call"), &window.token).await;
    assert!(matches!(route, 401 | 404 | 405), "{route}");

    // The tools' value, and every other, on the window's routes.
    let (_, paired) = daemon
        .devices
        .create("paired", burrata_daemon::tokens::Tier::Admin)
        .unwrap();
    for token in [
        daemon.tokens.full.as_str(),
        daemon.tokens.read_only.as_str(),
        paired.as_str(),
        "",
        &window.token[..63],
    ] {
        assert_eq!(
            status(&http, format!("{local}/v1/window/call"), token).await,
            401
        );
        for path in ["v1/window/tools", "v1/window/events"] {
            let answer = http
                .get(format!("{local}/{path}"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status(), 401, "{path}");
        }
    }
    // The right value, from a web page or through something that passes requests on.
    for (name, value) in [
        ("origin", window.url.as_str()),
        ("host", "rebound.example"),
        ("x-forwarded-for", "192.0.2.1"),
    ] {
        let reply = http
            .post(format!("{}/v1/window/call", window.url))
            .bearer_auth(&window.token)
            .header(name, value)
            .json(&json!({"name": "get_settings", "arguments": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 403, "{name}");
    }

    // Tools read `token` alone; the read-only file has no window value at all.
    let read_only = std::fs::read_to_string(data.join("automation-read.json")).unwrap();
    assert!(!read_only.contains(&window.token));

    // The window sees this computer's paths; the tools' value does not.
    let seen = window_call(&http, &window, "get_settings", json!({})).await;
    assert_eq!(seen["isError"], false, "{seen}");
    assert!(
        seen["structuredContent"]["result"]
            .get("playlistDirectories")
            .is_some(),
        "{seen}"
    );
    let other: Value = http
        .post(format!("{local}/v1/call"))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"name": "get_settings", "arguments": {}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        other["structuredContent"]["result"]
            .get("playlistDirectories")
            .is_none(),
        "{other}"
    );
    // The switches for assistants still hold for tools, and do not govern the owner.
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            burrata_daemon::service::PERMISSIONS_KEY,
            &json!({"read": true, "control": false, "manage": false}),
        )
        .unwrap();
    let create = json!({"name": "create_collection", "arguments": {"name": "Mine"}});
    let refused: Value = http
        .post(format!("{local}/v1/call"))
        .bearer_auth(&daemon.tokens.full)
        .json(&create)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        refused["structuredContent"]["error"]["code"], "PERMISSION_DENIED",
        "{refused}"
    );
    let allowed = window_call(&http, &window, "create_collection", json!({"name": "Mine"})).await;
    assert_eq!(allowed["isError"], false, "{allowed}");
    // Destructive tools still want their own preview and confirmation.
    let unconfirmed = window_call(&http, &window, "clear_playback_history", json!({})).await;
    assert_eq!(
        unconfirmed["structuredContent"]["error"]["code"], "CONFIRMATION_REQUIRED",
        "{unconfirmed}"
    );

    shared.stop().await;
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_start_has_new_values_and_no_window_routes_unless_asked() {
    let dir = tempfile::tempdir().unwrap();
    let first = daemon(dir.path(), true).await;
    let old = window_of(dir.path());
    let old_tools = first.tokens.full.clone();
    first.shutdown().await;
    assert!(read_window(dir.path()).is_none(), "removed on stop");
    let second = daemon(dir.path(), true).await;
    let new = window_of(dir.path());
    assert_ne!(old.token, new.token);
    assert_ne!(old_tools, second.tokens.full);
    let http = Client::new();
    assert_eq!(
        status(&http, format!("{}/v1/window/call", new.url), &old.token).await,
        401
    );
    second.shutdown().await;
    let headless = daemon(dir.path(), false).await;
    assert!(read_window(dir.path()).is_none());
    let route = status(
        &http,
        format!("http://{}/v1/window/call", headless.addr),
        &headless.tokens.full,
    )
    .await;
    assert!(matches!(route, 404 | 405), "{route}");
    headless.shutdown().await;
}

/// Every list of tools, and `get_capabilities`, leaves out what is the window's alone.
#[tokio::test(flavor = "multi_thread")]
async fn no_listing_shows_the_windows_own_tools() {
    let dir = tempfile::tempdir().unwrap();
    let running = daemon(dir.path(), true).await;
    let base = format!("http://{}", running.addr);
    let token = running.tokens.full.clone();
    let http = Client::new();
    let mut listings = Vec::new();
    for path in ["/v1/tools", "/v1/commands", "/automation/tools"] {
        let response = http
            .get(format!("{base}{path}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        listings.push((path, response.json::<Value>().await.unwrap()));
    }
    let capabilities = http
        .post(format!("{base}/automation/call"))
        .bearer_auth(&token)
        .json(&json!({"name": "get_capabilities", "arguments": {}}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    listings.push(("get_capabilities", capabilities));
    for (path, listing) in listings {
        let mut names = Vec::new();
        tool_names(&listing, &mut names);
        assert!(names.len() > 20, "{path}: {listing}");
        for name in names {
            assert!(
                !burrata_service::handlers::window_only(&name),
                "{path}: {name}"
            );
        }
    }
    running.shutdown().await;
}

fn tool_names(value: &Value, names: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(name) = map.get("name").and_then(Value::as_str) {
                names.push(name.to_owned());
            }
            map.values().for_each(|value| tool_names(value, names));
        }
        Value::Array(items) => items.iter().for_each(|value| tool_names(value, names)),
        _ => {}
    }
}

/// A player behind a window answers for sharing as the desktop app does: from the same file, with
/// the same shape, and with no listener until the switch is turned on and confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn a_windows_player_shares_as_the_app_does() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("network-share.json"),
        br#"{"enabled":false,"port":9123,"portChosen":true,"acknowledged":false}"#,
    )
    .unwrap();
    let running = daemon(dir.path(), true).await;
    let window = window_of(dir.path());
    let http = Client::new();
    let reply = window_call(&http, &window, "get_network_share", json!({})).await;
    let shown = &reply["structuredContent"]["result"];
    assert_eq!(shown["running"], false, "{reply}");
    assert_eq!(shown["enabled"], false, "{reply}");
    assert_eq!(shown["configuredPort"], 9123, "{reply}");
    assert_eq!(shown["portChosen"], true, "{reply}");
    let refused = window_call(
        &http,
        &window,
        "set_network_share",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(refused["isError"], true, "{refused}");
    let message = refused["structuredContent"]["error"]["message"].to_string();
    assert!(message.contains("needs your confirmation"), "{refused}");
    let off = window_call(&http, &window, "get_party", json!({})).await;
    let message = off["structuredContent"]["error"]["message"].to_string();
    assert!(message.contains("Share on network is off"), "{off}");
    let left = json!({"frontendPreferences": {"burrata.waveform-enabled.v1": true}});
    let closing = window_call(&http, &window, "window_closing", left).await;
    assert_eq!(
        closing["structuredContent"]["result"]["keepPlaying"], false,
        "{closing}"
    );
    running.shutdown().await;
}
