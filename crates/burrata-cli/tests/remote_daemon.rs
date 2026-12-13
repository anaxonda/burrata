//! `--url https://... --token-file --fingerprint`: the CLI reaches a network
//! daemon over TLS pinned to its certificate fingerprint, and refuses a
//! mismatching certificate, a missing pin and plain http to a remote host.
use burrata_daemon::{start, tokens::Tier, DaemonConfig};
use std::process::{Command, Output};

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_burrata-cli"))
        .args(args)
        .env_remove("BURRATA_DATA_DIR")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_pins_the_daemon_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    let daemon = start(config).await.unwrap();
    let url = format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port());
    let fingerprint = format!("SHA256:{}", daemon.tls_fingerprint.clone().unwrap());
    let (_, token) = daemon.devices.create("cli-test", Tier::Control).unwrap();
    let token_file = dir.path().join("cli.token");
    std::fs::write(&token_file, format!("{token}\n")).unwrap();
    let token_file = token_file.to_str().unwrap().to_owned();
    let wrong = format!("SHA256:{}", ["00"; 32].join(":"));

    let results = tokio::task::spawn_blocking(move || {
        let run = |fp: Option<&str>, extra: &[&str]| {
            let mut args = vec!["--url", url.as_str(), "--token-file", token_file.as_str()];
            if let Some(fp) = fp {
                args.extend(["--fingerprint", fp]);
            }
            args.extend_from_slice(extra);
            cli(&args)
        };
        (
            run(Some(&fingerprint), &["tools"]),
            run(Some(&fingerprint), &["--raw", "call", "library_stats"]),
            run(Some(&fingerprint), &["call", "get_capabilities"]),
            run(Some(&wrong), &["tools"]),
            run(None, &["tools"]),
            cli(&[
                "--url",
                "http://10.9.9.9:1/automation",
                "--token-file",
                token_file.as_str(),
                "tools",
            ]),
        )
    })
    .await
    .unwrap();
    let (tools, stats, capabilities, mismatch, unpinned, plain) = results;
    assert!(tools.status.success(), "{}", text(&tools.stderr));
    assert!(text(&tools.stdout).contains("library_stats"));
    assert!(stats.status.success(), "{}", text(&stats.stderr));
    assert!(text(&stats.stdout).contains("tracks"));
    assert!(capabilities.status.success());
    assert!(text(&capabilities.stdout).contains("credentialScope"));
    // Wrong pin: exit 3 (unreachable), nothing printed, token not leaked.
    assert_eq!(
        mismatch.status.code(),
        Some(3),
        "{}",
        text(&mismatch.stderr)
    );
    assert!(text(&mismatch.stderr).contains("--fingerprint"));
    assert!(text(&mismatch.stdout).is_empty());
    assert!(!text(&mismatch.stderr).contains("brt_"));
    // No pin / remote plain http: usage errors (exit 2).
    assert_eq!(unpinned.status.code(), Some(2));
    assert!(text(&unpinned.stderr).contains("--fingerprint"));
    assert_eq!(plain.status.code(), Some(2));
    daemon.shutdown().await;
}
