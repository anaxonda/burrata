//! The built-in Burrata CA (chain step c): a local root created once, which
//! signs the server certificate browsers are asked to trust.
//!
//! The root lives in `DATA_DIR/tls/ca/` (`ca.pem` public, `ca-key.pem`
//! owner-only). Users install `ca.pem` once per device (`/v1/web/ca.crt`,
//! QR on `burrata-daemon pair`); the leaf is re-issued freely.
use crate::tls::fingerprint_of;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use std::path::{Path, PathBuf};
use time::{Duration, OffsetDateTime};

pub const CA_DIR: &str = "ca";
pub const CA_CERT_FILE: &str = "ca.pem";
const CA_KEY_FILE: &str = "ca-key.pem";
const CA_YEARS: i64 = 10;
/// Apple limits user-trusted roots' leaves to 825 days; stay well under.
pub const LEAF_DAYS: i64 = 397;

pub struct LocalCa {
    pub cert_pem: String,
    pub fingerprint: String,
    cert: rcgen::Certificate,
    key: KeyPair,
}

pub struct Issued {
    /// Leaf then CA certificate, PEM.
    pub chain_pem: String,
    pub key_pem: String,
}

pub fn ca_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(crate::tls::TLS_DIR).join(CA_DIR)
}

pub fn ca_cert_path(data_dir: &Path) -> PathBuf {
    ca_dir(data_dir).join(CA_CERT_FILE)
}

fn ca_params(label: &str) -> Result<CertificateParams, String> {
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    params
        .distinguished_name
        .push(DnType::CommonName, format!("Burrata local CA ({label})"));
    params
        .distinguished_name
        .push(DnType::OrganizationName, "Burrata");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = OffsetDateTime::now_utc() - Duration::days(1);
    params.not_after = OffsetDateTime::now_utc() + Duration::days(365 * CA_YEARS);
    Ok(params)
}

fn host_label() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty() && host.len() < 64)
        .unwrap_or_else(|| "daemon".into())
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Err("bad path".into());
    };
    crate::secrets::write_owner_only(dir, name, text.as_bytes())
}

/// Create the root once; later calls load it.
pub fn load_or_create(data_dir: &Path) -> Result<LocalCa, String> {
    let dir = ca_dir(data_dir);
    let cert_path = dir.join(CA_CERT_FILE);
    let key_path = dir.join(CA_KEY_FILE);
    if !cert_path.exists() || !key_path.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let key = KeyPair::generate().map_err(|e| e.to_string())?;
        let cert = ca_params(&host_label())?
            .self_signed(&key)
            .map_err(|e| e.to_string())?;
        // Key first, as for the server certificate.
        write_private(&key_path, &key.serialize_pem())?;
        write_private(&cert_path, &cert.pem())?;
    }
    load(&cert_path, &key_path)
}

fn load(cert_path: &Path, key_path: &Path) -> Result<LocalCa, String> {
    let cert_pem = std::fs::read_to_string(cert_path)
        .map_err(|e| format!("cannot read {}: {e}", cert_path.display()))?;
    let key_pem = std::fs::read_to_string(key_path)
        .map_err(|e| format!("cannot read {}: {e}", key_path.display()))?;
    let key = KeyPair::from_pem(&key_pem).map_err(|e| format!("invalid CA key: {e}"))?;
    let params =
        CertificateParams::from_ca_cert_pem(&cert_pem).map_err(|e| format!("invalid CA: {e}"))?;
    // Rebuilt only to sign with (issuer name + key); the clients' trusted
    // copy is `cert_pem`, which stays byte-identical.
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    let der = rustls::pki_types::CertificateDer::from_pem_slice(cert_pem.as_bytes())
        .map_err(|e| format!("invalid CA PEM: {e}"))?;
    Ok(LocalCa {
        fingerprint: fingerprint_of(der.as_ref()),
        cert_pem,
        cert,
        key,
    })
}

use rustls::pki_types::pem::PemObject;

/// Issue a server certificate for `names` (DNS names and IP addresses).
pub fn issue_server_cert(ca: &LocalCa, names: &[String]) -> Result<Issued, String> {
    issue_server_cert_keeping(ca, names, None)
}

/// Like [`issue_server_cert`], reusing `key_pem` when given so a renewal keeps
/// the public key that paired apps pinned.
pub fn issue_server_cert_keeping(
    ca: &LocalCa,
    names: &[String],
    key_pem: Option<&str>,
) -> Result<Issued, String> {
    if names.is_empty() {
        return Err("a server certificate needs at least one name".into());
    }
    let mut params = CertificateParams::new(names.to_vec()).map_err(|e| e.to_string())?;
    params
        .distinguished_name
        .push(DnType::CommonName, "Burrata server");
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = OffsetDateTime::now_utc() - Duration::days(1);
    params.not_after = OffsetDateTime::now_utc() + Duration::days(LEAF_DAYS);
    let key = match key_pem.map(KeyPair::from_pem) {
        Some(Ok(key)) => key,
        _ => KeyPair::generate().map_err(|e| e.to_string())?,
    };
    let leaf = params
        .signed_by(&key, &ca.cert, &ca.key)
        .map_err(|e| e.to_string())?;
    Ok(Issued {
        chain_pem: format!("{}{}", leaf.pem(), ca.cert_pem),
        key_pem: key.serialize_pem(),
    })
}

