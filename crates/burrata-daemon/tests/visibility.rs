//! A server visible on two addresses serves the same HTTPS on both, and the guest page answers
//! on the local network address only.
use burrata_daemon::{start, visibility, DaemonConfig};
use std::net::SocketAddr;

#[tokio::test(flavor = "multi_thread")]
async fn one_server_listens_on_each_chosen_address_and_serves_the_guest_page_on_the_lan() {
    let Some(lan) = visibility::local_network_ip() else {
        eprintln!("no local network address on this machine; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    // Two addresses of this machine stand in for Tailscale and the local network.
    config.listen = SocketAddr::new(lan, 0);
    config.extra_listen = vec!["127.0.0.1:0".parse().unwrap()];
    config.guest_http = Some(SocketAddr::new(lan, 0));
    let daemon = start(config).await.unwrap();
    let primary = daemon.network_addr.unwrap();
    assert_eq!(primary.ip(), lan);
    let fingerprint = daemon.tls_fingerprint.clone().unwrap();

    // The same certificate answers on the extra address, on the same port.
    let pin = burrata_remote::Fingerprint::parse(&fingerprint).unwrap();
    let seen = tokio::task::spawn_blocking(move || {
        burrata_remote::pin::probe_fingerprint("127.0.0.1", primary.port())
    })
    .await
    .unwrap()
    .expect("the extra address serves TLS on the same port");
    assert_eq!(seen, pin);

    // The guest page: plain HTTP on the local network address, never beyond party scope.
    let guest = daemon.guest_http_addr.expect("guest page is listening");
    assert_eq!(guest.ip(), lan);
    assert_ne!(guest.port(), primary.port());
    let client = reqwest::Client::new();
    let status = client
        .get(format!("http://{guest}/v1/web/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), 200);
    // Owner pairing and tokens are refused on the plain port.
    let refused = client
        .post(format!("http://{guest}/v1/pair/device"))
        .json(&serde_json::json!({"code": "12345678", "name": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
    daemon.shutdown().await;
}
