//! Tailscale detection and certificates (chain step b): `tailscale status
//! --json` for the machine's tailnet name, `tailscale cert` for a real,
//! publicly trusted certificate.
use async_trait::async_trait;
use serde_json::Value;
use std::{
    io::Read as _,
    net::IpAddr,
    path::Path,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleInfo {
    /// `host.tailnet.ts.net` (no trailing dot).
    pub dns_name: String,
    /// The tailnet has HTTPS certificates enabled for this machine.
    pub https_enabled: bool,
}

#[async_trait]
pub trait Tailscale: Send + Sync {
    /// `Some` only when Tailscale is running and this machine has a name.
    async fn status(&self) -> Option<TailscaleInfo>;
    async fn cert(&self, name: &str, cert_file: &Path, key_file: &Path) -> Result<(), String>;
}

/// Parse `tailscale status --json`.
pub fn parse_status(json: &str) -> Option<TailscaleInfo> {
    let value: Value = serde_json::from_str(json).ok()?;
    if value["BackendState"].as_str() != Some("Running") {
        return None;
    }
    let dns_name = value["Self"]["DNSName"]
        .as_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if dns_name.is_empty() {
        return None;
    }
    let https_enabled = value["CertDomains"].as_array().is_some_and(|domains| {
        domains
            .iter()
            .any(|d| d.as_str() == Some(dns_name.as_str()))
    });
    Some(TailscaleInfo {
        dns_name,
        https_enabled,
    })
}

/// Longest wait for an address that is only shown. With Tailscale running the answer takes
/// 10-40 ms; with its service not answering, the command retries for about two seconds.
const SHOW_LIMIT: Duration = Duration::from_millis(300);
/// Longest wait where a listener is opened on the address, so a slow answer still gets one.
const BIND_LIMIT: Duration = Duration::from_secs(5);

/// `tailscale ip -4`, bounded, remembering the last answer.
#[derive(Clone)]
struct IpProbe {
    program: std::ffi::OsString,
    last: Arc<Mutex<Option<IpAddr>>>,
    asking_late: Arc<AtomicBool>,
}

impl IpProbe {
    fn new(program: impl Into<std::ffi::OsString>) -> Self {
        Self {
            program: program.into(),
            last: Default::default(),
            asking_late: Default::default(),
        }
    }

    /// The command's answer (`Some(None)`: no Tailscale address), or `None` when it did not
    /// finish within `limit`; the child is then killed.
    fn ask(&self, limit: Duration) -> Option<Option<IpAddr>> {
        let spawned = std::process::Command::new(&self.program)
            .args(["ip", "-4"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else {
            return Some(self.remember(None));
        };
        let deadline = Instant::now() + limit;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        let mut text = String::new();
        if let Some(mut stdout) = child.stdout.take() {
            let _ = stdout.read_to_string(&mut text);
        }
        let ip = status
            .success()
            .then(|| text.lines().next()?.trim().parse().ok())
            .flatten();
        Some(self.remember(ip))
    }

    fn remember(&self, ip: Option<IpAddr>) -> Option<IpAddr> {
        *self.last.lock().unwrap_or_else(|lock| lock.into_inner()) = ip;
        ip
    }

    fn known(&self) -> Option<IpAddr> {
        *self.last.lock().unwrap_or_else(|lock| lock.into_inner())
    }

    /// Ask on a thread of its own with the long limit; one such question at a time.
    fn ask_later(&self) {
        if self.asking_late.swap(true, Ordering::SeqCst) {
            return;
        }
        let probe = self.clone();
        let started = std::thread::Builder::new()
            .name("tailscale-ip".into())
            .spawn(move || {
                probe.ask(BIND_LIMIT);
                probe.asking_late.store(false, Ordering::SeqCst);
            });
        if started.is_err() {
            self.asking_late.store(false, Ordering::SeqCst);
        }
    }

    /// The answer if it comes within `limit`; otherwise the last one, asking again later.
    fn show(&self, limit: Duration) -> Option<IpAddr> {
        self.ask(limit).unwrap_or_else(|| {
            self.ask_later();
            self.known()
        })
    }
}

fn own() -> &'static IpProbe {
    static OWN: OnceLock<IpProbe> = OnceLock::new();
    OWN.get_or_init(|| IpProbe::new("tailscale"))
}

/// This machine's Tailscale IPv4 address for showing it. Blocks at most 300 ms; a later
/// answer is picked up by the next call and by [`known_ipv4`].
pub fn own_ipv4() -> Option<IpAddr> {
    own().show(SHOW_LIMIT)
}

/// The address for opening a listener: waits up to 5 s, off the async threads.
pub async fn own_ipv4_to_bind() -> Option<IpAddr> {
    tokio::task::spawn_blocking(own_ipv4_to_bind_blocking)
        .await
        .ok()
        .flatten()
}

/// [`own_ipv4_to_bind`] for start-up code that has nothing else to do meanwhile.
pub fn own_ipv4_to_bind_blocking() -> Option<IpAddr> {
    own().ask(BIND_LIMIT).flatten()
}

/// The last answer, without asking.
pub fn known_ipv4() -> Option<IpAddr> {
    own().known()
}

/// Find the address without waiting for it.
pub fn find_ipv4_later() {
    own().ask_later();
}

/// Whether a caller on the tailnet is signed in to the same Tailscale account as this machine.
#[async_trait]
pub trait TailnetIdentity: Send + Sync {
    /// `Ok(login name)` when `peer` belongs to the same Tailscale user as this machine's own
    /// login; an error saying why not otherwise (tagged devices and shared-in nodes have no
    /// matching user).
    async fn same_user(&self, peer: std::net::IpAddr) -> Result<String, String>;
}

/// The user a `tailscale whois --json` answer names: `(id, login name)`.
pub fn parse_whois(json: &str) -> Option<(i64, String)> {
    let value: Value = serde_json::from_str(json).ok()?;
    let profile = value.get("UserProfile")?;
    let id = profile.get("ID")?.as_i64().filter(|id| *id > 0)?;
    let login = profile.get("LoginName")?.as_str()?.to_owned();
    Some((id, login))
}

/// This machine's own user id from `tailscale status --json`.
pub fn parse_self_user(json: &str) -> Option<i64> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("Self")?
        .get("UserID")?
        .as_i64()
        .filter(|id| *id > 0)
}

/// Compare the two answers.
pub fn same_user_of(whois: &str, status: &str) -> Result<String, String> {
    let (peer_id, login) = parse_whois(whois)
        .ok_or("that device is not signed in to a Tailscale user (a tagged or shared device)")?;
    let own = parse_self_user(status).ok_or("this server's own Tailscale user is unknown")?;
    if peer_id == own {
        Ok(login)
    } else {
        Err("that device is signed in to another Tailscale account".into())
    }
}

async fn tailscale_output(args: &[&str]) -> Option<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("tailscale")
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[async_trait]
impl TailnetIdentity for TailscaleCli {
    async fn same_user(&self, peer: std::net::IpAddr) -> Result<String, String> {
        let whois = tailscale_output(&["whois", "--json", &peer.to_string()])
            .await
            .ok_or("Tailscale did not identify that device")?;
        let status = tailscale_output(&["status", "--json"])
            .await
            .ok_or("Tailscale is not answering on this server")?;
        same_user_of(&whois, &status)
    }
}

/// Whether `ip` is an address on a tailnet (the CGNAT range, or Tailscale's IPv6 range).
pub fn is_tailnet_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]),
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// The real `tailscale` command line.
pub struct TailscaleCli;

