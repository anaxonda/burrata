//! Network listen: HTTPS only, with a self-signed certificate generated on
//! first run.
//!
//! The certificate and key live in `DATA_DIR/tls/` (`cert.pem`, `key.pem`
//! owner-only, `fingerprint.txt`). Clients do not trust a CA: they pin the
//! certificate's SHA-256 fingerprint, which the daemon prints at startup and
//! `burrata-daemon fingerprint` shows at any time. The certificate is never
//! regenerated unless the `tls` directory is deleted (a new one means a new
//! fingerprint to pair with).
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
    ServerConfig,
};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch, task::JoinSet};
use tokio_rustls::TlsAcceptor;

pub const TLS_DIR: &str = "tls";
const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";
const FINGERPRINT_FILE: &str = "fingerprint.txt";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct TlsIdentity {
    pub fingerprint: String,
    pub cert_path: PathBuf,
    config: Arc<ServerConfig>,
    resolver: Arc<ChainResolver>,
}

impl TlsIdentity {
    pub fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(self.config.clone())
    }

    /// Install (or replace) the browser-facing certificate. It is served only
    /// to clients whose SNI names one of its subject names; every other
    /// client, including Burrata clients that connect by IP and pin the
    /// self-signed certificate, keeps getting the pinned one.
    pub fn install_chain(
        &self,
        names: Vec<String>,
        chain_pem: &str,
        key_pem: &str,
    ) -> Result<(), String> {
        let chain: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(chain_pem.as_bytes())
                .collect::<Result<_, _>>()
                .map_err(|error| format!("invalid certificate chain: {error}"))?;
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
            .map_err(|error| format!("invalid private key: {error}"))?;
        let provider = rustls::crypto::ring::default_provider();
        let certified = CertifiedKey::from_der(chain, key, &provider)
            .map_err(|error| format!("invalid certificate or key: {error}"))?;
        certified
            .keys_match()
            .map_err(|_| "the private key does not match the certificate".to_owned())?;
        let names = names
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        *self
            .resolver
            .chain
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((names, Arc::new(certified)));
        Ok(())
    }

    /// The fingerprint of the certificate a client connecting with `sni`
    /// is actually served: the browser-trusted chain's leaf for its names, the
    /// pinned self-signed certificate for everything else (an IP, no SNI).
    /// A pairing link carries this, so an app that pins it matches what the
    /// address it opens serves.
    ///
    /// For a chain certificate the pin is the hash of its public key, so the
    /// pairing survives a renewal that keeps the key (clients accept either
    /// pin form).
    pub fn served_fingerprint(&self, sni: Option<&str>) -> String {
        let served = self.resolver.pick(sni);
        match served.cert.first() {
            Some(leaf) if !Arc::ptr_eq(&served, &self.resolver.pinned) => {
                public_key_fingerprint(leaf.as_ref())
                    .unwrap_or_else(|| fingerprint_of(leaf.as_ref()))
            }
            Some(leaf) => fingerprint_of(leaf.as_ref()),
            None => self.fingerprint.clone(),
        }
    }

    pub fn clear_chain(&self) {
        *self
            .resolver
            .chain
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// Picks the certificate per handshake: the chain certificate for a matching
/// SNI name, else the pinned self-signed one.
#[derive(Debug)]
pub struct ChainResolver {
    pinned: Arc<CertifiedKey>,
    chain: RwLock<Option<(Vec<String>, Arc<CertifiedKey>)>>,
}

impl ChainResolver {
    pub fn pick(&self, sni: Option<&str>) -> Arc<CertifiedKey> {
        if let Some(sni) = sni {
            let sni = sni.trim_end_matches('.').to_ascii_lowercase();
            let chain = self
                .chain
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((names, key)) = chain.as_ref() {
                if names.iter().any(|name| name_matches(name, &sni)) {
                    return key.clone();
                }
            }
        }
        self.pinned.clone()
    }
}

impl ResolvesServerCert for ChainResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.pick(hello.server_name()))
    }
}

/// Exact match, or a `*.example.com` name covering one label below.
fn name_matches(name: &str, sni: &str) -> bool {
    match name.strip_prefix("*.") {
        Some(suffix) => sni
            .split_once('.')
            .is_some_and(|(label, rest)| !label.is_empty() && rest == suffix),
        None => name == sni,
    }
}

/// `AB:CD:...` of the SHA-256 of a DER certificate's SubjectPublicKeyInfo.
pub fn public_key_fingerprint(der: &[u8]) -> Option<String> {
    use x509_parser::prelude::*;
    let (_, cert) = X509Certificate::from_der(der).ok()?;
    Some(fingerprint_of(cert.tbs_certificate.subject_pki.raw))
}

