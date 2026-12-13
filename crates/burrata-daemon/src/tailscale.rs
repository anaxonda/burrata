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
