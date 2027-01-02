//! Which routes a player behind a window serves on this computer, and to whom, pinned in
//! `fixtures/window_routes.txt`. The routes asked about are every one written in the player's
//! and the service's sources, so a new one shows up as a new line. Renew with
//! `UPDATE_WINDOW_ROUTES=1` and review what became reachable.
#![cfg(target_os = "linux")]
use burrata_daemon::{start, tokens::Tier, DaemonConfig};
use burrata_service::discovery::read_window;
use reqwest::{Client, Method};
use serde_json::json;
use std::{collections::BTreeSet, fmt::Write as _, path::Path, time::Duration};

fn routes(folder: &Path, found: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            routes(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            // Test modules come last and hold made-up servers.
            let source = source.split("\n#[cfg(test)]\nmod ").next().unwrap();
            for after in source.split(".route(").skip(1) {
                let after = after.trim_start();
                if let Some(route) = after
                    .strip_prefix('"')
                    .and_then(|rest| rest.split('"').next())
                {
                    found.insert(route.to_owned());
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_route_keeps_its_callers() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = BTreeSet::new();
    routes(&crates.join("burrata-daemon/src"), &mut found);
    routes(&crates.join("burrata-service/src"), &mut found);

    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = true;
    config.quit_on_request = true;
    let daemon = start(config).await.unwrap();
    let base = format!("http://{}", daemon.addr);
    let (_, window) = read_window(dir.path()).expect("the window's value");
    let (_, device) = daemon.devices.create("made-up phone", Tier::Admin).unwrap();
    // The window last: its value is the one that may end the player.
    let callers = [
        ("nobody", None),
        ("automation", Some(daemon.tokens.full.clone())),
        ("automation-read", Some(daemon.tokens.read_only.clone())),
        ("device-admin", Some(device)),
        ("window", Some(window.expose().to_owned())),
    ];
    let http = Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let mut table = String::from("# x: answered, .: refused or not served. Columns:\n");
    for (name, _) in &callers {
        writeln!(table, "#   {name}").unwrap();
    }
    for route in &found {
        let path: String = route
            .split('/')
            .map(|part| if part.starts_with('{') { "x" } else { part })
            .collect::<Vec<_>>()
            .join("/");
        let mut row = String::new();
        for (_, token) in &callers {
            let mut answered = false;
            for method in [Method::GET, Method::POST, Method::DELETE] {
                let mut request = http.request(method.clone(), format!("{base}{path}"));
                if method == Method::POST {
                    request = request.json(&json!({}));
                }
                if let Some(token) = token {
                    request = request.bearer_auth(token);
                }
                let status = request.send().await.unwrap().status().as_u16();
                answered |= !matches!(status, 401 | 403 | 404 | 405);
            }
            row.push(if answered { 'x' } else { '.' });
        }
        writeln!(table, "{row} {route}").unwrap();
    }

    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/window_routes.txt");
    if std::env::var_os("UPDATE_WINDOW_ROUTES").is_some() {
        std::fs::write(&golden, &table).unwrap();
    }
    let expected = std::fs::read_to_string(&golden).unwrap_or_default();
    assert!(
        table == expected,
        "routes differ from {}:\n{table}",
        golden.display()
    );
    daemon.shutdown().await;
}
