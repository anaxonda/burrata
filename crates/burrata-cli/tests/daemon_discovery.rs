//! The CLI works against the daemon's discovery files: `--data-dir` points at
//! the daemon's data directory, `automation.json` carries the full token and
//! `automation-read.json` the read-only one.
use burrata_core::models::Track;
use burrata_daemon::{start, DaemonConfig};
use std::process::{Command, Output};

fn cli(data_dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_burrata-cli"))
        .arg("--data-dir")
        .arg(data_dir)
        .args(args)
        .env_remove("BURRATA_DATA_DIR")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn cli_reports_build_version_without_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let expected = format!(
        "burrata-cli {} ({})",
        env!("BURRATA_APP_VERSION"),
        env!("BURRATA_BUILD_ID")
    );
    for args in [&["--version"][..], &["--url", "invalid", "-V"]] {
        let output = cli(dir.path(), args);
        assert!(output.status.success());
        assert_eq!(stdout(&output).trim_end(), expected);
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn cli_refuses_playback_mutations_in_read_only_mode_before_discovery() {
    let dir = tempfile::tempdir().unwrap();
    for command in [
        &["play", "local:track"][..],
        &["pause-after"],
        &["pause-after", "entry-2"],
        &["pause-after", "--clear"],
        &["play", "--playlist", "p1"],
        &["play", "--query", "Song"],
        &["next"],
        &["prev"],
        &["call", "playback_command"],
        &["queue", "add", "local:track"],
        &["queue", "next", "local:track"],
    ] {
        let mut args = vec!["--read-only", "--format", "json"];
        args.extend_from_slice(command);
        let output = cli(dir.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{command:?}");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["error"]["code"], "USAGE");
        assert!(json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--read-only"));
    }
}

#[test]
fn cli_refuses_privileged_queries_and_new_work_caches_before_discovery() {
    let dir = tempfile::tempdir().unwrap();
    for command in [
        &["server", "guests"][..],
        &["server", "party"],
        &["sync"],
        &["sync", "status"],
        &["lyrics", "export"],
        &["lyrics", "export", "--mode", "lrc"],
        &["call", "list_composer_works"],
        &["call", "get_catalog_work"],
        &["call", "list_work_recordings"],
    ] {
        let mut args = vec!["--read-only", "--format", "json"];
        args.extend_from_slice(command);
        let output = cli(dir.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{command:?}");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["error"]["code"], "USAGE");
        assert!(json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--read-only"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_talks_to_the_daemon_through_its_discovery_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .save_track(&Track {
            id: "local:cli-1".into(),
            provider: "local".into(),
            provider_id: "cli-1".into(),
            source_url: "https://example.test/cli-1".into(),
            title: "Cli Song".into(),
            artist: "Cli Artist".into(),
            duration_seconds: Some(120.0),
            ..Default::default()
        })
        .unwrap();
    let path = dir.path().to_path_buf();
    let results = tokio::task::spawn_blocking(move || {
        // An audio-disabled daemon still recognizes both skip requests.
        for shortcut in ["next", "prev"] {
            let output = cli(&path, &["--format", "json", shortcut]);
            assert_eq!(output.status.code(), Some(4));
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(result["error"]["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("UNSUPPORTED:")));
        }

        // The attached terminal gets EOF and must leave this daemon running.
        let terminal = cli(&path, &["tui", "--line"]);
        assert!(terminal.status.success(), "{terminal:?}");
        assert!(stdout(&terminal).contains("Read-only"));
        (
            cli(&path, &["tools"]),
            cli(&path, &["--raw", "call", "library_stats"]),
            cli(&path, &["--read-only", "--raw", "call", "library_stats"]),
            cli(&path, &["status"]),
            cli(&path, &["library", "Cli Song"]),
            cli(&path, &["--read-only", "playlist", "x", "remove", "y"]),
            cli(
                &path,
                &["call", "navigate_ui", "--json", "{\"route\":\"library\"}"],
            ),
        )
    })
    .await
    .unwrap();
    let (tools, stats, read_stats, status, library, refused, ui) = results;
    assert!(
        tools.status.success(),
        "{}",
        String::from_utf8_lossy(&tools.stderr)
    );
    assert!(stdout(&tools).contains("library_stats"));
    assert!(!stdout(&tools).contains("navigate_ui"));
    assert!(
        stats.status.success(),
        "{}",
        String::from_utf8_lossy(&stats.stderr)
    );
    assert!(
        stdout(&stats).contains("\"tracks\":1"),
        "{}",
        stdout(&stats)
    );
    assert!(
        read_stats.status.success(),
        "{}",
        String::from_utf8_lossy(&read_stats.stderr)
    );
    assert!(stdout(&read_stats).contains("\"tracks\":1"));
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(
        library.status.success(),
        "{}",
        String::from_utf8_lossy(&library.stderr)
    );
    assert!(
        stdout(&library).contains("Cli Song"),
        "{}",
        stdout(&library)
    );
    assert_eq!(
        refused.status.code(),
        Some(2),
        "read-only refuses mutations"
    );
    assert_eq!(ui.status.code(), Some(4), "UI tool is a tool error");
    assert!(
        String::from_utf8_lossy(&ui.stderr).contains("UNSUPPORTED"),
        "{}",
        String::from_utf8_lossy(&ui.stderr)
    );

    daemon.shutdown().await;
    let path = dir.path().to_path_buf();
    let gone = tokio::task::spawn_blocking(move || cli(&path, &["tools"]))
        .await
        .unwrap();
    assert_eq!(
        gone.status.code(),
        Some(3),
        "discovery removed: not running"
    );
}