#[async_trait]
impl Tailscale for TailscaleCli {
    async fn status(&self) -> Option<TailscaleInfo> {
        let output = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new("tailscale")
                .args(["status", "--json"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_status(std::str::from_utf8(&output.stdout).ok()?)
    }

    async fn cert(&self, name: &str, cert_file: &Path, key_file: &Path) -> Result<(), String> {
        let output = tokio::time::timeout(
            Duration::from_secs(60),
            tokio::process::Command::new("tailscale")
                .arg("cert")
                .arg("--cert-file")
                .arg(cert_file)
                .arg("--key-file")
                .arg(key_file)
                .arg(name)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| "`tailscale cert` timed out".to_owned())?
        .map_err(|error| format!("cannot run `tailscale cert`: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "`tailscale cert` failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_tailscale_user_passes_and_tagged_devices_never_do() {
        let status = r#"{"Self":{"UserID":42}}"#;
        let mine = r#"{"UserProfile":{"ID":42,"LoginName":"me@example.com"}}"#;
        let other = r#"{"UserProfile":{"ID":43,"LoginName":"you@example.com"}}"#;
        let tagged = r#"{"UserProfile":{"ID":0,"LoginName":"tagged-devices"}}"#;
        assert_eq!(same_user_of(mine, status).as_deref(), Ok("me@example.com"));
        assert!(same_user_of(other, status).is_err());
        assert!(same_user_of(tagged, status).is_err());
        assert!(same_user_of("{}", status).is_err());
        assert!(same_user_of(mine, r#"{"Self":{}}"#).is_err());
        assert!(is_tailnet_ip("100.74.67.100".parse().unwrap()));
        assert!(is_tailnet_ip("fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!is_tailnet_ip("192.168.1.2".parse().unwrap()));
        assert!(!is_tailnet_ip("100.63.0.1".parse().unwrap()));
    }

    /// A stand-in `tailscale` command with the given shell body.
    #[cfg(unix)]
    fn fake(dir: &Path, body: &str) -> IpProbe {
        use std::os::unix::fs::PermissionsExt as _;
        let program = dir.join("tailscale");
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        IpProbe::new(program)
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_command_is_killed_and_a_failing_one_means_no_address() {
        let dir = tempfile::tempdir().unwrap();
        let hangs = fake(dir.path(), "exec sleep 30");
        let started = Instant::now();
        assert_eq!(hangs.ask(Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(3));
        let fails = fake(dir.path(), "echo 100.64.0.9; exit 1");
        assert_eq!(fails.ask(BIND_LIMIT), Some(None));
        assert_eq!(
            IpProbe::new(dir.path().join("absent")).show(SHOW_LIMIT),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_late_answer_is_picked_up_without_another_wait() {
        let dir = tempfile::tempdir().unwrap();
        let slow = fake(dir.path(), "sleep 1; echo 100.64.0.7");
        assert_eq!(slow.show(Duration::from_millis(100)), None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while slow.known().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(slow.known(), Some("100.64.0.7".parse().unwrap()));
        // A later slow answer keeps showing what is already known.
        assert_eq!(slow.show(Duration::from_millis(100)), slow.known());
    }

    #[test]
    fn status_json_needs_a_running_backend_and_a_name() {
        let running = r#"{"BackendState":"Running","Self":{"DNSName":"Nas.tail1234.ts.net."},"CertDomains":["nas.tail1234.ts.net"]}"#;
        assert_eq!(
            parse_status(running),
            Some(TailscaleInfo {
                dns_name: "nas.tail1234.ts.net".into(),
                https_enabled: true
            })
        );
        let no_https =
            r#"{"BackendState":"Running","Self":{"DNSName":"nas.t.ts.net."},"CertDomains":null}"#;
        assert!(!parse_status(no_https).unwrap().https_enabled);
        assert_eq!(
            parse_status(r#"{"BackendState":"Stopped","Self":{"DNSName":"a."}}"#),
            None
        );
        assert_eq!(
            parse_status(r#"{"BackendState":"Running","Self":{"DNSName":""}}"#),
            None
        );
        assert_eq!(parse_status("not json"), None);
    }
}
