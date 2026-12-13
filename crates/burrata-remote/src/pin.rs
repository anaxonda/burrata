//! Certificate pinning. The daemon's certificate is self-signed, so there is no
//! chain to validate; the client accepts exactly the certificate whose SHA-256
//! matches the fingerprint it was paired with (handshake signatures are still
//! verified, so the peer must hold the pinned key). A pin may also be the hash
//! of the certificate's public key, which survives renewal under the same key.
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    net::{TcpStream, ToSocketAddrs},
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint(pub [u8; 32]);

impl std::fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl std::fmt::Display for Fingerprint {
    /// `SHA256:AB:CD:..`, the form `burrata-daemon fingerprint` prints.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hex: Vec<String> = self.0.iter().map(|b| format!("{b:02X}")).collect();
        write!(f, "SHA256:{}", hex.join(":"))
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl Fingerprint {
    /// `SHA256:AB:CD..`, colon-separated or bare hex, any case.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let text = text
            .strip_prefix("SHA256:")
            .or_else(|| text.strip_prefix("sha256:"))
            .unwrap_or(text);
        let hex: String = text
            .chars()
            .filter(|c| !matches!(c, ':' | ' ' | '-'))
            .collect();
        if hex.len() != 64 || !hex.is_ascii() {
            return Err("a certificate fingerprint is 64 hexadecimal digits (SHA-256)".into());
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| "a certificate fingerprint is hexadecimal".to_string())?;
        }
        Ok(Self(out))
    }

    pub fn of_certificate(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    /// SHA-256 of the certificate's SubjectPublicKeyInfo: the pin that survives
    /// a renewal under the same key (a new leaf, the same key).
    pub fn of_public_key(der: &[u8]) -> Option<Self> {
        use x509_parser::prelude::*;
        let (_, cert) = X509Certificate::from_der(der).ok()?;
        Some(Self(
            Sha256::digest(cert.tbs_certificate.subject_pki.raw).into(),
        ))
    }

    /// Whether `der` is the pinned certificate or carries the pinned key.
    pub fn matches_certificate(&self, der: &[u8]) -> bool {
        Self::of_certificate(der) == *self
            || Self::of_public_key(der).is_some_and(|key| key == *self)
    }
}

#[derive(Debug)]
struct PinVerifier {
    /// `None` accepts any certificate and records it (the confirm-by-eye probe).
    pin: Option<Fingerprint>,
    seen: Mutex<Option<Fingerprint>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let seen = Fingerprint::of_certificate(end_entity.as_ref());
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen);
        match self.pin {
            Some(pin) if !pin.matches_certificate(end_entity.as_ref()) => {
                Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ))
            }
            _ => Ok(rustls::client::danger::ServerCertVerified::assertion()),
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn config_with(verifier: Arc<PinVerifier>) -> Result<rustls::ClientConfig, String> {
    let mut config = rustls::ClientConfig::builder_with_provider(verifier.provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// A client TLS configuration that accepts only the pinned certificate.
pub fn pinned_config(pin: Fingerprint) -> Result<rustls::ClientConfig, String> {
    config_with(Arc::new(PinVerifier {
        pin: Some(pin),
        seen: Mutex::new(None),
        provider: Arc::new(rustls::crypto::ring::default_provider()),
    }))
}

/// Connect to `host:port`, complete a TLS handshake without trusting anything
/// and return the certificate's fingerprint, so the user can compare it with
/// `burrata-daemon fingerprint` before pairing. Blocking; run it off the UI
/// thread. Nothing is sent over the connection.
pub fn probe_fingerprint(host: &str, port: u16) -> Result<Fingerprint, String> {
    let verifier = Arc::new(PinVerifier {
        pin: None,
        seen: Mutex::new(None),
        provider: Arc::new(rustls::crypto::ring::default_provider()),
    });
    let config = Arc::new(config_with(verifier.clone())?);
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|_| format!("cannot resolve {host}"))?
        .next()
        .ok_or_else(|| format!("cannot resolve {host}"))?;
    let mut tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(8))
        .map_err(|_| format!("cannot connect to {host}:{port}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(8)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(8)));
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|_| "invalid host name".to_string())?;
    let mut connection = rustls::ClientConnection::new(config, name).map_err(|e| e.to_string())?;
    while connection.is_handshaking() {
        connection
            .complete_io(&mut tcp)
            .map_err(|_| "the server did not complete a TLS handshake".to_string())?;
    }
    let _ = tcp.flush();
    let seen = *verifier.seen.lock().unwrap_or_else(|e| e.into_inner());
    seen.ok_or_else(|| "the server presented no certificate".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "SHA256:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";

    #[test]
    fn fingerprints_parse_in_every_form_and_round_trip() {
        let pin = Fingerprint::parse(FP).unwrap();
        assert_eq!(pin.to_string(), FP);
        assert_eq!(Fingerprint::parse(&FP.to_lowercase()).unwrap(), pin);
        let bare: String = FP.trim_start_matches("SHA256:").replace(':', "");
        assert_eq!(Fingerprint::parse(&bare).unwrap(), pin);
        assert!(Fingerprint::parse("abc").is_err());
        assert!(Fingerprint::parse(&"zz".repeat(32)).is_err());
    }

    fn leaf(names: &[&str], key: &rcgen::KeyPair) -> Vec<u8> {
        let mut params =
            rcgen::CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
                .unwrap();
        params.not_before = time::OffsetDateTime::now_utc() - time::Duration::days(1);
        params.self_signed(key).unwrap().der().to_vec()
    }

    #[test]
    fn a_key_pin_survives_renewal_under_the_same_key_but_not_a_new_key() {
        let key = rcgen::KeyPair::generate().unwrap();
        let first = leaf(&["box.example.ts.net"], &key);
        let renewed = leaf(&["box.example.ts.net", "extra.example"], &key);
        assert_ne!(first, renewed, "a renewal is a different certificate");
        let pin = Fingerprint::of_public_key(&first).unwrap();
        assert!(pin.matches_certificate(&first));
        assert!(
            pin.matches_certificate(&renewed),
            "same key, new leaf: still trusted"
        );
        let other = leaf(
            &["box.example.ts.net"],
            &rcgen::KeyPair::generate().unwrap(),
        );
        assert!(
            !pin.matches_certificate(&other),
            "a different key is refused"
        );
        // A whole-certificate pin still means exactly that certificate.
        let exact = Fingerprint::of_certificate(&first);
        assert!(exact.matches_certificate(&first) && !exact.matches_certificate(&renewed));
    }
}
