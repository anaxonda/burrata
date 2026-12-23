//! The browser TLS chain. The daemon picks, in order of preference:
//!
//! 0. bring-your-own certificate (`tlsCert`/`tlsKey`, explicit, so it wins),
//! 1. an own domain (`domain` + DNS API token): ACME DNS-01,
//! 2. Tailscale (`tailscale cert`),
//! 3. the built-in Burrata CA (needs a one-time "Trust this server" step),
//!
//! trying the next candidate when one fails, and reports the result in
//! `tls/status.json` (read by `burrata-daemon tls status`) and
//! `/v1/web/setup`. Plain HTTP on the LAN is a separate, opt-in listener
//! (`allowPlainHttp`).
//!
//! The pinned self-signed certificate used by Burrata clients is untouched:
//! the chain certificate is only served to browsers that name one of its
//! hostnames (see [`crate::tls::TlsIdentity::install_chain`]).
use crate::{
    acme::{self, AcmeIssuer, AcmeRequest},
    ca,
    dns::{self, DnsProvider},
    secrets,
    tailscale::{Tailscale, TailscaleInfo},
    tls::TlsIdentity,
};
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::Serialize;
use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const STATUS_FILE: &str = "status.json";
const CHAIN_DIR: &str = "chain";
const RENEW_BEFORE_SECS: i64 = 30 * 86400;
const RECHECK: Duration = Duration::from_secs(6 * 3600);
const RETRY: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Default)]
pub struct ChainConfig {
    pub domain: Option<String>,
    pub dns_provider: Option<String>,
    pub dns_zone_id: Option<String>,
    /// DNS API endpoint override (tests).
    pub dns_api_url: Option<String>,
    pub acme_staging: bool,
    pub acme_directory: Option<String>,
    pub acme_email: Option<String>,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub allow_plain_http: bool,
    pub plain_http_port: Option<u16>,
    /// Skip Tailscale detection (default false).
    pub disable_tailscale: bool,
}