/// Per-OS instructions for the one-time "Trust this server" step.
pub fn trust_instructions(url: &str, fingerprint: &str) -> Vec<String> {
    vec![
        format!("1. Download the Burrata certificate: {url} (your browser warns once because it does not trust this server yet; proceed for this one download). Check that its SHA-256 fingerprint is {fingerprint}."),
        "iPhone/iPad: open the downloaded profile in Settings, choose Install, then Settings > General > About > Certificate Trust Settings and enable full trust for the Burrata CA.".into(),
        "Android: Settings > Security > Encryption & credentials > Install a certificate > CA certificate, and pick the file. Chrome uses it after a restart.".into(),
        "macOS: open the file (Keychain Access), add it to the login keychain, double-click it, expand Trust and set 'When using this certificate' to Always Trust.".into(),
        "Windows: double-click the file, Install Certificate > Local Machine (or Current User) > place it in 'Trusted Root Certification Authorities'.".into(),
        "Linux: copy it to /usr/local/share/ca-certificates/burrata-ca.crt and run `sudo update-ca-certificates` (Debian/Ubuntu), or `trust anchor burrata-ca.crt` (Fedora/Arch). Firefox keeps its own store: Settings > Privacy & Security > Certificates > View Certificates > Authorities > Import.".into(),
        "Then reload this page using the server's host name (not a bare IP address).".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use x509_parser::prelude::*;

    #[test]
    fn a_renewal_keeps_the_key_so_a_public_key_pin_still_matches() {
        let dir = tempfile::tempdir().unwrap();
        let ca = load_or_create(dir.path()).unwrap();
        let names = vec!["nas.lan".to_owned()];
        let first = issue_server_cert(&ca, &names).unwrap();
        let renewed = issue_server_cert_keeping(&ca, &names, Some(&first.key_pem)).unwrap();
        assert_eq!(first.key_pem, renewed.key_pem, "the key is kept");
        let leaf = |chain: &str| {
            rustls::pki_types::CertificateDer::pem_slice_iter(chain.as_bytes())
                .next()
                .unwrap()
                .unwrap()
        };
        let (a, b) = (leaf(&first.chain_pem), leaf(&renewed.chain_pem));
        assert_ne!(a.as_ref(), b.as_ref(), "a renewal is a new leaf");
        assert_eq!(
            crate::tls::public_key_fingerprint(a.as_ref()),
            crate::tls::public_key_fingerprint(b.as_ref())
        );
        let fresh = issue_server_cert(&ca, &names).unwrap();
        assert_ne!(
            crate::tls::public_key_fingerprint(leaf(&fresh.chain_pem).as_ref()),
            crate::tls::public_key_fingerprint(a.as_ref())
        );
    }

    #[test]
    fn the_ca_is_created_once_and_signs_a_leaf_with_the_requested_names() {
        let dir = tempfile::tempdir().unwrap();
        let ca = load_or_create(dir.path()).unwrap();
        let again = load_or_create(dir.path()).unwrap();
        assert_eq!(ca.cert_pem, again.cert_pem);
        assert_eq!(ca.fingerprint, again.fingerprint);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(ca_dir(dir.path()).join(CA_KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let names = vec![
            "nas.lan".to_owned(),
            "nas".to_owned(),
            "192.168.1.20".to_owned(),
        ];
        let issued = issue_server_cert(&again, &names).unwrap();
        let certs: Vec<_> =
            rustls::pki_types::CertificateDer::pem_slice_iter(issued.chain_pem.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap();
        assert_eq!(certs.len(), 2, "leaf + CA");
        let (_, leaf) = X509Certificate::from_der(certs[0].as_ref()).unwrap();
        let sans: Vec<String> = leaf
            .subject_alternative_name()
            .unwrap()
            .unwrap()
            .value
            .general_names
            .iter()
            .map(|name| match name {
                GeneralName::DNSName(dns) => dns.to_string(),
                GeneralName::IPAddress(ip) => match ip.len() {
                    4 => std::net::Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]).to_string(),
                    _ => "ipv6".into(),
                },
                other => format!("{other:?}"),
            })
            .collect();
        for name in &names {
            assert!(sans.contains(name), "{name} in {sans:?}");
        }
        // Signed by the stored CA: issuer matches and the signature verifies.
        let root_der =
            rustls::pki_types::CertificateDer::from_pem_slice(ca.cert_pem.as_bytes()).unwrap();
        let (_, root) = X509Certificate::from_der(root_der.as_ref()).unwrap();
        assert_eq!(leaf.issuer().to_string(), root.subject().to_string());
        leaf.verify_signature(Some(root.public_key()))
            .expect("leaf is signed by the CA");
        assert!(root.is_ca());
        assert!(!leaf.is_ca());
        // The leaf is not valid for 10 years (browser limits).
        let days = (leaf.validity().not_after.timestamp() - leaf.validity().not_before.timestamp())
            / 86400;
        assert!((390..=400).contains(&days), "{days}");
        assert!(issue_server_cert(&ca, &[]).is_err());
    }

    #[test]
    fn instructions_cover_every_platform_and_the_fingerprint() {
        let text = trust_instructions("https://nas:8787/v1/web/ca.crt", "AB:CD").join("\n");
        for needle in ["iPhone", "Android", "macOS", "Windows", "Linux", "AB:CD"] {
            assert!(text.contains(needle), "{needle}");
        }
    }
}
