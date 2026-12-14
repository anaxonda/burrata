//! Tailscale detection and certificates (chain step b): `tailscale status
//! --json` for the machine's tailnet name, `tailscale cert` for a real,
//! publicly trusted certificate.
use async_trait::async_trait;
use serde_json::Value;
use std::{path::Path, time::Duration};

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

/// This machine's Tailscale IPv4 address (`tailscale ip -4`), when Tailscale runs.
pub fn own_ipv4() -> Option<std::net::IpAddr> {
    let output = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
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