fn valid_hostname(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl ChainConfig {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(domain) = &self.domain {
            if !valid_hostname(domain) {
                return Err(format!(
                    "domain {domain:?} in daemon.json is not a valid host name like home.example.com"
                ));
            }
            match self.dns_provider.as_deref() {
                None => {
                    return Err(
                        "domain needs dnsProvider in daemon.json (supported: cloudflare)".into(),
                    )
                }
                Some(name) if !dns::PROVIDERS.contains(&name) => {
                    return Err(format!(
                        "unknown dnsProvider {name:?} (supported: {})",
                        dns::PROVIDERS.join(", ")
                    ))
                }
                Some(_) => {}
            }
        } else if self.dns_provider.is_some() {
            return Err("dnsProvider is set without a domain".into());
        }
        if self.tls_cert.is_some() != self.tls_key.is_some() {
            return Err("tlsCert and tlsKey must be set together".into());
        }
        if let Some(url) = &self.acme_directory {
            if !url.starts_with("https://") {
                return Err("acmeDirectory must be an https:// URL".into());
            }
        }
        if let Some(email) = &self.acme_email {
            if !email.contains('@') || email.contains(char::is_whitespace) {
                return Err("acmeEmail is not an email address".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Byo,
    OwnDomain,
    Tailscale,
    BuiltInCa,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Byo => "your own certificate",
            Kind::OwnDomain => "Let's Encrypt for your domain",
            Kind::Tailscale => "Tailscale certificate",
            Kind::BuiltInCa => "the built-in Burrata CA",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub kind: Kind,
    /// The domain or tailnet name this candidate serves.
    pub name: Option<String>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub candidates: Vec<Candidate>,
    /// Why a configured or detected option is not a candidate.
    pub skipped: Vec<String>,
}

/// The pure chain selection: which candidates apply, in preference order.
pub fn plan(config: &ChainConfig, has_dns_token: bool, tailscale: Option<&TailscaleInfo>) -> Plan {
    let mut plan = Plan::default();
    if config.tls_cert.is_some() && config.tls_key.is_some() {
        plan.candidates.push(Candidate {
            kind: Kind::Byo,
            name: None,
        });
    }
    match (&config.domain, has_dns_token) {
        (Some(domain), true) => plan.candidates.push(Candidate {
            kind: Kind::OwnDomain,
            name: Some(domain.clone()),
        }),
        (Some(domain), false) => plan.skipped.push(format!(
            "domain {domain} is configured but no DNS API token is stored (run `burrata-daemon tls set-dns-token`)"
        )),
        _ => {}
    }
    if !config.disable_tailscale {
        match tailscale {
            Some(info) if info.https_enabled => plan.candidates.push(Candidate {
                kind: Kind::Tailscale,
                name: Some(info.dns_name.clone()),
            }),
            Some(info) => plan.skipped.push(format!(
                "Tailscale is running ({}) but HTTPS certificates are not enabled for the tailnet (admin console > DNS > HTTPS Certificates)",
                info.dns_name
            )),
            None => {}
        }
    }
    plan.candidates.push(Candidate {
        kind: Kind::BuiltInCa,
        name: None,
    });
    plan
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct CertInfo {
    /// DNS names and IP addresses in the subject alternative names.
    pub names: Vec<String>,
    pub not_after: i64,
}

pub fn cert_info(chain_pem: &str) -> Result<CertInfo, String> {
    use x509_parser::prelude::*;
    let leaf = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
        .next()
        .ok_or("no certificate in the PEM data")?
        .map_err(|error| format!("invalid certificate PEM: {error}"))?;
    let (_, cert) = X509Certificate::from_der(leaf.as_ref())
        .map_err(|e| format!("invalid certificate: {e}"))?;
    let mut names = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for name in &san.value.general_names {
            match name {
                GeneralName::DNSName(dns) => names.push(dns.to_ascii_lowercase()),
                GeneralName::IPAddress(ip) => match ip.len() {
                    4 => names.push(IpAddr::from([ip[0], ip[1], ip[2], ip[3]]).to_string()),
                    16 => {
                        let mut octets = [0u8; 16];
                        octets.copy_from_slice(ip);
                        names.push(IpAddr::from(octets).to_string());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(CertInfo {
        names,
        not_after: cert.validity().not_after.timestamp(),
    })
}

pub fn needs_renewal(not_after: i64, now: i64) -> bool {
    not_after - now < RENEW_BEFORE_SECS
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub kind: Kind,
    pub ok: bool,
    pub detail: String,
}

pub struct Provisioned {
    pub kind: Kind,
    pub names: Vec<String>,
    pub chain_pem: String,
    pub key_pem: String,
    pub not_after: i64,
    pub ca_fingerprint: Option<String>,
}

pub struct Env {
    pub data_dir: PathBuf,
    pub tailscale: Arc<dyn Tailscale>,
    pub acme: Arc<dyn AcmeIssuer>,
    pub dns: Option<Arc<dyn DnsProvider>>,
    /// Names for the built-in CA's server certificate.
    pub sans: Vec<String>,
    /// Pause between publishing the DNS challenge and asking the CA.
    pub propagation: Duration,
}

fn chain_dir(data_dir: &Path, kind: &str) -> PathBuf {
    data_dir
        .join(crate::tls::TLS_DIR)
        .join(CHAIN_DIR)
        .join(kind)
}

fn load_stored(dir: &Path) -> Option<(String, String)> {
    Some((
        std::fs::read_to_string(dir.join("fullchain.pem")).ok()?,
        std::fs::read_to_string(dir.join("key.pem")).ok()?,
    ))
}

fn store(dir: &Path, chain_pem: &str, key_pem: &str) -> Result<(), String> {
    // Key first, like the server certificate.
    secrets::write_owner_only(dir, "key.pem", key_pem.as_bytes())?;
    secrets::write_owner_only(dir, "fullchain.pem", chain_pem.as_bytes())
}

fn finish(
    kind: Kind,
    chain_pem: String,
    key_pem: String,
    ca_fingerprint: Option<String>,
) -> Result<Provisioned, String> {
    let info = cert_info(&chain_pem)?;
    Ok(Provisioned {
        kind,
        names: info.names,
        chain_pem,
        key_pem,
        not_after: info.not_after,
        ca_fingerprint,
    })
}

async fn provision_one(
    env: &Env,
    config: &ChainConfig,
    candidate: &Candidate,
    now: i64,
) -> Result<Provisioned, String> {
    match candidate.kind {
        Kind::Byo => {
            let (cert, key) = config
                .tls_cert
                .as_ref()
                .zip(config.tls_key.as_ref())
                .ok_or("no certificate paths")?;
            let chain = std::fs::read_to_string(cert)
                .map_err(|e| format!("cannot read tlsCert {}: {e}", cert.display()))?;
            let key =
                std::fs::read_to_string(key).map_err(|e| format!("cannot read tlsKey: {e}"))?;
            let provisioned = finish(Kind::Byo, chain, key, None)?;
            if provisioned.not_after < now {
                return Err("the certificate has expired".into());
            }
            Ok(provisioned)
        }
        Kind::OwnDomain => {
            let domain = candidate.name.clone().ok_or("no domain")?;
            let dir = chain_dir(&env.data_dir, "domain");
            let dir = dir.join(&domain);
            if let Some((chain, key)) = load_stored(&dir) {
                if let Ok(info) = cert_info(&chain) {
                    if info.names.contains(&domain) && !needs_renewal(info.not_after, now) {
                        return finish(Kind::OwnDomain, chain, key, None);
                    }
                }
            }
            let dns = env.dns.as_ref().ok_or("no DNS provider is configured")?;
            let request = AcmeRequest {
                directory_url: acme::directory_url(
                    config.acme_staging,
                    config.acme_directory.as_deref(),
                ),
                email: config.acme_email.clone(),
                domain: domain.clone(),
                account_dir: env.data_dir.join(crate::tls::TLS_DIR).join("acme"),
                propagation: env.propagation,
            };
            let issued = env.acme.obtain(&request, dns.as_ref()).await?;
            let provisioned = finish(Kind::OwnDomain, issued.chain_pem, issued.key_pem, None)?;
            store(&dir, &provisioned.chain_pem, &provisioned.key_pem)?;
            Ok(provisioned)
        }
        Kind::Tailscale => {
            let name = candidate.name.clone().ok_or("no tailnet name")?;
            let dir = chain_dir(&env.data_dir, "tailscale");
            if let Some((chain, key)) = load_stored(&dir) {
                if let Ok(info) = cert_info(&chain) {
                    if info.names.contains(&name) && !needs_renewal(info.not_after, now) {
                        return finish(Kind::Tailscale, chain, key, None);
                    }
                }
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let (cert_file, key_file) = (dir.join("fullchain.pem"), dir.join("key.pem"));
            env.tailscale.cert(&name, &cert_file, &key_file).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600));
            }
            let chain = std::fs::read_to_string(&cert_file).map_err(|e| e.to_string())?;
            let key = std::fs::read_to_string(&key_file).map_err(|e| e.to_string())?;
            finish(Kind::Tailscale, chain, key, None)
        }
        Kind::BuiltInCa => {
            let root = ca::load_or_create(&env.data_dir)?;
            let dir = chain_dir(&env.data_dir, "ca");
            let mut wanted = env.sans.clone();
            wanted.sort();
            wanted.dedup();
            let mut previous_key = None;
            if let Some((chain, key)) = load_stored(&dir) {
                previous_key = Some(key.clone());
                if let Ok(info) = cert_info(&chain) {
                    let mut have = info.names.clone();
                    have.sort();
                    // Same CA, same names, not near expiry: keep the leaf.
                    if have == wanted
                        && chain.contains(root.cert_pem.trim())
                        && !needs_renewal(info.not_after, now)
                    {
                        return finish(Kind::BuiltInCa, chain, key, Some(root.fingerprint));
                    }
                }
            }
            // A renewal keeps the key the paired apps pinned.
            let issued = ca::issue_server_cert_keeping(&root, &wanted, previous_key.as_deref())?;
            store(&dir, &issued.chain_pem, &issued.key_pem)?;
            finish(
                Kind::BuiltInCa,
                issued.chain_pem,
                issued.key_pem,
                Some(root.fingerprint),
            )
        }
    }
}

/// Detect, plan and try each candidate in order; the first that works wins.
pub async fn provision(
    env: &Env,
    config: &ChainConfig,
    now: i64,
) -> (Option<Provisioned>, Vec<Attempt>, Vec<String>) {
    let tailscale = if config.disable_tailscale {
        None
    } else {
        env.tailscale.status().await
    };
    let plan = plan(config, env.dns.is_some(), tailscale.as_ref());
    let mut attempts = Vec::new();
    for candidate in &plan.candidates {
        match provision_one(env, config, candidate, now).await {
            Ok(done) => {
                attempts.push(Attempt {
                    kind: candidate.kind,
                    ok: true,
                    detail: format!("serving {}", done.names.join(", ")),
                });
                return (Some(done), attempts, plan.skipped);
            }
            Err(error) => attempts.push(Attempt {
                kind: candidate.kind,
                ok: false,
                detail: error,
            }),
        }
    }
    (None, attempts, plan.skipped)
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChainStatus {
    /// `pending`, `ready`, `needsTrust`, `plainHttp`, `unavailable` or `loopback`.
    pub state: String,
    pub kind: Option<Kind>,
    pub names: Vec<String>,
    pub not_after: Option<i64>,
    /// The sentence the setup screen shows.
    pub message: String,
    pub url: Option<String>,
    pub warnings: Vec<String>,
    pub attempts: Vec<Attempt>,
    pub ca_fingerprint: Option<String>,
    pub ca_url: Option<String>,
    pub trust_steps: Vec<String>,
    pub plain_http_url: Option<String>,
    pub updated_at: i64,
}

fn base_url(host: &str, port: u16) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    }
}

fn is_ip(name: &str) -> bool {
    name.parse::<IpAddr>().is_ok()
}

/// Browsers need SNI to select the browser certificate. Numeric addresses
/// remain available separately to native clients pinning the default cert.
fn preferred_host(names: &[String]) -> Option<String> {
    names
        .iter()
        .find(|n| {
            !is_ip(n)
                && n.contains('.')
                && !n.ends_with(".local")
                && !n.starts_with("*.")
                && n.as_str() != "localhost"
        })
        .or_else(|| {
            names
                .iter()
                .find(|n| n.ends_with(".local") && !n.starts_with("*."))
        })
        .cloned()
}

pub fn pending_status(config: &ChainConfig) -> ChainStatus {
    let mut status = ChainStatus {
        state: "pending".into(),
        message: "Preparing the HTTPS certificate...".into(),
        updated_at: now_unix(),
        ..ChainStatus::default()
    };
    apply_plain_http(&mut status, config, None);
    status
}

fn apply_plain_http(status: &mut ChainStatus, config: &ChainConfig, plain: Option<SocketAddr>) {
    if !config.allow_plain_http {
        return;
    }
    status.warnings.push(
        "allowPlainHttp is on: a loopback-only listener sends pairing codes and tokens unencrypted. Use it for testing only."
            .into(),
    );
    status.plain_http_url = plain.map(|addr| {
        let host =
            preferred_host(&[addr.ip().to_string()]).unwrap_or_else(|| addr.ip().to_string());
        format!("http://{host}:{}", addr.port())
    });
}

/// Turn a provisioning result into the status the setup screen reports.
pub fn build_status(
    config: &ChainConfig,
    result: Option<&Provisioned>,
    attempts: Vec<Attempt>,
    skipped: Vec<String>,
    port: u16,
    plain: Option<SocketAddr>,
) -> ChainStatus {
    let mut status = ChainStatus {
        attempts,
        warnings: skipped,
        updated_at: now_unix(),
        ..ChainStatus::default()
    };
    match result {
        Some(done) => {
            status.kind = Some(done.kind);
            status.names = done.names.clone();
            status.not_after = Some(done.not_after);
            let host = preferred_host(&done.names);
            status.url = host.as_deref().map(|host| base_url(host, port));
            if host.is_none() {
                status.state = "unavailable".into();
                status.message = "Devices connect by this device's network address. A browser shows a certificate warning once: continue only when the fingerprint matches the one shown when pairing.".into();
            } else if done.kind == Kind::BuiltInCa {
                status.state = "needsTrust".into();
                let url = status.url.clone().unwrap_or_default();
                let ca_url = format!("{url}/v1/web/ca.crt");
                let fingerprint = done.ca_fingerprint.clone().unwrap_or_default();
                status.trust_steps = ca::trust_instructions(&ca_url, &fingerprint);
                status.ca_url = Some(ca_url);
                status.ca_fingerprint = Some(fingerprint);
                status.message = format!(
                    "One step needed: trust this server's certificate once on each device, then open {url}"
                );
            } else {
                status.state = "ready".into();
                status.message = match &status.url {
                    Some(url) => format!("Ready: open {url}"),
                    None => "Ready".into(),
                };
            }
        }
        None => {
            status.state = "unavailable".into();
            status.message = "No browser certificate could be prepared; browsers cannot use HTTPS. Burrata apps still connect by pinning the daemon fingerprint.".into();
        }
    }
    apply_plain_http(&mut status, config, plain);
    if config.allow_plain_http && result.is_none() {
        status.state = "plainHttp".into();
        status.message =
            "HTTPS is unavailable; plain HTTP is enabled for the LAN (testing only).".into();
    }
    status
}

pub fn write_status(data_dir: &Path, status: &ChainStatus) {
    if let Ok(bytes) = serde_json::to_vec_pretty(status) {
        let _ = secrets::write_owner_only(&data_dir.join(crate::tls::TLS_DIR), STATUS_FILE, &bytes);
    }
}

pub fn read_status(data_dir: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(data_dir.join(crate::tls::TLS_DIR).join(STATUS_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Human-readable `burrata-daemon tls status`.
pub fn status_text(status: &serde_json::Value) -> String {
    let mut text = String::new();
    let get = |key: &str| status[key].as_str().unwrap_or_default();
    text.push_str(&format!("state:    {}\n", get("state")));
    if let Some(kind) = status["kind"].as_str() {
        text.push_str(&format!("chain:    {kind}\n"));
    }
    if let Some(names) = status["names"].as_array() {
        let names: Vec<&str> = names.iter().filter_map(|n| n.as_str()).collect();
        if !names.is_empty() {
            text.push_str(&format!("names:    {}\n", names.join(", ")));
        }
    }
    if let Some(not_after) = status["notAfter"].as_i64() {
        let days = (not_after - now_unix()) / 86400;
        text.push_str(&format!("expires:  in {days} days\n"));
    }
    text.push_str(&format!("{}\n", get("message")));
    for (label, key) in [("CA certificate", "caUrl"), ("plain HTTP", "plainHttpUrl")] {
        if let Some(value) = status[key].as_str() {
            text.push_str(&format!("{label}: {value}\n"));
        }
    }
    if let Some(fingerprint) = status["caFingerprint"].as_str() {
        text.push_str(&format!("CA fingerprint: {fingerprint}\n"));
    }
    for step in status["trustSteps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str())
    {
        text.push_str(&format!("  {step}\n"));
    }
    for warning in status["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str())
    {
        text.push_str(&format!("warning: {warning}\n"));
    }
    for attempt in status["attempts"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "  tried {}: {} ({})\n",
            attempt["kind"].as_str().unwrap_or("?"),
            if attempt["ok"].as_bool() == Some(true) {
                "ok"
            } else {
                "failed"
            },
            attempt["detail"].as_str().unwrap_or_default()
        ));
    }
    text
}

/// Names for the built-in CA's certificate: the daemon's usual names plus the
/// machine's primary LAN address and `<host>.local`.
pub fn lan_sans(
    listen: SocketAddr,
    extra: &[String],
    primary_lan_ip: Option<IpAddr>,
) -> Vec<String> {
    let mut sans = crate::tls::default_sans(listen, extra);
    if let Some(ip) = primary_lan_ip {
        sans.push(ip.to_string());
    }
    let hosts: Vec<String> = sans
        .iter()
        .filter(|s| !is_ip(s) && *s != "localhost" && !s.contains('.'))
        .map(|host| format!("{host}.local"))
        .collect();
    sans.extend(hosts);
    sans.sort();
    sans.dedup();
    sans
}

/// Prefer a physical LAN. Legacy headless and Android installations may
/// have only a container or tunnel route.
pub fn primary_lan_ip() -> Option<IpAddr> {
    if let Some(ip) = crate::lan::physical(None) {
        return Some(ip);
    }
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// "LAN only" for the opt-in plain-HTTP listener: loopback, private,
/// link-local, unique-local and the Tailscale CGNAT range.
pub fn is_lan_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (64..128).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_lan_peer(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Provision, install and publish, then keep the certificate fresh until the
/// task is aborted.
pub async fn run(
    env: Arc<Env>,
    config: ChainConfig,
    identity: Arc<TlsIdentity>,
    port: u16,
    plain: Option<SocketAddr>,
    publish: Arc<dyn Fn(ChainStatus) + Send + Sync>,
) {
    loop {
        let (result, attempts, skipped) = provision(&env, &config, now_unix()).await;
        let mut wait = RECHECK;
        let mut status = build_status(&config, result.as_ref(), attempts, skipped, port, plain);
        if let Some(done) = &result {
            // Adding a .local SAN does not publish an mDNS record. Only offer
            // that automatic fallback if it resolves back to this host.
            if done.kind == Kind::BuiltInCa {
                if let Some(name) = preferred_host(&done.names).filter(|n| n.ends_with(".local")) {
                    let reachable = tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::net::lookup_host((name.as_str(), port)),
                    )
                    .await
                    .is_ok_and(|result| {
                        result.is_ok_and(|mut addresses| {
                            addresses.any(|a| {
                                !a.ip().is_loopback() && done.names.contains(&a.ip().to_string())
                            })
                        })
                    });
                    if !reachable {
                        status.url = None;
                        status.ca_url = None;
                        status.trust_steps.clear();
                        status.state = "unavailable".into();
                        status.message = "The .local name could not be resolved. Enable local name discovery or configure a DNS name for browser sharing. Burrata apps can pair by IP.".into();
                        wait = RETRY;
                    }
                }
            }
            match identity.install_chain(done.names.clone(), &done.chain_pem, &done.key_pem) {
                Ok(()) => {}
                Err(error) => {
                    identity.clear_chain();
                    status =
                        build_status(&config, None, status.attempts, status.warnings, port, plain);
                    status.attempts.push(Attempt {
                        kind: done.kind,
                        ok: false,
                        detail: error,
                    });
                    wait = RETRY;
                }
            }
            // Wake early enough to renew before expiry.
            let until_renewal = (done.not_after - RENEW_BEFORE_SECS - now_unix()).max(60) as u64;
            wait = wait.min(Duration::from_secs(until_renewal));
        } else {
            identity.clear_chain();
            wait = RETRY;
        }
        write_status(&env.data_dir, &status);
        publish(status);
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acme::IssuedCert;
    use async_trait::async_trait;
    use std::sync::Mutex;

    fn info(https: bool) -> TailscaleInfo {
        TailscaleInfo {
            dns_name: "nas.tail1.ts.net".into(),
            https_enabled: https,
        }
    }

    fn domain_config() -> ChainConfig {
        ChainConfig {
            domain: Some("home.example.com".into()),
            dns_provider: Some("cloudflare".into()),
            ..Default::default()
        }
    }

    fn kinds(plan: &Plan) -> Vec<Kind> {
        plan.candidates.iter().map(|c| c.kind).collect()
    }

    #[test]
    fn chain_order_is_byo_domain_tailscale_ca() {
        let mut config = domain_config();
        config.tls_cert = Some("c".into());
        config.tls_key = Some("k".into());
        assert_eq!(
            kinds(&plan(&config, true, Some(&info(true)))),
            vec![Kind::Byo, Kind::OwnDomain, Kind::Tailscale, Kind::BuiltInCa]
        );
        assert_eq!(
            kinds(&plan(&domain_config(), true, Some(&info(true)))),
            vec![Kind::OwnDomain, Kind::Tailscale, Kind::BuiltInCa]
        );
        assert_eq!(
            kinds(&plan(&ChainConfig::default(), false, Some(&info(true)))),
            vec![Kind::Tailscale, Kind::BuiltInCa]
        );
        assert_eq!(
            kinds(&plan(&ChainConfig::default(), false, None)),
            vec![Kind::BuiltInCa]
        );
    }

    #[test]
    fn unusable_options_are_skipped_with_a_reason() {
        let no_token = plan(&domain_config(), false, Some(&info(false)));
        assert_eq!(kinds(&no_token), vec![Kind::BuiltInCa]);
        assert!(no_token.skipped.iter().any(|s| s.contains("DNS API token")));
        assert!(no_token
            .skipped
            .iter()
            .any(|s| s.contains("HTTPS certificates")));
        let off = ChainConfig {
            disable_tailscale: true,
            ..Default::default()
        };
        assert_eq!(
            kinds(&plan(&off, false, Some(&info(true)))),
            vec![Kind::BuiltInCa]
        );
    }

    #[test]
    fn config_validation() {
        assert!(ChainConfig::default().validate().is_ok());
        assert!(domain_config().validate().is_ok());
        let bad = |f: &dyn Fn(&mut ChainConfig)| {
            let mut c = domain_config();
            f(&mut c);
            c.validate().is_err()
        };
        assert!(bad(&|c| c.domain = Some("localhost".into())));
        assert!(bad(&|c| c.domain = Some("a b.example.com".into())));
        assert!(bad(&|c| c.dns_provider = None));
        assert!(bad(&|c| c.dns_provider = Some("route53".into())));
        assert!(bad(&|c| c.tls_cert = Some("x".into())));
        assert!(bad(&|c| c.acme_directory = Some("http://insecure".into())));
        assert!(bad(&|c| c.acme_email = Some("nope".into())));
        let orphan = ChainConfig {
            dns_provider: Some("cloudflare".into()),
            ..Default::default()
        };
        assert!(orphan.validate().is_err());
    }

    #[test]
    fn plain_http_peers_are_lan_only() {
        for ok in [
            "127.0.0.1",
            "192.168.1.9",
            "10.0.0.2",
            "172.16.5.5",
            "169.254.1.1",
            "100.100.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(is_lan_peer(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "100.0.0.1",
            "172.32.0.1",
            "2001:4860::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_lan_peer(bad.parse().unwrap()), "{bad}");
        }
    }

    struct FakeTailscale(Option<TailscaleInfo>, Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl Tailscale for FakeTailscale {
        async fn status(&self) -> Option<TailscaleInfo> {
            self.0.clone()
        }
        async fn cert(&self, name: &str, cert: &Path, key: &Path) -> Result<(), String> {
            self.1.lock().unwrap().push(name.to_owned());
            let dir = cert
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap();
            let root = ca::load_or_create(dir)?;
            let issued = ca::issue_server_cert(&root, &[name.to_owned()])?;
            std::fs::write(cert, issued.chain_pem).unwrap();
            std::fs::write(key, issued.key_pem).unwrap();
            Ok(())
        }
    }

    struct FakeAcme {
        ok: bool,
        calls: Arc<Mutex<Vec<String>>>,
        dir: PathBuf,
    }

    #[async_trait]
    impl AcmeIssuer for FakeAcme {
        async fn obtain(
            &self,
            request: &AcmeRequest,
            dns: &dyn DnsProvider,
        ) -> Result<IssuedCert, String> {
            self.calls
                .lock()
                .unwrap()
                .push(request.directory_url.clone());
            let id = dns.add_txt("_acme-challenge.x", "v").await?;
            dns.remove_txt("_acme-challenge.x", &id).await?;
            if !self.ok {
                return Err("ACME: rejected".into());
            }
            let root = ca::load_or_create(&self.dir)?;
            let issued = ca::issue_server_cert(&root, &[request.domain.clone()])?;
            Ok(IssuedCert {
                chain_pem: issued.chain_pem,
                key_pem: issued.key_pem,
            })
        }
    }

    struct FakeDns(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl DnsProvider for FakeDns {
        fn name(&self) -> &'static str {
            "fake"
        }
        async fn add_txt(&self, fqdn: &str, _: &str) -> Result<String, String> {
            self.0.lock().unwrap().push(format!("add {fqdn}"));
            Ok("id1".into())
        }
        async fn remove_txt(&self, fqdn: &str, _: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("del {fqdn}"));
            Ok(())
        }
    }

    fn env(
        dir: &Path,
        ts: Option<TailscaleInfo>,
        acme_ok: bool,
        dns: bool,
    ) -> (Env, Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<String>>>) {
        let acme_calls = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let env = Env {
            data_dir: dir.to_owned(),
            tailscale: Arc::new(FakeTailscale(ts, log.clone())),
            acme: Arc::new(FakeAcme {
                ok: acme_ok,
                calls: acme_calls.clone(),
                dir: dir.to_owned(),
            }),
            dns: dns.then(|| Arc::new(FakeDns(log.clone())) as Arc<dyn DnsProvider>),
            sans: vec![
                "nas".into(),
                "nas.local".into(),
                "192.168.1.9".into(),
                "localhost".into(),
            ],
            propagation: Duration::ZERO,
        };
        (env, acme_calls, log)
    }

    #[tokio::test]
    async fn the_domain_wins_and_uses_staging_when_configured() {
        let dir = tempfile::tempdir().unwrap();
        let (env, acme_calls, log) = env(dir.path(), Some(info(true)), true, true);
        let mut config = domain_config();
        config.acme_staging = true;
        let (done, attempts, _) = provision(&env, &config, now_unix()).await;
        let done = done.unwrap();
        assert_eq!(done.kind, Kind::OwnDomain);
        assert_eq!(done.names, vec!["home.example.com"]);
        assert!(acme_calls.lock().unwrap()[0].contains("staging"));
        assert_eq!(attempts.len(), 1);
        // The challenge record was published and removed.
        assert_eq!(log.lock().unwrap().len(), 2);
        // A second run reuses the stored certificate: no new order.
        let (again, _, _) = provision(&env, &config, now_unix()).await;
        assert_eq!(again.unwrap().kind, Kind::OwnDomain);
        assert_eq!(acme_calls.lock().unwrap().len(), 1);
        let status = build_status(&config, Some(&done), attempts, vec![], 8787, None);
        assert_eq!(status.state, "ready");
        assert_eq!(status.message, "Ready: open https://home.example.com:8787");
    }

    #[tokio::test]
    async fn a_failing_acme_order_falls_through_to_tailscale_then_the_ca() {
        let dir = tempfile::tempdir().unwrap();
        let (env_ts, _, log) = env(dir.path(), Some(info(true)), false, true);
        let (done, attempts, _) = provision(&env_ts, &domain_config(), now_unix()).await;
        let done = done.unwrap();
        assert_eq!(done.kind, Kind::Tailscale);
        assert_eq!(done.names, vec!["nas.tail1.ts.net"]);
        assert_eq!(attempts.len(), 2);
        assert!(!attempts[0].ok && attempts[0].detail.contains("rejected"));
        assert!(log.lock().unwrap().contains(&"nas.tail1.ts.net".to_owned()));

        let dir = tempfile::tempdir().unwrap();
        let (env_ca, _, _) = env(dir.path(), None, false, true);
        let (done, attempts, _) = provision(&env_ca, &domain_config(), now_unix()).await;
        let done = done.unwrap();
        assert_eq!(done.kind, Kind::BuiltInCa);
        assert_eq!(attempts.len(), 2);
        for name in ["nas", "nas.local", "192.168.1.9"] {
            assert!(
                done.names.iter().any(|n| n == name),
                "{name}: {:?}",
                done.names
            );
        }
        let status = build_status(&domain_config(), Some(&done), attempts, vec![], 8787, None);
        assert_eq!(status.state, "needsTrust");
        assert!(status
            .ca_url
            .as_deref()
            .unwrap()
            .ends_with("/v1/web/ca.crt"));
        assert!(status.message.contains("trust"));
        assert!(status.trust_steps.len() >= 6);
        // The leaf is reused on the next run, and re-issued when names change.
        let first_chain = done.chain_pem.clone();
        let (again, _, _) = provision(&env_ca, &ChainConfig::default(), now_unix()).await;
        assert_eq!(again.unwrap().chain_pem, first_chain);
    }

    #[tokio::test]
    async fn byo_certificates_load_and_bad_ones_fall_through() {
        let dir = tempfile::tempdir().unwrap();
        let root = ca::load_or_create(dir.path()).unwrap();
        let issued = ca::issue_server_cert(&root, &["byo.example".into()]).unwrap();
        let (cert, key) = (dir.path().join("my.pem"), dir.path().join("my.key"));
        std::fs::write(&cert, &issued.chain_pem).unwrap();
        std::fs::write(&key, &issued.key_pem).unwrap();
        let config = ChainConfig {
            tls_cert: Some(cert.clone()),
            tls_key: Some(key),
            ..Default::default()
        };
        let (env, _, _) = env(dir.path(), None, false, false);
        let (done, _, _) = provision(&env, &config, now_unix()).await;
        let done = done.unwrap();
        assert_eq!(
            (done.kind, done.names.clone()),
            (Kind::Byo, vec!["byo.example".to_owned()])
        );
        assert_eq!(
            build_status(&config, Some(&done), vec![], vec![], 443, None)
                .url
                .as_deref(),
            Some("https://byo.example")
        );
        // Missing key file: recorded, then the CA takes over.
        let broken = ChainConfig {
            tls_cert: Some(cert),
            tls_key: Some(dir.path().join("missing.key")),
            ..Default::default()
        };
        let (done, attempts, _) = provision(&env, &broken, now_unix()).await;
        assert_eq!(done.unwrap().kind, Kind::BuiltInCa);
        assert!(!attempts[0].ok && attempts[0].detail.contains("tlsKey"));
        // An expired certificate is refused.
        let (done, attempts, _) = provision(&env, &config, now_unix() + 3 * 365 * 86400).await;
        assert_eq!(done.unwrap().kind, Kind::BuiltInCa);
        assert!(attempts[0].detail.contains("expired"));
    }

    #[test]
    fn renewal_starts_thirty_days_before_expiry() {
        let now = 1_000_000_000;
        assert!(!needs_renewal(now + 31 * 86400, now));
        assert!(needs_renewal(now + 29 * 86400, now));
    }

    #[test]
    fn plain_http_adds_a_warning_and_is_the_only_option_when_https_fails() {
        let config = ChainConfig {
            allow_plain_http: true,
            ..Default::default()
        };
        let plain = Some("192.168.1.9:8788".parse().unwrap());
        let status = build_status(&config, None, vec![], vec![], 8787, plain);
        assert_eq!(status.state, "plainHttp");
        assert_eq!(
            status.plain_http_url.as_deref(),
            Some("http://192.168.1.9:8788")
        );
        assert!(status.warnings.iter().any(|w| w.contains("unencrypted")));
        let off = build_status(&ChainConfig::default(), None, vec![], vec![], 8787, None);
        assert_eq!(off.state, "unavailable");
        assert!(off.plain_http_url.is_none() && off.warnings.is_empty());
        let text = status_text(&serde_json::to_value(&status).unwrap());
        assert!(text.contains("warning:") && text.contains("plain HTTP"));
    }

    #[test]
    fn lan_sans_add_the_primary_ip_and_mdns_name() {
        let sans = lan_sans(
            "0.0.0.0:8787".parse().unwrap(),
            &["nas".into()],
            Some("192.168.1.9".parse().unwrap()),
        );
        assert!(sans.contains(&"192.168.1.9".to_owned()));
        assert!(sans.contains(&"nas.local".to_owned()));
        assert!(!sans.contains(&"localhost.local".to_owned()));
    }

    #[test]
    fn browser_urls_require_a_certificate_name_even_with_a_lan_ip() {
        let names: Vec<String> = [
            "localhost",
            "127.0.0.1",
            "::1",
            "loki",
            "loki.local",
            "192.168.0.239",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(preferred_host(&names).as_deref(), Some("loki.local"));
        assert_eq!(
            base_url("192.168.0.239", 8787),
            "https://192.168.0.239:8787"
        );
        // A real domain or tailnet name still wins: its certificate is trusted.
        let mut with_domain = names.clone();
        with_domain.push("box.tailnet.ts.net".into());
        assert_eq!(
            preferred_host(&with_domain).as_deref(),
            Some("box.tailnet.ts.net")
        );
        // Without a LAN IP, `.local` is the fallback; a bare name never is.
        let no_ip: Vec<String> = ["localhost", "loki", "loki.local"]
            .map(String::from)
            .to_vec();
        assert_eq!(preferred_host(&no_ip).as_deref(), Some("loki.local"));
        let only_bare: Vec<String> = ["localhost", "loki", "192.168.0.239"]
            .map(String::from)
            .to_vec();
        assert_eq!(preferred_host(&only_bare), None);
    }
}
