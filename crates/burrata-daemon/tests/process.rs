//! The real binary: --help/--version, refusing a network listen, discovery
//! file, serving, and graceful shutdown on SIGTERM and SIGINT.
#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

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
    let info = burrata_daemon::version::server_info();
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        format!("burrata-daemon {} ({})", info.app_version, info.build_id)
    );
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

#[test]
fn owned_daemon_shuts_down_and_removes_discovery_when_stdin_closes() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = dir.path().join("credentials.enc");
    let mut child = daemon(&[
        "--data-dir",
        dir.path().to_str().unwrap(),
        "--listen",
        "127.0.0.1:0",
        "--no-speakers",
        "--shutdown-on-stdin-eof",
        "--secrets-file",
        secrets.to_str().unwrap(),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    let read_only_discovery = dir.path().join("automation-read.json");
    wait_for_file(&read_only_discovery, &mut child);
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("owned daemon did not stop on stdin EOF");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(exit.success(), "exit status {exit}");
    assert!(!dir.path().join("automation.json").exists());
    assert!(!read_only_discovery.exists());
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

/// A non-loopback `listen` in daemon.json is consent to serve the network:
/// HTTPS with a fresh certificate whose fingerprint is printed and available
/// through `burrata-daemon fingerprint`.
#[cfg(unix)]
#[test]
fn config_listen_serves_https_and_prints_the_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("daemon.json"),
        r#"{"listen":"0.0.0.0:0","remoteManage":false}"#,
    )
    .unwrap();
    let mut child = daemon(&["--no-playback", "--data-dir", dir.path().to_str().unwrap()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_file(&dir.path().join("automation.json"), &mut child);
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut printed = None;
    for line in lines.by_ref().take(8) {
        let line = line.unwrap();
        if let Some(fingerprint) = line.strip_prefix("SHA256:") {
            printed = Some(fingerprint.to_owned());
            break;
        }
    }
    let printed = printed.expect("fingerprint printed at startup");
    let shown = daemon(&["--data-dir", dir.path().to_str().unwrap(), "fingerprint"])
        .output()
        .unwrap();
    assert!(shown.status.success());
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).trim(),
        format!("SHA256:{printed}")
    );
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    assert!(child.wait().unwrap().success());
    // Without a certificate there is nothing to show.
    let empty = tempfile::tempdir().unwrap();
    assert!(
        !daemon(&["--data-dir", empty.path().to_str().unwrap(), "fingerprint"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sigterm_reaps_bundled_bgutils() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    // Exercise packaged asset discovery and real helper readiness without
    // connecting to a provider or requiring Node on the test machine.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let exe = root.join("burrata-daemon");
    fs::copy(env!("CARGO_BIN_EXE_burrata-daemon"), &exe).unwrap();
    let bg = root.join("youtube-support/bgutil");
    fs::create_dir_all(bg.join("server/build")).unwrap();
    fs::create_dir_all(bg.join("plugin")).unwrap();
    fs::create_dir(root.join("tools")).unwrap();
    for (name, body) in [
        ("node", "#!/bin/sh\nexec python3 \"$@\"\n"),
        // Successful extraction completes the lease, keeping BgUtils
        // warm. A non-URL avoids any external stream probe.
        ("yt-dlp", "#!/bin/sh\necho fixture\n"),
    ] {
        let path = root.join("tools").join(name);
        crate::test_script::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        bg.join("server/build/main.js"),
        r#"
from http.server import BaseHTTPRequestHandler, HTTPServer
import os, sys
class Ping(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"version":"2.0.2"}')
port = int(sys.argv[sys.argv.index('--port') + 1])
server = HTTPServer(('127.0.0.1', port), Ping)
with open('helper', 'w') as f:
    print(os.getpid(), os.getpgrp(), port, file=f)
server.serve_forever()
"#,
    )
    .unwrap();
    let data = root.join("data");
    // A concurrent test thread that forks while the copy above is still open for writing leaves the copied
    // binary briefly "busy" (ETXTBSY) in its child until that child execs: retry the spawn for a moment.
    let mut attempts = 0;
    let mut server = Server(loop {
        match Command::new(&exe)
            .current_dir(root)
            .args(["--no-playback", "--no-speakers", "--data-dir"])
            .arg(&data)
            .arg("--secrets-file")
            .arg(root.join("secrets.enc"))
            .spawn()
        {
            Ok(child) => break child,
            Err(error) if error.raw_os_error() == Some(26) && attempts < 40 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => panic!("cannot start the daemon: {error}"),
        }
    });
    let discovery = wait_for_file(&data.join("automation.json"), &mut server.0);
    let url = discovery["url"]
        .as_str()
        .unwrap()
        .trim_end_matches("/automation");
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap()
        .post(format!("{url}/v1/call"))
        .bearer_auth(discovery["token"].as_str().unwrap())
        .json(&serde_json::json!({"name":"diagnose_youtube_support","arguments":{}}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let info: Vec<u32> = fs::read_to_string(root.join("helper"))
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    let pid = info[0];
    assert_eq!(pid, info[1]);
    let addr = ("127.0.0.1", info[2] as u16);
    assert!(std::net::TcpStream::connect(addr).is_ok());
    assert!(Command::new("kill")
        .args(["-TERM", &server.0.id().to_string()])
        .status()
        .unwrap()
        .success());
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "daemon failed to shut down");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(server.0.wait().unwrap().success());
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(std::net::TcpStream::connect(addr).is_err());
}
