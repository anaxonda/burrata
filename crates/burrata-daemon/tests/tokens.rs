//! Device tokens: the `token` subcommands (daemon stopped and running), the
//! loopback `/v1/tokens` routes and their authentication.
use burrata_daemon::{admin::run_token_command, start, tokens::Tier, DaemonConfig};
use std::process::{Command, Stdio};

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

fn token_from(output: &str) -> String {
    output
        .lines()
        .find_map(|line| line.strip_prefix("token (shown once): "))
        .expect("token line")
        .to_owned()
}

#[test]
fn token_commands_work_with_the_daemon_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let created = run_token_command(
        dir.path(),
        &args(&["create", "--tier", "control", "--name", "phone"]),
    )
    .unwrap();
    let token = token_from(&created);
    assert!(token.starts_with("brt_"));
    let listed = run_token_command(dir.path(), &args(&["list"])).unwrap();
    assert!(
        listed.contains("phone") && listed.contains("Playback") && listed.contains("never used")
    );
    assert!(!listed.contains(&token));
    // Bad input.
    assert!(run_token_command(
        dir.path(),
        &args(&["create", "--tier", "root", "--name", "x"])
    )
    .is_err());
    assert!(run_token_command(dir.path(), &args(&["create", "--tier", "read"])).is_err());
    assert!(run_token_command(
        dir.path(),
        &args(&["create", "--tier", "read", "--name", "Phone"])
    )
    .is_err());
    assert!(run_token_command(dir.path(), &args(&["bogus"])).is_err());
    // --out writes the token 0600 and keeps it off stdout.
    let out = dir.path().join("tv.token");
    let created = run_token_command(
        dir.path(),
        &args(&[
            "create",
            "--tier",
            "read",
            "--name",
            "tv",
            "--out",
            out.to_str().unwrap(),
        ]),
    )
    .unwrap();
    assert!(!created.contains("brt_"));
    assert!(std::fs::read_to_string(&out)
        .unwrap()
        .trim()
        .starts_with("brt_"));
    let revoked = run_token_command(dir.path(), &args(&["revoke", "tv"])).unwrap();
    assert!(revoked.starts_with("revoked "));
    assert!(run_token_command(dir.path(), &args(&["revoke", "tv"])).is_err());
}

#[test]
fn the_binary_mints_lists_and_revokes() {
    let dir = tempfile::tempdir().unwrap();
    let run = |extra: &[&str]| {
        let mut all = vec!["--data-dir", dir.path().to_str().unwrap(), "token"];
        all.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_burrata-daemon"))
            .args(all)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let created = run(&["create", "--tier", "admin", "--name", "laptop", "--json"]);
    assert!(created.status.success());
    let value: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(value["info"]["tier"], "admin");
    assert!(value["token"].as_str().unwrap().starts_with("brt_"));
    let list = run(&["list", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(value["tokens"][0]["name"], "laptop");
    assert!(!String::from_utf8_lossy(&list.stdout).contains("brt_"));
    assert!(run(&["revoke", "laptop"]).status.success());
    assert!(!run(&["revoke", "laptop"]).status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_daemon_is_the_only_writer() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let data_dir = dir.path().to_path_buf();
    let run = move |parts: Vec<String>| {
        let data_dir = data_dir.clone();
        tokio::task::spawn_blocking(move || run_token_command(&data_dir, &parts))
    };
    let created = run(args(&["create", "--tier", "manage", "--name", "tablet"]))
        .await
        .unwrap()
        .unwrap();
    let token = token_from(&created);
    // Live immediately in the daemon, without a restart.
    let device = daemon
        .devices
        .authenticate(&token)
        .expect("minted token works");
    assert_eq!(
        (device.name.as_str(), device.tier),
        ("tablet", Tier::Manage)
    );
    let listed = run(args(&["list"])).await.unwrap().unwrap();
    assert!(listed.contains("tablet") && listed.contains("Allow all except deletion"));
    // Revoke through the daemon takes effect at once.
    run(args(&["revoke", &device.id])).await.unwrap().unwrap();
    assert!(daemon.devices.authenticate(&token).is_none());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn token_routes_need_the_full_loopback_token() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let client = reqwest::Client::new();
    let url = format!("http://{}/v1/tokens", daemon.addr);
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    let read = client
        .get(&url)
        .bearer_auth(&daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    assert_eq!(read.status(), 403);
    let (_, minted) = daemon.devices.create("watch", Tier::Read).unwrap();
    // A minted device token is not a discovery token either.
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&minted)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let ok = client
        .get(&url)
        .bearer_auth(&daemon.tokens.full)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let body: serde_json::Value = ok.json().await.unwrap();
    assert_eq!(body["tokens"][0]["name"], "watch");
    assert!(!body.to_string().contains(&minted));
    let bad = client
        .post(&url)
        .bearer_auth(&daemon.tokens.full)
        .json(&serde_json::json!({"name":"x","tier":"root"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    daemon.shutdown().await;
}

#[test]
fn a_briefly_held_lock_without_a_discovery_file_is_waited_out() {
    // A forked child (or a daemon mid-start/stop) can keep the lock a moment
    // while no discovery file exists; the command must wait, not fail.
    let dir = tempfile::tempdir().unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.path().join("daemon.lock"))
        .unwrap();
    lock.lock().unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(lock);
    });
    let listed = run_token_command(dir.path(), &args(&["list"])).unwrap();
    releaser.join().unwrap();
    assert!(!listed.contains("brt_"));
}