/// `AB:CD:...` (uppercase hex pairs) of the SHA-256 of a DER certificate.
pub fn fingerprint_of(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Accepts `SHA256:AB:CD..`, `ab:cd..`, or bare hex, in any case.
pub fn normalize_fingerprint(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .strip_prefix("SHA256:")
        .or_else(|| text.strip_prefix("sha256:"))
        .unwrap_or(text);
    let hex: String = text.chars().filter(|c| !matches!(c, ':' | ' ')).collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_uppercase();
    Some(
        hex.as_bytes()
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// Subject alternative names for a new certificate: loopback, the listen IP
/// when it is specific, the host name, and `extra` (`--tls-san`).
pub fn default_sans(listen: SocketAddr, extra: &[String]) -> Vec<String> {
    let mut sans = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if !listen.ip().is_unspecified() {
        sans.push(listen.ip().to_string());
    }
    if let Some(host) = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty() && !host.contains(char::is_whitespace))
    {
        sans.push(host);
    }
    sans.extend(extra.iter().cloned());
    sans.sort();
    sans.dedup();
    sans
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|error| format!("cannot write {}: {error}", path.display()))
    }
    #[cfg(not(unix))]
    std::fs::write(path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Generate the certificate on first run, then load it.
pub fn load_or_create(data_dir: &Path, sans: Vec<String>) -> Result<TlsIdentity, String> {
    let dir = data_dir.join(TLS_DIR);
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    if !cert_path.exists() || !key_path.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        let key = rcgen::KeyPair::generate().map_err(|error| error.to_string())?;
        let mut params = rcgen::CertificateParams::new(sans).map_err(|error| error.to_string())?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Burrata daemon");
        let cert = params
            .self_signed(&key)
            .map_err(|error| error.to_string())?;
        // Key first: a crash between the two leaves no cert without a key.
        write_private(&key_path, &key.serialize_pem())?;
        write_private(&cert_path, &cert.pem())?;
        write_private(
            &dir.join(FINGERPRINT_FILE),
            &format!("{}\n", fingerprint_of(cert.der())),
        )?;
    }
    let cert = CertificateDer::from_pem_file(&cert_path)
        .map_err(|error| format!("cannot read {}: {error}", cert_path.display()))?;
    let key = PrivateKeyDer::from_pem_file(&key_path)
        .map_err(|error| format!("cannot read {}: {error}", key_path.display()))?;
    let fingerprint = fingerprint_of(cert.as_ref());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pinned = Arc::new(
        CertifiedKey::from_der(vec![cert], key, &provider)
            .map_err(|error| format!("invalid TLS certificate or key: {error}"))?,
    );
    let resolver = Arc::new(ChainResolver {
        pinned,
        chain: RwLock::new(None),
    });
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(resolver.clone());
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsIdentity {
        fingerprint,
        cert_path,
        config: Arc::new(config),
        resolver,
    })
}

/// The fingerprint of an existing certificate (for `burrata-daemon fingerprint`).
pub fn read_fingerprint(data_dir: &Path) -> Result<String, String> {
    let cert_path = data_dir.join(TLS_DIR).join(CERT_FILE);
    let cert = CertificateDer::from_pem_file(&cert_path).map_err(|_| {
        format!(
            "no certificate at {} (it is created the first time the daemon listens on the network)",
            cert_path.display()
        )
    })?;
    Ok(fingerprint_of(cert.as_ref()))
}

