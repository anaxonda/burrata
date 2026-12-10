//! The real binary: --help/--version, refusing a network listen, discovery
//! file, serving, and graceful shutdown on SIGTERM and SIGINT.
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn daemon(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_burrata-daemon"));
    command.args(args).stdin(Stdio::null());
    command
}

#[test]
fn help_and_version() {
    let help = daemon(&["--help"]).output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    for flag in ["--listen", "--data-dir", "--allow-network", "--no-playback"] {
        assert!(text.contains(flag), "{flag} documented");
    }
    let version = daemon(&["--version"]).output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("burrata-daemon "));
    let bad = daemon(&["--bogus"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn refuses_a_network_listen_without_allow_network() {
    let dir = tempfile::tempdir().unwrap();
    let out = daemon(&[
        "--no-playback",
        "--data-dir",
        dir.path().to_str().unwrap(),
        "--listen",
        "0.0.0.0:0",
    ])
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--allow-network"));
    assert!(!dir.path().join("automation.json").exists());
}

fn wait_for_file(path: &std::path::Path, child: &mut Child) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(value) = serde_json::from_slice(&bytes) {
                return value;
            }
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("daemon exited early: {status}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no discovery file");
}

#[cfg(unix)]
fn signal_and_wait(signal: &str) {
    let dir = tempfile::tempdir().unwrap();
    let mut child = daemon(&["--no-playback", "--data-dir", dir.path().to_str().unwrap()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let discovery = wait_for_file(&dir.path().join("automation.json"), &mut child);
    // Serve one real request with the token from the file.
    let url = discovery["url"].as_str().unwrap().to_owned();
    let host = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let token = discovery["token"].as_str().unwrap();
    let mut stream = std::net::TcpStream::connect(&host).unwrap();
    use std::io::{Read, Write};
    write!(
        stream,
        "GET /automation/tools HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("library_stats"));

    let status = Command::new("kill")
        .args([&format!("-{signal}"), &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not stop on SIG{signal}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(exit.success(), "exit status {exit}");
    let mut log = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut log)
        .ok();
    assert!(
        !dir.path().join("automation.json").exists(),
        "discovery file removed"
    );
    assert!(!dir.path().join("automation-read.json").exists());
}

#[cfg(unix)]
#[test]
fn sigterm_stops_gracefully() {
    signal_and_wait("TERM");
}

#[cfg(unix)]
#[test]
fn sigint_stops_gracefully() {
    signal_and_wait("INT");
}
