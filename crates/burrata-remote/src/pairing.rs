//! The pairing payload a Burrata app accepts, from a QR code or pasted text:
//!
//! - `burrata://pair?address=https%3A%2F%2F192.168.1.5%3A7878&code=ABCDEFGH&fp=SHA256%3A..`
//!   (printed by `burrata-daemon pair`; several `address` values allowed),
//! - a browser link `https://host:port/#pair=ABCDEFGH` (no fingerprint: the
//!   app shows the certificate fingerprint for the user to confirm),
//! - a bare code `ABCD-EFGH` (the user types the address).
use crate::pin::Fingerprint;
use serde::Serialize;

/// Same alphabet as the daemon's codes: no I, L, O, 0, 1.
const CODE_ALPHABET: &str = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;
const MAX_ADDRESSES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingPayload {
    /// Normalised origins (`https://host:port`), most reachable first.
    pub addresses: Vec<String>,
    /// One-time code, upper case without separators.
    pub code: String,
    pub fingerprint: Option<Fingerprint>,
}

/// Upper-case, drop separators, check length and alphabet.
pub fn normalize_code(text: &str) -> Result<String, String> {
    let code: String = text
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '\t'))
        .collect::<String>()
        .to_ascii_uppercase();
    // Owner pairing codes are 8 digits; guest and party codes use the letters.
    let numeric = code.chars().all(|c| c.is_ascii_digit());
    if code.len() != CODE_LEN || !(numeric || code.chars().all(|c| CODE_ALPHABET.contains(c))) {
        return Err(format!(
            "a pairing code has {CODE_LEN} digits (for example 1234 5678)"
        ));
    }
    Ok(code)
}

/// `https://host[:port]` (or `http://` for loopback only) reduced to its
/// origin. Userinfo, paths, queries and fragments are refused.
pub fn normalize_address(text: &str) -> Result<String, String> {
    let text = text.trim();
    let url = url::Url::parse(text).map_err(|_| "that is not a server address".to_string())?;
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or("that address has no host")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err("a server address is just https://host:port".into());
    }
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err("remote servers are reached over https only".into()),
        _ => return Err("a server address starts with https://".into()),
    }
    let port = url
        .port_or_known_default()
        .ok_or("that address has no port")?;
    Ok(format!("{}://{host}:{port}", url.scheme()))
}