/// Serve `app` over TLS (HTTP/1.1, WebSocket upgrades allowed) until `stop`.
/// Open connections get `grace` to finish, then are dropped.
pub async fn serve(
    listener: TcpListener,
    app: axum::Router,
    acceptor: TlsAcceptor,
    mut stop: watch::Receiver<bool>,
    grace: Duration,
) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let acceptor = acceptor.clone();
                let Ok(local) = tcp.local_addr() else { continue };
                let app = app
                    .clone()
                    .layer(axum::Extension(crate::web::LocalIp(local.ip())))
                    .layer(axum::Extension(crate::web::PeerAddr(peer.ip())));
                connections.spawn(async move {
                    let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await else {
                        return;
                    };
                    let connection = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), TowerToHyperService::new(app))
                        .with_upgrades();
                    let _ = connection.await;
                });
                // Reap finished connections so the set stays small.
                while connections.try_join_next().is_some() {}
            }
            _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
        }
    }
    let _ = tokio::time::timeout(grace, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_normalize() {
        let der = b"certificate bytes";
        let fingerprint = fingerprint_of(der);
        assert_eq!(fingerprint.len(), 64 + 31);
        let bare = fingerprint.replace(':', "").to_ascii_lowercase();
        assert_eq!(
            normalize_fingerprint(&bare).as_deref(),
            Some(fingerprint.as_str())
        );
        assert_eq!(
            normalize_fingerprint(&format!("SHA256:{fingerprint}")).as_deref(),
            Some(fingerprint.as_str())
        );
        assert_eq!(normalize_fingerprint("abc"), None);
        assert_eq!(normalize_fingerprint(&"zz".repeat(32)), None);
    }

    #[test]
    fn the_certificate_is_created_once_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first =
            load_or_create(dir.path(), vec!["localhost".into(), "10.1.2.3".into()]).unwrap();
        let second = load_or_create(dir.path(), vec!["other.example".into()]).unwrap();
        assert_eq!(
            first.fingerprint, second.fingerprint,
            "no silent regeneration"
        );
        assert_eq!(read_fingerprint(dir.path()).unwrap(), first.fingerprint);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(TLS_DIR).join(FINGERPRINT_FILE))
                .unwrap()
                .trim(),
            first.fingerprint
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(TLS_DIR).join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(read_fingerprint(tempfile::tempdir().unwrap().path()).is_err());
    }

    #[test]
    fn the_chain_certificate_is_served_only_for_its_names() {
        let dir = tempfile::tempdir().unwrap();
        let identity = load_or_create(dir.path(), vec!["localhost".into()]).unwrap();
        let ca = crate::ca::load_or_create(dir.path()).unwrap();
        let issued =
            crate::ca::issue_server_cert(&ca, &["nas.lan".to_owned(), "*.wild.example".to_owned()])
                .unwrap();
        let pinned = identity.resolver.pick(Some("nas.lan"));
        identity
            .install_chain(
                vec!["nas.lan".into(), "*.wild.example".into()],
                &issued.chain_pem,
                &issued.key_pem,
            )
            .unwrap();
        let chain = identity.resolver.pick(Some("NAS.lan."));
        assert!(!Arc::ptr_eq(&chain, &pinned));
        assert!(!Arc::ptr_eq(
            &identity.resolver.pick(Some("a.wild.example")),
            &pinned
        ));
        // No SNI (an IP), another name, or too many labels: the pinned cert.
        for sni in [None, Some("other.lan"), Some("a.b.wild.example")] {
            assert!(
                Arc::ptr_eq(&identity.resolver.pick(sni), &pinned),
                "{sni:?}"
            );
        }
        // The fingerprint a pairing link carries follows the served certificate.
        let leaf = CertificateDer::pem_slice_iter(issued.chain_pem.as_bytes())
            .next()
            .unwrap()
            .unwrap();
        // The chain leaf is pinned by its public key: a renewal under the same
        // key keeps the pairing valid.
        assert_eq!(
            identity.served_fingerprint(Some("nas.lan")),
            public_key_fingerprint(leaf.as_ref()).unwrap()
        );
        assert_ne!(
            identity.served_fingerprint(Some("nas.lan")),
            identity.fingerprint
        );
        assert_eq!(
            identity.served_fingerprint(Some("other.lan")),
            identity.fingerprint
        );
        assert_eq!(identity.served_fingerprint(None), identity.fingerprint);
        assert_eq!(identity.fingerprint, read_fingerprint(dir.path()).unwrap());
        // What a client verifies: the pin a link carries for a name matches the chain
        // leaf (its key hash, not the certificate hash `openssl x509 -fingerprint`
        // prints, which is a third value for the same certificate), the pin for an
        // IP address matches the pinned certificate, and neither pin fits the
        // other connection.
        use burrata_remote::Fingerprint;
        let by_name = Fingerprint::parse(&identity.served_fingerprint(Some("nas.lan"))).unwrap();
        let by_ip = Fingerprint::parse(&identity.served_fingerprint(None)).unwrap();
        let pinned_der = pinned.cert.first().unwrap();
        assert!(by_name.matches_certificate(leaf.as_ref()));
        assert!(Fingerprint::of_certificate(leaf.as_ref()).matches_certificate(leaf.as_ref()));
        assert!(by_ip.matches_certificate(pinned_der.as_ref()));
        assert!(!by_name.matches_certificate(pinned_der.as_ref()));
        assert!(!by_ip.matches_certificate(leaf.as_ref()));
        assert!(identity
            .install_chain(vec!["x".into()], &issued.chain_pem, &ca.cert_pem)
            .is_err());
        identity.clear_chain();
        assert!(Arc::ptr_eq(
            &identity.resolver.pick(Some("nas.lan")),
            &pinned
        ));
    }

    #[test]
    fn sans_include_loopback_and_the_listen_ip() {
        let sans = default_sans("192.168.1.5:8787".parse().unwrap(), &["nas.lan".into()]);
        for expected in ["localhost", "127.0.0.1", "192.168.1.5", "nas.lan"] {
            assert!(
                sans.iter().any(|san| san == expected),
                "{expected}: {sans:?}"
            );
        }
        let wildcard = default_sans("0.0.0.0:8787".parse().unwrap(), &[]);
        assert!(!wildcard.iter().any(|san| san == "0.0.0.0"));
    }
}
