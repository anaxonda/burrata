//! The browser TLS chain on a real daemon: built-in CA, BYO certificate, the
//! pinned certificate staying the default, and the opt-in plain-HTTP gate.
//! Tailscale detection is disabled and no ACME endpoint is ever contacted.
use burrata_daemon::{ca, chain::ChainConfig, start, DaemonConfig, RunningDaemon};
use reqwest::Client;
use serde_json::Value;
use std::{net::SocketAddr, time::Duration};

async fn daemon(
    configure: impl FnOnce(&mut DaemonConfig, &std::path::Path),
) -> (tempfile::TempDir, RunningDaemon) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "127.0.0.1:0".parse().unwrap();
    // A non-loopback-looking consent without binding the LAN: tests listen on
    // the wildcard so the HTTPS listener exists.
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    config.tls_sans.push("share.example".into());
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    configure(&mut config, dir.path());
    let daemon = start(config).await.unwrap();
    (dir, daemon)
}

fn trusting(pem: &[u8], resolve: Option<(&str, SocketAddr)>) -> Client {
    let mut builder = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(pem).unwrap())
        .timeout(Duration::from_secs(20));
    if let Some((name, addr)) = resolve {
        builder = builder.resolve(name, addr);
    }
    builder.build().unwrap()
}

async fn setup_until(daemon: &RunningDaemon, state: &str) -> Value {
    let client = Client::new();
    for _ in 0..100 {
        let value: Value = client
            .get(format!("http://{}/v1/web/setup", daemon.addr))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if value["state"] == state {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("setup never reached {state}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_built_in_ca_serves_browsers_by_name_and_burrata_clients_keep_the_pinned_cert() {
    let (dir, daemon) = daemon(|_, _| {}).await;
    let setup = setup_until(&daemon, "needsTrust").await;
    assert_eq!(setup["kind"], "builtInCa");
    assert!(setup["message"].as_str().unwrap().contains("trust"));
    assert!(setup["trustSteps"].as_array().unwrap().len() >= 6);
    let names: Vec<&str> = setup["names"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n.as_str())
        .collect();
    assert!(names.contains(&"localhost"), "{names:?}");

    let port = daemon.network_addr.unwrap().port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let ca_pem = std::fs::read(ca::ca_cert_path(dir.path())).unwrap();
    // The CA download is public and is exactly the root file, never a key.
    let pinned_pem = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let download = trusting(&pinned_pem, None)
        .get(format!("https://127.0.0.1:{port}/v1/web/ca.crt"))
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), 200);
    assert_eq!(
        download.headers()["content-type"],
        "application/x-x509-ca-cert"
    );
    let body = download.bytes().await.unwrap();
    assert_eq!(body.as_ref(), ca_pem.as_slice());
    assert!(!String::from_utf8_lossy(&body).contains("PRIVATE KEY"));
    assert!(setup["caFingerprint"].as_str().unwrap().len() > 60);

    // A browser that trusts only the CA connects by name (SNI)...
    let by_name = trusting(&ca_pem, Some(("localhost", addr)))
        .get(format!("https://localhost:{port}/v1/web/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(by_name.status(), 200);
    // ...and a Burrata client pinning the self-signed cert is unaffected
    // (an IP has no SNI), while the CA alone does not vouch for that cert.
    let pinned = trusting(&pinned_pem, None)
        .get(format!("https://127.0.0.1:{port}/v1/web/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(pinned.status(), 200);
    assert!(trusting(&ca_pem, None)
        .get(format!("https://127.0.0.1:{port}/v1/web/status"))
        .send()
        .await
        .is_err());
    // The pinned fingerprint file is untouched by the chain.
    let fingerprint = burrata_daemon::tls::read_fingerprint(dir.path()).unwrap();
    assert_eq!(Some(fingerprint), daemon.tls_fingerprint.clone());
    // `tls status` reads the published result.
    let text = burrata_daemon::admin::run_tls_command(
        dir.path(),
        &["status".into()],
        &mut std::io::empty(),
    )
    .unwrap();
    assert!(text.contains("builtInCa") && text.contains("CA fingerprint"));
    assert!(daemon.plain_http_addr.is_none(), "plain HTTP is opt-in");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bring_your_own_certificate_is_served_for_its_names() {
    let scratch = tempfile::tempdir().unwrap();
    let root = ca::load_or_create(scratch.path()).unwrap();
    let issued = ca::issue_server_cert(&root, &["byo.example".to_owned()]).unwrap();
    let (cert, key) = (scratch.path().join("c.pem"), scratch.path().join("k.pem"));
    std::fs::write(&cert, &issued.chain_pem).unwrap();
    std::fs::write(&key, &issued.key_pem).unwrap();
    let (_dir, daemon) = daemon(|config, _| {
        config.chain.tls_cert = Some(cert.clone());
        config.chain.tls_key = Some(key.clone());
    })
    .await;
    let setup = setup_until(&daemon, "ready").await;
    assert_eq!(setup["kind"], "byo");
    assert!(setup["message"]
        .as_str()
        .unwrap()
        .starts_with("Ready: open https://byo.example"));
    let port = daemon.network_addr.unwrap().port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let response = trusting(root.cert_pem.as_bytes(), Some(("byo.example", addr)))
        .get(format!("https://byo.example:{port}/v1/web/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_public_setup_response_carries_no_provisioning_diagnostics() {
    let scratch = tempfile::tempdir().unwrap();
    let hidden = scratch.path().join("SECRETDIRMARK");
    std::fs::create_dir_all(&hidden).unwrap();
    let (cert, key) = (hidden.join("c.pem"), hidden.join("k.pem"));
    std::fs::write(&cert, "not a certificate").unwrap();
    std::fs::write(&key, "not a key").unwrap();
    let (_dir, daemon) = daemon(|config, _| {
        config.chain.tls_cert = Some(cert.clone());
        config.chain.tls_key = Some(key.clone());
    })
    .await;
    // The bad certificate falls back to the built-in CA.
    let setup = setup_until(&daemon, "needsTrust").await;
    let text = setup.to_string();
    assert!(!text.contains("SECRETDIRMARK"), "{text}");
    for attempt in setup["attempts"].as_array().unwrap() {
        assert!(attempt.get("detail").is_none(), "{attempt}");
    }
    // The trusted local view (status file / `tls status`) keeps the detail.
    assert!(daemon.web.setup()["attempts"][0].get("detail").is_some());
    daemon.shutdown().await;
}

#[tokio::test]
async fn invalid_chain_configuration_is_refused_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.chain.domain = Some("home.example.com".into());
    let error = start(config).await.err().expect("needs dnsProvider");
    assert!(error.contains("dnsProvider"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_http_exists_only_when_opted_in_and_warns() {
    let (_dir, daemon) = daemon(|config, _| {
        config.chain.allow_plain_http = true;
    })
    .await;
    let plain = daemon.plain_http_addr.expect("opt-in listener");
    assert!(daemon.web.urls().contains(&format!("http://{plain}")));
    assert!(
        plain.ip().is_loopback(),
        "cleartext must not listen on the LAN: {plain}"
    );
    let setup = setup_until(&daemon, "needsTrust").await;
    assert!(setup["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("unencrypted")));
    assert!(setup["plainHttpUrl"]
        .as_str()
        .unwrap()
        .starts_with("http://"));
    // Loopback peers are served. It is the same API with Secure-less cookies.
    let response = Client::new()
        .get(format!("http://127.0.0.1:{}/v1/web/status", plain.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let status: Value = response.json().await.unwrap();
    assert_eq!(status["secure"], false);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn listener_authorities_are_scoped_to_the_listener() {
    let (dir, daemon) = daemon(|config, _| config.chain.allow_plain_http = true).await;
    let client = trusting(
        &std::fs::read(dir.path().join("tls/cert.pem")).unwrap(),
        None,
    );
    for (scheme, addr) in [
        ("http", daemon.addr),
        ("http", daemon.plain_http_addr.unwrap()),
        ("https", daemon.network_addr.unwrap()),
    ] {
        let port = addr.port();
        let url = format!("{scheme}://127.0.0.1:{port}/v1/web/status");
        assert_eq!(client.get(&url).send().await.unwrap().status(), 200);
        for host in [format!("unknown.example:{port}"), "localhost:1".to_owned()] {
            assert_eq!(
                client
                    .get(&url)
                    .header("host", host)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                421
            );
        }
    }
    daemon.shutdown().await;
}