impl PairingPayload {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("paste the pairing link or code".into());
        }
        // Pasted CLI output may carry other lines (and the browser link): the
        // app link, which also carries the fingerprint, wins over any other.
        let words = || text.split_whitespace();
        let link = words()
            .find(|word| word.starts_with("burrata://"))
            .or_else(|| {
                words().find(|word| word.starts_with("https://") || word.starts_with("http://"))
            });
        match link {
            Some(link) if link.starts_with("burrata://") => Self::from_app_link(link),
            Some(link) => Self::from_browser_link(link),
            None => Ok(Self {
                addresses: Vec::new(),
                code: normalize_code(text)?,
                fingerprint: None,
            }),
        }
    }

    fn from_app_link(link: &str) -> Result<Self, String> {
        let url = url::Url::parse(link).map_err(|_| "that is not a Burrata pairing link")?;
        if url.host_str() != Some("pair") {
            return Err("that is not a Burrata pairing link".into());
        }
        let mut addresses = Vec::new();
        let mut code = None;
        let mut fingerprint = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "address" => {
                    let address = normalize_address(&value)?;
                    if !addresses.contains(&address) {
                        addresses.push(address);
                    }
                }
                "code" => code = Some(normalize_code(&value)?),
                "fp" => fingerprint = Some(Fingerprint::parse(&value)?),
                _ => {}
            }
        }
        if addresses.is_empty() {
            return Err("the pairing link has no server address".into());
        }
        if addresses.len() > MAX_ADDRESSES {
            addresses.truncate(MAX_ADDRESSES);
        }
        Ok(Self {
            addresses,
            code: code.ok_or("the pairing link has no code")?,
            fingerprint,
        })
    }

    fn from_browser_link(link: &str) -> Result<Self, String> {
        let url = url::Url::parse(link).map_err(|_| "that is not a server link")?;
        let address = normalize_address(&format!(
            "{}://{}",
            url.scheme(),
            url.host_str()
                .map(|host| match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                })
                .ok_or("that link has no host")?
        ))?;
        let fragment = url.fragment().ok_or("that link has no pairing code")?;
        let mut code = None;
        let mut fingerprint = None;
        for (key, value) in url::form_urlencoded::parse(fragment.as_bytes()) {
            match key.as_ref() {
                "pair" => code = Some(normalize_code(&value)?),
                "fp" => fingerprint = Some(Fingerprint::parse(&value)?),
                _ => {}
            }
        }
        Ok(Self {
            addresses: vec![address],
            code: code.ok_or("that link has no pairing code")?,
            fingerprint,
        })
    }

    /// The link `burrata-daemon pair` prints.
    pub fn to_link(&self) -> String {
        let mut link = url::Url::parse("burrata://pair").expect("static url");
        {
            let mut query = link.query_pairs_mut();
            for address in &self.addresses {
                query.append_pair("address", address);
            }
            query.append_pair("code", &self.code);
            if let Some(fingerprint) = &self.fingerprint {
                query.append_pair("fp", &fingerprint.to_string());
            }
        }
        link.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "SHA256:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";

    #[test]
    fn app_link_round_trips_with_every_field() {
        let payload = PairingPayload {
            addresses: vec![
                "https://192.168.1.5:7878".into(),
                "https://[fd00::5]:7878".into(),
            ],
            code: "ABCDEFGH".into(),
            fingerprint: Some(Fingerprint::parse(FP).unwrap()),
        };
        let link = payload.to_link();
        assert!(link.starts_with("burrata://pair?address=https%3A%2F%2F192.168.1.5%3A7878"));
        assert_eq!(PairingPayload::parse(&link).unwrap(), payload);
        // Pasted with surrounding text, as the CLI prints it.
        let pasted = format!("Burrata app:\n{link}\nCertificate fingerprint: {FP}\n");
        assert_eq!(PairingPayload::parse(&pasted).unwrap(), payload);
        // The whole `burrata-daemon pair` output starts with the browser link.
        let whole =
            format!("https://10.0.0.9:7878/#pair=ABCDEFGH\n\nPairing code: ABCD-EFGH\n{pasted}");
        assert_eq!(PairingPayload::parse(&whole).unwrap(), payload);
    }

    #[test]
    fn browser_links_and_bare_codes() {
        let payload = PairingPayload::parse("https://10.0.0.2:7878/#pair=abcd-efgh").unwrap();
        assert_eq!(payload.addresses, vec!["https://10.0.0.2:7878"]);
        assert_eq!(payload.code, "ABCDEFGH");
        assert_eq!(payload.fingerprint, None);
        let bare = PairingPayload::parse(" abcd efgh ").unwrap();
        assert!(bare.addresses.is_empty());
        assert_eq!(bare.code, "ABCDEFGH");
        // The numeric code, and the browser link with the pinned fingerprint.
        assert_eq!(PairingPayload::parse("1234 5678").unwrap().code, "12345678");
        let pinned =
            PairingPayload::parse(&format!("https://10.0.0.2:7878/#pair=01234567&fp={FP}"))
                .unwrap();
        assert_eq!(pinned.code, "01234567");
        assert_eq!(pinned.fingerprint, Some(Fingerprint::parse(FP).unwrap()));
        // Default https port.
        let plain = PairingPayload::parse("https://music.example.com/#pair=ABCDEFGH").unwrap();
        assert_eq!(plain.addresses, vec!["https://music.example.com:443"]);
    }

    #[test]
    fn refuses_bad_payloads() {
        for bad in [
            "",
            "ABC",
            "ABCD-EFG0",
            "burrata://pair?code=ABCDEFGH",
            "burrata://pair?address=https%3A%2F%2Fa%3A1",
            "burrata://other?address=https%3A%2F%2Fa%3A1&code=ABCDEFGH",
            "burrata://pair?address=http%3A%2F%2F192.168.1.5%3A7878&code=ABCDEFGH",
            "burrata://pair?address=ftp%3A%2F%2Fa%3A1&code=ABCDEFGH",
            "burrata://pair?address=https%3A%2F%2Fu%3Ap%40a%3A1&code=ABCDEFGH",
            "burrata://pair?address=https%3A%2F%2Fa%3A1%2Fx&code=ABCDEFGH",
            "burrata://pair?address=https%3A%2F%2Fa%3A1&code=ABCDEFGH&fp=12",
            "https://10.0.0.2:7878/",
            "https://10.0.0.2:7878/#pair=short",
        ] {
            assert!(
                PairingPayload::parse(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    #[test]
    fn loopback_http_is_allowed_for_same_machine_daemons() {
        let payload = PairingPayload::parse(
            "burrata://pair?address=http%3A%2F%2F127.0.0.1%3A9000&code=ABCDEFGH",
        )
        .unwrap();
        assert_eq!(payload.addresses, vec!["http://127.0.0.1:9000"]);
    }
}
