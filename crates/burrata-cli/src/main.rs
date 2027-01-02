//! Thin CLI for the running Burrata app's local automation endpoint.
//!
//! The app writes an owner-only discovery file (`automation.json`, or the
//! read-scoped `automation-read.json`) holding a loopback URL and a bearer
//! token. This client reads it internally and never prints the token.

use burrata_core::safe_file;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

// Version negotiation shared with the daemon (std only, included so this
// client stays free of the core crate).
#[path = "../../burrata-core/src/api_version.rs"]
mod api_version;
mod background;
mod concerts;
mod detached;
mod owned_daemon;
mod playback;
mod terminal;

fn client_info() -> api_version::ClientInfo {
    api_version::ClientInfo {
        app_version: env!("BURRATA_APP_VERSION").to_owned(),
        build_id: env!("BURRATA_BUILD_ID").to_owned(),
        contract_version: api_version::CONTRACT_VERSION,
    }
}

const NOT_RUNNING: &str = "Burrata is not running or automation is disabled";
const READ_ONLY_REFUSAL: &str = "refused: this action is unavailable with --read-only";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
/// Discovery waits up to 60 s for a stalled source before answering with the
/// partial pages, then caches tracks; the client must outlast that.
const DISCOVERY_IO_TIMEOUT: Duration = Duration::from_secs(150);

/// Tools whose response can legitimately take longer than `IO_TIMEOUT`.
fn read_timeout_for(body: Option<&Value>) -> Duration {
    let tool = body
        .and_then(|b| b.get("tool").or_else(|| b.get("name")))
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(tool, "discover_music" | "search_source" | "search_tracks") {
        DISCOVERY_IO_TIMEOUT
    } else {
        IO_TIMEOUT
    }
}
const MAX_RESPONSE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Discovery {
    url: String,
    token: String,
}

/// Validated endpoint and the client-side access limit for its active credential.
#[derive(Debug, PartialEq)]
struct Endpoint {
    host: String,
    port: u16,
    base_path: String,
    /// SHA-256 of the daemon's certificate; `Some` means HTTPS to a remote
    /// daemon, pinned instead of CA-verified.
    pin: Option<[u8; 32]>,
    read_only: bool,
}

fn validate_address(url: &str) -> Result<(), String> {
    if url.len() > 4096
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains(['?', '#', '\\'])
    {
        return Err("invalid automation address".into());
    }
    Ok(())
}

fn parse_endpoint(url: &str) -> Result<Endpoint, String> {
    validate_address(url)?;
    let rest = url
        .strip_prefix("http://")
        .ok_or("automation URL must be plain http on loopback")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') || path.contains('?') || path.contains('#') {
        return Err("automation URL has unexpected components".into());
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, tail) = v6.split_once(']').ok_or("invalid automation URL")?;
        if h.parse::<std::net::Ipv6Addr>().is_err() || (!tail.is_empty() && !tail.starts_with(':'))
        {
            return Err("invalid IPv6 automation address".into());
        }
        (h.to_string(), tail.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !loopback {
        return Err("refusing to connect to a non-loopback automation URL".into());
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| "invalid automation port")?,
        None => 80,
    };
    if host.is_empty() || port == 0 {
        return Err("invalid automation host or port".into());
    }
    Ok(Endpoint {
        host,
        port,
        base_path: path.trim_end_matches('/').to_string(),
        pin: None,
        read_only: false,
    })
}

/// Parse a `--fingerprint` value (`SHA256:AB:CD..`, colon-separated or bare hex).
fn parse_fingerprint(text: &str) -> Result<[u8; 32], String> {
    let text = text.trim();
    let text = text
        .strip_prefix("SHA256:")
        .or_else(|| text.strip_prefix("sha256:"))
        .unwrap_or(text);
    let hex: String = text.chars().filter(|c| !matches!(c, ':' | ' ')).collect();
    if hex.len() != 64 || !hex.is_ascii() {
        return Err("--fingerprint must be a SHA-256 value (64 hex digits)".into());
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| "--fingerprint must be hexadecimal")?;
    }
    Ok(out)
}

/// `--url https://host:port[/path]` plus the pinned fingerprint. Plain http
/// is refused for remote hosts; there is no CA trust, only the pin.
fn parse_remote_endpoint(url: &str, pin: Option<[u8; 32]>) -> Result<Endpoint, String> {
    validate_address(url)?;
    if url.starts_with("http://") {
        return parse_endpoint(url);
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or("--url must start with https:// (or http:// for loopback)")?;
    let pin = pin.ok_or("--fingerprint SHA256:... is required for an https daemon (the certificate is self-signed and pinned)")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') || path.contains('?') || path.contains('#') || authority.is_empty() {
        return Err("--url has unexpected components".into());
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, tail) = v6.split_once(']').ok_or("invalid --url")?;
        if h.parse::<std::net::Ipv6Addr>().is_err() || (!tail.is_empty() && !tail.starts_with(':'))
        {
            return Err("invalid IPv6 automation address".into());
        }
        (h.to_string(), tail.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| "invalid port in --url")?,
        None => 443,
    };
    let base_path = if path.is_empty() || path == "/" {
        "/automation".to_string()
    } else {
        path.trim_end_matches('/').to_string()
    };
    if host.is_empty() || port == 0 {
        return Err("invalid automation host or port".into());
    }
    Ok(Endpoint {
        host,
        port,
        base_path,
        pin: Some(pin),
        read_only: false,
    })
}

// ---------- Connection (plain loopback or pinned TLS) ----------

enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Conn {
    fn set_read_timeout(&self, timeout: Duration) {
        let tcp = match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => &s.sock,
        };
        let _ = tcp.set_read_timeout(Some(timeout));
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => match s.read(buf) {
                // A peer that closes without close_notify after `Connection: close`.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
                other => other,
            },
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// Accepts exactly the certificate whose SHA-256 matches the pin. Handshake
/// signatures are still verified, so the peer must hold the pinned key.
#[derive(Debug)]
struct PinVerifier {
    pin: [u8; 32],
    /// Set when the server really presented a different certificate.
    mismatch: std::sync::Arc<std::sync::atomic::AtomicBool>,
    provider: std::sync::Arc<rustls::crypto::CryptoProvider>,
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
        use sha2::{Digest, Sha256};
        let seen = Sha256::digest(end_entity.as_ref());
        if seen.as_slice() == self.pin {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            self.mismatch
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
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

type PinFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;

fn tls_client_config(
    pin: [u8; 32],
) -> Result<(std::sync::Arc<rustls::ClientConfig>, PinFlag), String> {
    let mismatch = PinFlag::default();
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(PinVerifier {
            pin,
            mismatch: mismatch.clone(),
            provider,
        }))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((std::sync::Arc::new(config), mismatch))
}

const PIN_MISMATCH: &str = "TLS handshake failed: the daemon's certificate does not match --fingerprint (or it is not a Burrata daemon)";
const SERVER_RESTARTING: &str = "The server closed the connection during the TLS handshake: it may be restarting or unreachable. Try again in a few seconds.";

/// A failed handshake is a certificate problem only when the server really
/// presented a different certificate; a reset or EOF (a daemon restarting) is
/// not.
fn handshake_failure(mismatch_seen: bool, error: &std::io::Error) -> &'static str {
    let rejected_certificate = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|inner| {
            matches!(
                inner,
                rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure
                )
            )
        });
    if mismatch_seen || rejected_certificate {
        PIN_MISMATCH
    } else {
        SERVER_RESTARTING
    }
}

/// Connect to the endpoint: loopback TCP, or TCP + pinned TLS for a remote one.
fn connect(ep: &Endpoint) -> Result<Conn, CliError> {
    let unreachable = |msg: String| CliError::Unreachable(msg);
    let addrs = (ep.host.as_str(), ep.port)
        .to_socket_addrs()
        .map_err(|_| unreachable(NOT_RUNNING.to_string()))?;
    let addr: SocketAddr = match ep.pin {
        None => addrs
            .into_iter()
            .find(|a| a.ip().is_loopback())
            .ok_or_else(|| unreachable("no loopback address for automation host".into()))?,
        Some(_) => addrs
            .into_iter()
            .next()
            .ok_or_else(|| unreachable(format!("cannot resolve {}", ep.host)))?,
    };
    let tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| {
        unreachable(if ep.pin.is_some() {
            format!(
                "Cannot reach the server at {}:{}: it may be restarting or unreachable.",
                ep.host, ep.port
            )
        } else {
            NOT_RUNNING.to_string()
        })
    })?;
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let Some(pin) = ep.pin else {
        return Ok(Conn::Plain(tcp));
    };
    let name = rustls::pki_types::ServerName::try_from(ep.host.clone())
        .map_err(|_| unreachable("invalid host name in --url".into()))?;
    let (config, mismatch) = tls_client_config(pin).map_err(unreachable)?;
    let connection =
        rustls::ClientConnection::new(config, name).map_err(|e| unreachable(e.to_string()))?;
    let mut stream = rustls::StreamOwned::new(connection, tcp);
    // Finish the handshake now so a pin mismatch is reported clearly.
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).map_err(|error| {
            unreachable(
                handshake_failure(mismatch.load(std::sync::atomic::Ordering::SeqCst), &error)
                    .into(),
            )
        })?;
    }
    Ok(Conn::Tls(Box::new(stream)))
}

fn credential_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    const LIMIT: u64 = 16 * 1024;
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn valid_token(token: &str) -> bool {
    (1..=4096).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}

fn parse_discovery(bytes: &[u8]) -> Result<(Endpoint, String), String> {
    let d: Discovery =
        serde_json::from_slice(bytes).map_err(|_| "automation discovery file is malformed")?;
    if !valid_token(&d.token) {
        return Err("automation discovery file has no token".into());
    }
    Ok((parse_endpoint(&d.url)?, d.token))
}

fn default_data_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(x) => PathBuf::from(x),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("org.burrata.discovery"))
}

/// `--url` + `--token-file` (+ `--fingerprint` for https).
fn remote_endpoint(url: &str, g: &Globals) -> Result<(Endpoint, String), CliError> {
    let pin = g
        .fingerprint
        .as_deref()
        .map(parse_fingerprint)
        .transpose()
        .map_err(CliError::Usage)?;
    let mut ep = parse_remote_endpoint(url, pin).map_err(CliError::Usage)?;
    ep.read_only = g.read_only;
    let file = g
        .token_file
        .as_ref()
        .ok_or_else(|| CliError::Usage("--url needs --token-file".into()))?;
    let token = credential_bytes(file)
        .and_then(|bytes| {
            String::from_utf8(bytes).map_err(|_| std::io::ErrorKind::InvalidData.into())
        })
        .map_err(|e| CliError::Usage(format!("cannot read the token file: {}", e.kind())))?
        .trim()
        .to_string();
    if !valid_token(&token) {
        return Err(CliError::Usage(
            "the token file does not hold a token".into(),
        ));
    }
    Ok((ep, token))
}

fn resolve_endpoint(data_dir: &Path, read_only: bool) -> Result<(Endpoint, String), String> {
    let name = if read_only {
        "automation-read.json"
    } else {
        "automation.json"
    };
    let record = safe_file::read_record(&data_dir.join(name)).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound if read_only => "Read-only automation discovery file is missing. Check that read-only automation is enabled.".to_owned(),
        std::io::ErrorKind::NotFound => NOT_RUNNING.to_owned(),
        // These say in one sentence what is wrong and what to do.
        std::io::ErrorKind::Unsupported => error.to_string(),
        std::io::ErrorKind::PermissionDenied if error.raw_os_error().is_none() => error.to_string(),
        std::io::ErrorKind::PermissionDenied => format!("Permission denied reading {name}"),
        kind => format!("Cannot read {name} ({kind})"),
    })?;
    let (mut endpoint, token) = parse_discovery(record.to_string().as_bytes())?;
    endpoint.read_only = read_only;
    // Only a separate player's file has a value for its window.
    let player = safe_file::read_record(&data_dir.join("automation.json"))
        .is_ok_and(|full| full["windowToken"].is_string());
    if player {
        prove_player(&endpoint, &token)?;
    }
    Ok((endpoint, token))
}

/// A separate player's file outlives a crash, and another program may then listen on its port:
/// the listener proves that it holds the token before the token is sent to it.
fn prove_player(ep: &Endpoint, token: &str) -> Result<(), String> {
    use burrata_daemon::local_credential::{self, LocalCredential, TOOL_HELLO};
    let value = LocalCredential::from_value(token.to_owned()).ok_or(NOT_RUNNING)?;
    let nonce = local_credential::nonce()?;
    let mut stream = connect(ep).map_err(|e| e.message().to_string())?;
    stream.set_read_timeout(Duration::from_secs(5));
    let request = format!(
        "GET /v1/window/hello?nonce={} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        local_credential::nonce_text(&nonce),
        ep.host,
        ep.port
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|_| NOT_RUNNING)?;
    let mut raw = Vec::new();
    stream
        .take(16 * 1024)
        .read_to_end(&mut raw)
        .map_err(|_| NOT_RUNNING)?;
    let (_, reply) = parse_http_response(&raw).map_err(|_| NOT_RUNNING)?;
    let build = local_credential::hello_build(&reply["server"]);
    let field = if ep.read_only {
        "readProof"
    } else {
        "toolProof"
    };
    let proof = reply[field].as_str().unwrap_or_default();
    value
        .verifies(TOOL_HELLO, &nonce, ep.port, &build, proof)
        .then_some(())
        .ok_or_else(|| NOT_RUNNING.to_owned())
}

// ---------- HTTP ----------

fn http(
    ep: &Endpoint,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let mut stream = connect(ep).map_err(|e| e.message().to_string())?;
    stream.set_read_timeout(read_timeout_for(body));
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {token}\r\nAccept: application/json\r\n{}: {}\r\nConnection: close\r\n",
        ep.base_path,
        ep.host,
        ep.port,
        api_version::CLIENT_HEADER,
        client_info().header_value()
    );
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&payload);
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("request failed: {}", e.kind()))?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("response failed: {}", e.kind()))?;
    if raw.len() > MAX_RESPONSE {
        return Err("response exceeded size limit".into());
    }
    let (status, value) = parse_http_response(&raw)?;
    check_server_version(&raw, status, &value)?;
    Ok((status, value))
}

/// The server's `X-Burrata-Server` header, from the raw response head.
fn server_header(raw: &[u8]) -> Option<api_version::ServerInfo> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(api_version::SERVER_HEADER)
            .then(|| api_version::ServerInfo::parse(value.trim()))
            .flatten()
    })
}

/// Refuse a server this client cannot work with ("update needed (server X,
/// client Y)") and warn once when the two merely differ.
fn check_server_version(raw: &[u8], status: u16, body: &Value) -> Result<(), String> {
    if status == 426 {
        return Err(body["error"]["message"]
            .as_str()
            .unwrap_or("Update needed: this client is too old for the server.")
            .to_string());
    }
    let Some(server) = server_header(raw) else {
        return Ok(());
    };
    match api_version::check(&client_info(), &server) {
        api_version::Compatibility::Compatible => {}
        api_version::Compatibility::UpdateNeeded(message) => return Err(message),
        api_version::Compatibility::Warning(message) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| eprintln!("warning: {}", display_text(&message, 1024)));
        }
    }
    Ok(())
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Value), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    if split > 64 * 1024 {
        return Err("HTTP headers too large".into());
    }
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let mut first = lines
        .next()
        .ok_or("missing HTTP status")?
        .split_whitespace();
    if !matches!(first.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err("malformed HTTP response".into());
    }
    let status = first
        .next()
        .and_then(|word| word.parse::<u16>().ok())
        .filter(|n| (100..600).contains(n))
        .ok_or("malformed HTTP status")?;
    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or("malformed HTTP header")?;
        if key.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.trim().eq_ignore_ascii_case("chunked") {
                return Err("unsupported HTTP transfer encoding".into());
            }
            chunked = true;
        } else if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err("ambiguous HTTP body length".into());
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "invalid HTTP body length")?,
            );
        }
    }
    let mut body = raw[split + 4..].to_vec();
    if length.is_some_and(|n| chunked || n != body.len()) {
        return Err("incorrect HTTP body length".into());
    }
    if chunked {
        body = dechunk(&body)?;
    }
    let value = serde_json::from_slice(&body).map_err(|_| "response was not valid JSON")?;
    Ok((status, value))
}

// Shared by bounded JSON responses and the incremental event reader.
// Incomplete data needs another read. Malformed framing ends the request.
fn chunk(data: &[u8]) -> Result<Option<(&[u8], usize)>, String> {
    let Some(eol) = data.windows(2).position(|w| w == b"\r\n") else {
        if data.len() > 8192 {
            return Err("bad chunk header".into());
        }
        return Ok(None);
    };
    if eol > 8192 {
        return Err("bad chunk header".into());
    }
    let header = std::str::from_utf8(&data[..eol]).map_err(|_| "bad chunk size")?;
    let size = usize::from_str_radix(header.split(';').next().unwrap_or_default().trim(), 16)
        .map_err(|_| "bad chunk size")?;
    if size > MAX_RESPONSE {
        return Err("chunk exceeded size limit".into());
    }
    let start = eol + 2;
    let end = start + size;
    if data.len() < end + 2 {
        return Ok(None);
    }
    if &data[end..end + 2] != b"\r\n" {
        return Err("bad chunk delimiter".into());
    }
    Ok(Some((&data[start..end], end + 2)))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some((payload, consumed)) = chunk(data)? {
        data = &data[consumed..];
        if payload.is_empty() {
            return if data.is_empty() {
                Ok(out)
            } else {
                Err("unexpected bytes after final chunk".into())
            };
        }
        out.extend_from_slice(payload);
    }
    Err("truncated chunked body".into())
}

const UNAUTHORIZED: &str = "unauthorized: the automation credentials were rejected";

/// Interpret a call response envelope: Ok(result) or Err(message).
fn interpret_call(status: u16, body: &Value) -> Result<Value, String> {
    if status == 401 {
        return Err(UNAUTHORIZED.into());
    }
    if body["isError"].as_bool() == Some(true) {
        let e = &body["structuredContent"]["error"];
        let code = e["code"].as_str().unwrap_or("ERROR");
        let msg = e["message"]
            .as_str()
            .or_else(|| body["content"][0]["text"].as_str())
            .unwrap_or("tool call failed");
        return Err(format!("{code}: {msg}"));
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    match body.pointer("/structuredContent/result") {
        Some(r) => Ok(r.clone()),
        None => Err("unexpected response shape".into()),
    }
}

// ---------- Event stream (SSE) ----------

/// Incremental Server-Sent Events parser: feed raw body bytes, get the
/// `data:` payload of every completed event (blank-line terminated). Comment
/// lines (`:heartbeat`), `id:` and `event:` fields are ignored; multi-line data
/// is joined with `\n` per the SSE spec.
#[derive(Default)]
struct SseParser {
    buffer: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data
                    .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            }
        }
        out
    }
}

/// Decode `Transfer-Encoding: chunked` incrementally.
#[derive(Default)]
struct ChunkDecoder {
    buffer: Vec<u8>,
    done: bool,
}

impl ChunkDecoder {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buffer.extend_from_slice(bytes);
        let mut out = Vec::new();
        while !self.done {
            let Some((payload, consumed)) = chunk(&self.buffer)? else {
                break;
            };
            self.done = payload.is_empty();
            out.extend_from_slice(payload);
            self.buffer.drain(..consumed);
        }
        Ok(out)
    }
}

/// One output line for an event JSON.
fn format_event_line(data: &str, format: Format) -> String {
    match (format, serde_json::from_str::<Value>(data)) {
        (Format::Json, _) => data.to_string(),
        (_, Ok(v)) => format!(
            "{} {} {}",
            v["seq"],
            display_text(v["name"].as_str().unwrap_or("?"), 128),
            v["payload"]
        ),
        (_, Err(_)) => display_text(data, 4096),
    }
}

fn events_path(names: Option<&str>) -> Result<String, String> {
    let mut path = "/events".to_string();
    if let Some(names) = names {
        if !names
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:,*/".contains(c))
        {
            return Err("--names may only contain letters, digits and - _ . : , * /".into());
        }
        path.push_str(&format!("?names={names}"));
    }
    Ok(path)
}

/// Stream `GET /events` and print one line per event until the server closes
/// the connection or the process is interrupted (Ctrl-C ends the process).
fn stream_events(
    ep: &Endpoint,
    token: &str,
    names: Option<&str>,
    format: Format,
) -> Result<(), CliError> {
    let path = events_path(names)?;
    let mut stream = connect(ep)?;
    let request = format!(
        "GET {}{path} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {token}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        ep.base_path, ep.host, ep.port
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| CliError::Unreachable(format!("request failed: {}", e.kind())))?;
    let mut head = Vec::new();
    let mut chunked = false;
    let mut decoder = ChunkDecoder::default();
    let mut parser = SseParser::default();
    let mut header_done = false;
    let stdout = std::io::stdout();
    let mut buf = [0u8; 8192];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) => {
                return Err(CliError::Unreachable(format!(
                    "event stream failed: {}",
                    e.kind()
                )))
            }
        };
        let mut body: Vec<u8> = Vec::new();
        if header_done {
            body.extend_from_slice(&buf[..n]);
        } else {
            head.extend_from_slice(&buf[..n]);
            let Some(split) = head.windows(4).position(|w| w == b"\r\n\r\n") else {
                if head.len() > 64 * 1024 {
                    return Err(CliError::Unreachable("malformed HTTP response".into()));
                }
                continue;
            };
            let text = String::from_utf8_lossy(&head[..split]).to_ascii_lowercase();
            let status: u16 = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| CliError::Unreachable("malformed HTTP status".into()))?;
            if status == 401 {
                return Err(CliError::Tool(
                    "unauthorized: the automation credentials were rejected".into(),
                ));
            }
            if status != 200 {
                return Err(CliError::Tool(format!(
                    "event stream refused: HTTP {status} (does this Burrata build support events?)"
                )));
            }
            chunked = text.contains("transfer-encoding: chunked");
            header_done = true;
            body.extend_from_slice(&head[split + 4..]);
        }
        let body = if chunked {
            decoder.feed(&body).map_err(CliError::Unreachable)?
        } else {
            body
        };
        for data in parser.feed(&body) {
            let mut out = stdout.lock();
            if writeln!(out, "{}", format_event_line(&data, format)).is_err() {
                return Ok(()); // closed pipe
            }
            let _ = out.flush();
        }
        if chunked && decoder.done {
            return Ok(());
        }
    }
}

// ---------- Errors ----------

/// Exit codes: 0 ok, 2 usage, 3 app unreachable, 4 tool error.
#[derive(Debug, PartialEq)]
enum CliError {
    Usage(String),
    Unreachable(String),
    Tool(String),
}

impl CliError {
    fn code(&self) -> i32 {
        match self {
            CliError::Usage(_) => 2,
            CliError::Unreachable(_) => 3,
            CliError::Tool(_) => 4,
        }
    }
    fn message(&self) -> &str {
        match self {
            CliError::Usage(m) | CliError::Unreachable(m) | CliError::Tool(m) => m,
        }
    }
}

impl From<String> for CliError {
    fn from(s: String) -> Self {
        CliError::Usage(s)
    }
}
impl From<&str> for CliError {
    fn from(s: &str) -> Self {
        CliError::Usage(s.to_string())
    }
}

// ---------- Requests ----------

#[derive(Debug, PartialEq, Clone, Default)]
struct Call {
    tool: String,
    args: Value,
    /// Envelope-level fields (siblings of `name` and `arguments`):
    /// `dryRun` and `confirmationToken` of a remote two-step deletion.
    envelope: Map<String, Value>,
}

/// Parse `--arg key=value`: value is JSON when it parses as such, else a string.
fn parse_kv(s: &str) -> Result<(String, Value), String> {
    let (k, v) = s.split_once('=').ok_or("--arg expects key=value")?;
    if k.is_empty() {
        return Err("--arg key is empty".into());
    }
    let value = match serde_json::from_str::<Value>(v) {
        Ok(j) if !v.trim().is_empty() => j,
        _ => Value::String(v.to_string()),
    };
    Ok((k.to_string(), value))
}

fn build_generic(tool: &str, json_arg: Option<&str>, kvs: &[String]) -> Result<Call, String> {
    let mut map = match json_arg {
        Some(j) => match serde_json::from_str::<Value>(j).map_err(|e| format!("--json: {e}"))? {
            Value::Object(m) => m,
            _ => return Err("--json must be a JSON object".into()),
        },
        None => Map::new(),
    };
    for kv in kvs {
        let (k, v) = parse_kv(kv)?;
        map.insert(k, v);
    }
    Ok(Call {
        tool: tool.to_string(),
        args: Value::Object(map),
        envelope: Map::new(),
    })
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Format {
    Json,
    Compact,
    Table,
}

fn parse_format(v: &str) -> Result<Format, String> {
    match v {
        "json" => Ok(Format::Json),
        "compact" => Ok(Format::Compact),
        "table" => Ok(Format::Table),
        _ => Err("--format must be json, compact or table".into()),
    }
}

/// How a result is turned into rows.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Shape {
    Tracks,
    Queue,
    History,
    Playlists,
    Stations,
    Jobs,
    ArtistSearch,
    Releases,
    Collabs,
    Entities,
    Discover,
    Popular,
    Record,
}

impl Shape {
    fn default_fields(self) -> &'static [&'static str] {
        match self {
            Shape::Tracks => &["id", "artist", "title", "album", "durationSeconds"],
            Shape::Queue => &[
                "entryId",
                "pauseAfter",
                "id",
                "artist",
                "title",
                "durationSeconds",
            ],
            Shape::History => &["playedAt", "track.artist", "track.title", "provider"],
            Shape::Playlists => &[
                "playlist.id",
                "playlist.name",
                "playlist.trackCount",
                "sourceProvider",
            ],
            Shape::Stations => &["id", "name", "provider", "country", "codec"],
            Shape::Jobs => &["id", "state", "progress", "track.artist", "track.title"],
            Shape::ArtistSearch => &["ref", "name", "artistType", "country", "disambiguation"],
            Shape::Releases => &["ref", "title", "year", "primaryType", "trackCount", "label"],
            Shape::Collabs => &["date", "credits", "description"],
            Shape::Entities => &["id", "kind", "name", "artist", "trackCount"],
            Shape::Discover => &["sourceId", "kind", "id", "title", "subtitle"],
            Shape::Popular => &["rank", "artist", "title", "firstReleased", "listeners"],
            Shape::Record => &[],
        }
    }
}

#[derive(Debug, PartialEq, Clone)]
struct Query {
    call: Call,
    shape: Shape,
    /// The tool pages itself via offset/limit; otherwise results are sliced locally.
    server_paged: bool,
    /// Key to unwrap from the result before rendering.
    unwrap: Option<&'static str>,
    mutating: bool,
}

#[derive(Debug, PartialEq, Clone)]
enum ArtistTarget {
    Name(String),
    Ref { provider: String, id: String },
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Section {
    Overview,
    Discography,
    Tracks,
    Collaborations,
    History,
}

#[derive(Debug, PartialEq, Clone)]
struct ArtistReq {
    target: ArtistTarget,
    section: Section,
    cursor: Option<String>,
    release_type: Option<String>,
}

#[derive(Debug, PartialEq, Clone)]
struct ReleaseReq {
    artist: ArtistTarget,
    provider: String,
    id: String,
    editions: bool,
    cursor: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Action {
    Help,
    Version,
    Tools,
    Terminal(terminal::Options),
    Start(background::Start),
    Stop,
    Now,
    Events(Option<String>),
    Call(Call),
    Concerts(concerts::Request),
    Query(Query),
    ResolvePlayback(playback::Selection),
    Artist(ArtistReq),
    Release(ReleaseReq),
}

#[derive(Debug, Clone)]
struct Globals {
    raw: bool,
    read_only: bool,
    data_dir: Option<PathBuf>,
    url: Option<String>,
    token_file: Option<PathBuf>,
    fingerprint: Option<String>,
    format: Format,
    fields: Option<Vec<String>>,
    limit: Option<u64>,
    offset: Option<u64>,
}

struct Parsed {
    action: Action,
    g: Globals,
}

const USAGE: &str = "usage: burrata-cli [global options] <command> [args]
       burrata-cli --version | -V
global options:
  --format json|compact|table   output format (default compact: one line per item)
  --fields a,b,c                columns/fields to show (dotted paths, e.g. track.title)
  --limit N  --offset N         page size and start (default limit 25)
  --raw                         print the untouched tool result as one JSON line
  --read-only                   use the read-scoped credential; refuse mutating commands
  --data-dir DIR                discovery directory (or BURRATA_DATA_DIR)
  --url https://HOST:PORT       talk to a remote burrata-daemon instead of the local one;
  --token-file F                needs a device token file (burrata-daemon token create --out)
  --fingerprint SHA256:AB:..    and the pinned certificate fingerprint (burrata-daemon fingerprint)
data and browsing commands:
  library [QUERY] [--view library|favorites|shortlist|collections] [--collection ID]
          [--sort FIELD[:asc|desc]] [--availability all|local|not-local|missing]
          [--provider P] [--min-duration S] [--max-duration S] [--kind artist|album]
          [--release-from DATE] [--release-to DATE]   songs only, inclusive YYYY, YYYY-MM or YYYY-MM-DD
  artist <name|provider:id> [--section overview|discography|tracks|collaborations|history]
          [--cursor C] [--type album|ep|single|...]
  album|release <provider:id> --artist <name|ref> [--editions] [--cursor C]
  album|release <title>       saved library albums matching a title
  playlists | playlist <id> [--snapshot ID]
  history [QUERY] [--artist NAME] [--provider P] [--station ID] [--from DATE] [--to DATE]
          [--sort newest|oldest|FIELD[:dir]] [--availability all|downloaded|not-downloaded]
          [--min-duration S] [--max-duration S]
  radio | radio search <q> [--country C] [--tag T] | radio info <id>
  concerts artists QUERY | concerts venues ARTIST_ID [QUERY]
  concerts shows ARTIST_ID [--year YYYY|--date YYYY-MM-DD] [--venue ID] [--cursor C]
  concerts show ARTIST_ID YYYY-MM-DD SHOW_ID [--setlist]
  concerts songs ARTIST_ID QUERY [--viewed-shows DATE=SHOW_ID,...]
  popular --from YEAR --to YEAR [--country DE] [--genre G] [--type album|ep|single|all] [--compilations]
  servers [status|list [library|downloads|device]] | servers link <library|downloads|device> <link-or-number> | --tailnet <name> [--name N] [--fingerprint SHA256:..] | servers unlink <library|downloads> | servers unlink device <peer> | servers access <peer>   (device: sync with a server; this device only dials out)
  download --on-server [--source S] [--album|--playlist] ID...  use the desktop download link (S: best, slskd, youtube, bandcamp, soundcloud, monochrome)
  downloads [--on-server] [--status queued|downloading|completed|failed|cancelled|interrupted|missing] [--source P] [--artist A] [--album A] [--format EXT] [--since RFC3339] [--query TEXT] | downloads clean [--dry-run]   download jobs or linked operations; clean removes the records of failed, cancelled and missing downloads (files are kept)
  soulseek-share [off|library|chosen [TRACK_ID...]|add TRACK_ID...|remove TRACK_ID...] [--dry-run]   what is shared on Soulseek (hard links; default off)
  download-server             the linked download server: name, address, reachable
  download-sources --source S ID   matches the linked server can fetch for a track (S: monochrome, slskd, youtube, soundcloud, bandcamp)
  settings get [key]          app settings (host paths hidden), or one setting
  note list [TEXT] [--kind artist|album|track|playlist|playlist_entry]   (also: notes)
  bookmarks list [TEXT] [--track ID]   seek-bar bookmarks
  watches [list]              Soulseek download watches
  deps                        yt-dlp, ffmpeg, ffprobe and JavaScript runtime check
  roots [list]                music folder roots; roots ls <rootId> [relativePath] lists sub-folders;
                              roots scan-status <jobId>
  files check                 are the registered library files where they should be
  youtube [status]            yt-dlp / YouTube support state; youtube check [--channel recommended|stable|nightly]
  youtube diagnose [url]      why YouTube might not work
  lyrics search               search lyric candidates
  transcript <videoId>        caption transcript of the YouTube video that is playing
  analysis loudness-status <jobId> | waveform <jobId>|<assetId> <bins> | selected-status asset|stream <jobId>
  detections [trackId]        songs detected inside a long recording
  portable export <playlistId> [--purpose P] [--preview]   portable M3U8 text of a playlist; portable history [--preview] [--file N --snapshot S]
  portable resolve <trackId>  playable source remembered by an imported portable track
  portable local              playlist files found in the playlist folders (by id)
  mirror get <playlistId> | mirror history | bindings [spotify|youtube]
  backup status [jobId]       the running (or a given) backup or restore job
  backup estimate [--media]   size estimate; backup list: scheduled backups; backup schedule: the schedule
  backup inspect <path>       verify an archive (returns a previewId); backup restore-preview <previewId> --mode M --components a,b
  files relocate-preview <oldRoot> <newRoot>   where moved files would be re-linked
  files undo-info             the last relocation batch that can be undone
  note get <target>           one note, or note get --track <trackId> [--playlist ID --position N]
                              for every note that applies to a track, most specific first
  search <q> [--source a,b] [--kind artist,album,...] [--cursor C] [--page N]
  queue | track <id> | status | now
  tui [--control] [--line]      browse in the terminal (read-only unless --control)
  tui --start-local PROFILE [--daemon PATH] [--audio] [--control] [--line]
                               run an owned loopback daemon in a new profile
  start [--daemon PATH] [--no-audio]
                               run Burrata's daemon in the background on the existing library; it quits
                               after 30 minutes with nothing playing or downloading
  stop                         quit a daemon started with `start`
commands requiring control, management or cache writes (refused with --read-only):
  release by ID, artist overview/tracks and search --source write to the library cache
  sync status | sync pair <address> [code] [--fingerprint SHA256:..] | sync start <device> [--categories library,history,settings,connections] [--dry-run] | sync accept|decline [device] [--replace-identity] | sync confirm <device> [code] [--replace-identity] | sync approve <device-id-or-fingerprint> | sync allow-hub <hub> <provider>... | sync forget-removal <device> | sync now | sync stop <device> | sync remove <device> | sync restore <kind> <key> | sync use-connections <provider>...
  server guests [JSON]        read guest access or pass set_guest_access arguments
  server party [JSON]         read party status or pass set_party_settings arguments
  lyrics [show]               load and cache the playing track’s lyrics
  lyrics export [--mode text|lrc]     export lyrics with Manage permission
  play | resume | pause [--fade] | next | prev | volume <0-100> | radio play <id>
  pause-after [QUEUE_ENTRY_ID | --clear]   pause once after this track or a queue occurrence
  play TRACK_ID...                            play exact IDs in order
  play --playlist PLAYLIST_ID                play a saved playlist in order (up to 500 tracks)
  play --query TITLE [--artist ARTIST]       play one unambiguous exact library match
  queue add TRACK_ID... | queue next TRACK_ID...   add to the back or front of Next up
  playlist <id> move <from> <to> [--dry-run]     reorder (0-based positions)
  playlist <id> remove <trackId>... [--dry-run]  remove tracks (ids as listed by playlist <id>)
  note set <target> --body TEXT [--at SECONDS]   create or replace the note of a target
  note delete <target> [--dry-run]               delete a note
      (track notes: --version-only binds the note to that one source version, on get/set/delete;
       artist/album notes: --musicbrainz-id <uuid> keys the note by MusicBrainz id, names still work)
  bookmarks update <id> [--name N] [--note T] [--dry-run]   rename or annotate a bookmark
  bookmarks delete <id> [--dry-run]              delete a bookmark
  roots add <path> | roots remove <rootId> [--dry-run]   register or drop a music folder root
  roots scan <rootId> [--dry-run] | roots scan-cancel <jobId>   index a root in the background
  backup create [path] [--media] [--dry-run]    back up library, settings and history (poll: backup status)
  backup cancel <jobId> | backup schedule-set [--enable|--disable] [--dest DIR] [--interval daily|weekly|custom]
                        [--days N] [--media|--no-media] [--keep-daily N] [--keep-weekly N] [--dry-run]
  backup restore <previewId> --mode merge|replace --components a,b,c [--token T] [--dry-run]
                        destructive, local only: --dry-run first, then repeat with the planned.confirmationToken it prints
  youtube update [--channel C] [--dry-run] | youtube rollback [--dry-run] | youtube auto-update on|off [--dry-run]
  lyrics select <scopeId> <candidateId> | lyrics translate <sourceHash> [--from N --to N] [--fallback]
  lyrics export --mode embed --source-hash H [--dry-run]    write the lyrics into the audio file's tags
  analysis loudness <assetId>... [--album] [--dry-run] | analysis loudness-cancel <jobId>
  analysis waveform-start <assetId> <bins> [--dry-run] | analysis waveform-cancel <jobId>
  analysis selected asset|stream --metrics bpm,key <id>... [--dry-run] | selected-cancel <kind> <jobId>
  analysis apply asset|stream <jobId> <id> --metrics bpm,key [--replace bpm,key] [--dry-run]
  detections on|off [trackId] [--dry-run]   | review <assetId> <field>... [--dry-run]
  portable import-preview <file> [--mode M] [--target ID] [--name N]   preview an import (nothing changes)
  portable import <file> --preview-id P --hash H [--name N] [--folder F] [--dry-run]
  portable local-import <fileId> [--refresh] [--dry-run]
  mirror set <playlistId> [--included true|false] [--dj-xml true|false] [--dry-run]
  mirror history-set <days|all> [--dry-run] | mirror sync [--dry-run] | mirror resume <playlistId> [--dry-run]
  hierarchy-save <file.json> [--dry-run] | bindings write-sync <provider> on|off [--dry-run]
  reset settings|history|factory [--dry-run] [--token T] [--confirm RESET]
                        destructive, local only: --dry-run first, then repeat with the planned.confirmationToken it prints
                        (factory also needs --confirm RESET and restarts the daemon)
  prefs [get] | prefs shortcut <slot> [playlistId] | prefs binding <slot> <keys> | prefs favorites <playlistId>  [--dry-run]
  files locate <trackId> <assetId> <path> [--dry-run]   re-point a missing file at a copy
  files forget <trackId> <assetId> [--dry-run]          drop the record of a gone file
  files relocate <oldRoot> <newRoot> [--dry-run]        re-link files after a folder moved
  files undo-relocate [--dry-run]                       undo the last relocation
  files remove-missing-downloads [trackId] [--dry-run]  drop Downloads entries whose files are gone
  watches queue <trackId> [--profile source|mp3] [--lossless] [--dry-run]
  watches pause|resume|check|cancel <id> [--dry-run]
  settings set key=value... [--dry-run]          change settings (numbers, true/false, JSON or text values;
                                                 validated like the Settings page; needs manage access)
  (target: track <trackId> | album <trackId> | album --album T --artist A | artist <name>
   | playlist <id> | entry <playlistId> <position>; notes are read below)
other:
  tools                       list automation tools
  events [--names a,b]        stream app events (Server-Sent Events) until Ctrl-C;
                              --format json prints each event as one JSON line,
                              compact (default) prints `seq name payload`
  call <tool> [--json JSON] [--arg key=value ...] [--dry-run] [--confirmation-token T]
                              --dry-run and --confirmation-token are the envelope
                              fields of a remote two-step deletion (admin token):
                              `call cancel_download --arg jobId=J --dry-run` prints a
                              confirmationToken; repeat without --dry-run and with
                              --confirmation-token. (A tool's own dryRun argument is
                              still --arg dryRun=true.)
  help
exit codes: 0 ok, 2 usage, 3 app not running/unreachable, 4 tool error";

const DEFAULT_LIMIT: u64 = 25;

fn parse_num(flag: &str, v: &str, min: u64) -> Result<u64, String> {
    v.parse::<u64>().ok().filter(|n| *n >= min).ok_or_else(|| {
        if min >= 1 {
            format!("{flag} must be a positive integer")
        } else {
            format!("{flag} must be a non-negative integer")
        }
    })
}

#[derive(Debug, Default)]
struct Opts {
    pos: Vec<String>,
    vals: std::collections::HashMap<String, String>,
    flags: std::collections::HashSet<String>,
}

impl Opts {
    fn val(&self, k: &str) -> Option<&str> {
        self.vals.get(k).map(|s| s.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
    fn pos_text(&self) -> Option<String> {
        let t = self.pos.join(" ");
        (!t.trim().is_empty()).then_some(t)
    }
}

fn parse_opts(rest: &[String], valued: &[&str], bools: &[&str]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if valued.contains(&a) {
            let v = rest
                .get(i + 1)
                .ok_or_else(|| format!("{a} needs a value"))?;
            o.vals.insert(a.to_string(), v.clone());
            i += 2;
        } else if bools.contains(&a) {
            o.flags.insert(a.to_string());
            i += 1;
        } else if a.starts_with("--") {
            return Err(format!("unknown option: {a}"));
        } else {
            o.pos.push(rest[i].clone());
            i += 1;
        }
    }
    Ok(o)
}

fn page_args(g: &Globals, default: u64, max: u64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "limit".into(),
        json!(g.limit.unwrap_or(default).clamp(1, max)),
    );
    if let Some(o) = g.offset.filter(|o| *o > 0) {
        m.insert("offset".into(), json!(o));
    }
    m
}

fn query(
    tool: &str,
    args: Map<String, Value>,
    shape: Shape,
    server_paged: bool,
    unwrap: Option<&'static str>,
) -> Action {
    Action::Query(Query {
        call: Call {
            tool: tool.into(),
            args: Value::Object(args),
            ..Default::default()
        },
        shape,
        server_paged,
        unwrap,
        mutating: false,
    })
}

/// `playlist <id> move <from> <to>`: 0-based positions as listed by `playlist <id>`.
fn parse_playlist_move(id: &str, o: &Opts) -> Result<Action, String> {
    let pos = |i: usize, what: &str| -> Result<u64, String> {
        o.pos
            .get(i)
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| format!("playlist move needs a {what} position (a whole number)"))
    };
    if o.pos.len() != 4 {
        return Err("usage: playlist <id> move <from> <to> [--dry-run]".into());
    }
    let mut args = json!({"playlistId": id, "from": pos(2, "from")?, "to": pos(3, "to")?});
    if o.has("--dry-run") {
        args["dryRun"] = json!(true);
    }
    if let Some(digest) = o.val("--expect-digest") {
        args["expectedDigest"] = json!(digest);
    }
    Ok(mutating("move_playlist_entry", args))
}

/// `playlist <id> remove <trackId>...`.
fn parse_playlist_remove(id: &str, o: &Opts) -> Result<Action, String> {
    let ids: Vec<&String> = o.pos.iter().skip(2).collect();
    if ids.is_empty() {
        return Err("usage: playlist <id> remove <trackId>... [--dry-run]".into());
    }
    let mut args = json!({"playlistId": id, "trackIds": ids});
    if o.has("--dry-run") {
        args["dryRun"] = json!(true);
    }
    Ok(mutating("remove_playlist_entries", args))
}

/// `note <list|get|set|delete> ...`; see the usage text for target syntax.
fn parse_note(rest: &[String], g: &Globals) -> Result<Action, String> {
    let (verb, rest) = rest
        .split_first()
        .ok_or("note needs list, get, set or delete")?;
    let o = parse_opts(
        rest,
        &[
            "--kind",
            "--body",
            "--at",
            "--track",
            "--artist",
            "--album",
            "--playlist",
            "--position",
            "--occurrence",
            "--musicbrainz-id",
        ],
        &["--dry-run", "--version-only"],
    )?;
    if verb == "list" {
        let mut m = Map::new();
        m.insert("limit".into(), json!(g.limit.unwrap_or(25).clamp(1, 100)));
        if let Some(offset) = g.offset.filter(|offset| *offset > 0) {
            m.insert("cursor".into(), json!(offset.to_string()));
        }
        insert_opt(&mut m, "kind", o.val("--kind"));
        if let Some(text) = o.pos_text() {
            m.insert("query".into(), json!(text));
        }
        return Ok(query("list_notes", m, Shape::Record, true, None));
    }
    if !["get", "set", "delete"].contains(&verb.as_str()) {
        return Err(format!(
            "unknown note action {verb}; use list, get, set or delete"
        ));
    }
    let mut args = Map::new();
    let kind = o.pos.first().map(|k| {
        if k == "entry" {
            "playlist_entry"
        } else {
            k.as_str()
        }
    });
    let operand = o.pos.get(1);
    if let Some(kind) = kind {
        if !["artist", "album", "track", "playlist", "playlist_entry"].contains(&kind) {
            return Err(format!(
                "unknown note target {kind}; use track, album, artist, playlist or entry"
            ));
        }
        args.insert("kind".into(), json!(kind));
        match (kind, operand) {
            ("track", Some(id)) | ("album", Some(id)) => {
                args.insert("trackId".into(), json!(id));
            }
            ("artist", Some(name)) => {
                args.insert("artist".into(), json!(name));
            }
            ("playlist", Some(id)) | ("playlist_entry", Some(id)) => {
                args.insert("playlistId".into(), json!(id));
            }
            _ => {}
        }
        if kind == "playlist_entry" {
            if let Some(position) = o.pos.get(2) {
                let position = position
                    .parse::<u64>()
                    .map_err(|_| "entry position must be a whole number")?;
                args.insert("position".into(), json!(position));
            }
        }
    } else if verb != "get" {
        return Err(format!("note {verb} needs a target kind"));
    }
    insert_opt(&mut args, "trackId", o.val("--track"));
    insert_opt(&mut args, "artist", o.val("--artist"));
    insert_opt(&mut args, "album", o.val("--album"));
    insert_opt(&mut args, "playlistId", o.val("--playlist"));
    insert_opt(&mut args, "occurrenceId", o.val("--occurrence"));
    insert_opt(&mut args, "musicbrainzId", o.val("--musicbrainz-id"));
    if o.has("--version-only") {
        if kind != Some("track") {
            return Err("--version-only applies to track notes".into());
        }
        args.insert("versionOnly".into(), json!(true));
    }
    if let Some(position) = o.val("--position") {
        let position = position
            .parse::<u64>()
            .map_err(|_| "--position must be a whole number")?;
        args.insert("position".into(), json!(position));
    }
    match verb.as_str() {
        "get" => {
            if kind.is_none() && !args.contains_key("trackId") {
                return Err("usage: note get <target> | note get --track <trackId>".into());
            }
            Ok(query("get_notes", args, Shape::Record, true, None))
        }
        "set" => {
            let body = o.val("--body").ok_or("note set needs --body TEXT")?;
            args.insert("body".into(), json!(body));
            if let Some(at) = o.val("--at") {
                let at = at
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or("--at must be a non-negative number of seconds")?;
                args.insert("positionSeconds".into(), json!(at));
            }
            Ok(mutating("set_note", Value::Object(args)))
        }
        _ => {
            if o.has("--dry-run") {
                args.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("delete_note", Value::Object(args)))
        }
    }
}

/// `bookmarks list [TEXT] [--track ID]`, `bookmarks update <id> [--name N]
/// [--note T] [--dry-run]` and `bookmarks delete <id> [--dry-run]`.
fn parse_bookmarks(rest: &[String], g: &Globals) -> Result<Action, String> {
    let (verb, rest) = rest
        .split_first()
        .ok_or("bookmarks needs list, update or delete")?;
    let o = parse_opts(rest, &["--track", "--name", "--note"], &["--dry-run"])?;
    match verb.as_str() {
        "list" => {
            let mut m = page_args(g, DEFAULT_LIMIT, 100);
            insert_opt(&mut m, "trackId", o.val("--track"));
            if let Some(text) = o.pos_text() {
                m.insert("query".into(), json!(text));
            }
            Ok(query("list_track_bookmarks", m, Shape::Record, true, None))
        }
        "update" | "delete" => {
            if o.pos.len() != 1 {
                return Err(format!("usage: bookmarks {verb} <bookmarkId>"));
            }
            let mut args = Map::new();
            args.insert("id".into(), json!(o.pos[0]));
            if o.has("--dry-run") {
                args.insert("dryRun".into(), json!(true));
            }
            if verb == "update" {
                insert_opt(&mut args, "name", o.val("--name"));
                // An empty --note clears the note, so it is kept even when empty.
                if let Some(note) = o.val("--note") {
                    args.insert("note".into(), json!(note));
                }
                if !args.contains_key("name") && !args.contains_key("note") {
                    return Err("bookmarks update needs --name and/or --note".into());
                }
                Ok(mutating("update_track_bookmark", Value::Object(args)))
            } else {
                Ok(mutating("delete_track_bookmark", Value::Object(args)))
            }
        }
        other => Err(format!(
            "unknown bookmarks action {other}; use list, update or delete"
        )),
    }
}

/// `watches [list]`, `watches queue <trackId> [--profile source|mp3] [--lossless]
/// [--dry-run]` and `watches pause|resume|check|cancel <id> [--dry-run]`.
fn parse_watches(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("list");
    let tail = rest.get(1..).unwrap_or(&[]);
    let o = parse_opts(tail, &["--profile"], &["--lossless", "--dry-run"])?;
    let mut args = Map::new();
    if o.has("--dry-run") {
        args.insert("dryRun".into(), json!(true));
    }
    match verb {
        "list" => {
            if !o.pos.is_empty() || o.has("--dry-run") {
                return Err("usage: watches list".into());
            }
            Ok(query(
                "list_download_watches",
                Map::new(),
                Shape::Record,
                true,
                None,
            ))
        }
        "queue" => {
            if o.pos.len() != 1 {
                return Err(
                    "usage: watches queue <trackId> [--profile source|mp3] [--lossless]".into(),
                );
            }
            args.insert("trackId".into(), json!(o.pos[0]));
            args.insert(
                "outputProfile".into(),
                json!(o.val("--profile").unwrap_or("source")),
            );
            if o.has("--lossless") {
                args.insert("requiresLossless".into(), json!(true));
            }
            Ok(mutating("queue_download_watch", Value::Object(args)))
        }
        "pause" | "resume" | "check" | "cancel" => {
            if o.pos.len() != 1 {
                return Err(format!("usage: watches {verb} <watchId>"));
            }
            args.insert("id".into(), json!(o.pos[0]));
            args.insert("action".into(), json!(verb));
            Ok(mutating("control_download_watch", Value::Object(args)))
        }
        other => Err(format!(
            "unknown watches action {other}; use list, queue, pause, resume, check or cancel"
        )),
    }
}

/// `youtube [status]`, `check|diagnose` (read) and `update|rollback|auto-update`
/// (mutating, `--dry-run`).
fn parse_youtube(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("status");
    let o = parse_opts(rest.get(1..).unwrap_or(&[]), &["--channel"], &["--dry-run"])?;
    let mut m = Map::new();
    let dry = o.has("--dry-run");
    let channel = o.val("--channel");
    if let Some(channel) = channel {
        if !matches!(channel, "recommended" | "stable" | "nightly") {
            return Err("--channel must be recommended, stable or nightly".into());
        }
    }
    let read_only = || -> Result<(), String> {
        if dry {
            Err(format!(
                "youtube {verb} is read only; --dry-run does not apply"
            ))
        } else {
            Ok(())
        }
    };
    match verb {
        "status" => {
            read_only()?;
            if !o.pos.is_empty() || channel.is_some() {
                return Err("usage: youtube status".into());
            }
            Ok(query("get_youtube_support_status", m, Shape::Record, true, None))
        }
        "check" => {
            read_only()?;
            if !o.pos.is_empty() {
                return Err("usage: youtube check [--channel C]".into());
            }
            insert_opt(&mut m, "channel", channel);
            Ok(query("check_youtube_support_update", m, Shape::Record, true, None))
        }
        "diagnose" => {
            read_only()?;
            if o.pos.len() > 1 || channel.is_some() {
                return Err("usage: youtube diagnose [url]".into());
            }
            if let Some(url) = o.pos.first() {
                m.insert("url".into(), json!(url));
            }
            Ok(query("diagnose_youtube_support", m, Shape::Record, true, None))
        }
        "update" => {
            if !o.pos.is_empty() {
                return Err("usage: youtube update [--channel C] [--dry-run]".into());
            }
            insert_opt(&mut m, "channel", channel);
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("update_youtube_support", Value::Object(m)))
        }
        "rollback" => {
            if !o.pos.is_empty() || channel.is_some() {
                return Err("usage: youtube rollback [--dry-run]".into());
            }
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("rollback_youtube_support", Value::Object(m)))
        }
        "auto-update" => {
            let enabled = match o.pos.as_slice() {
                [v] if v == "on" => true,
                [v] if v == "off" => false,
                _ => return Err("usage: youtube auto-update on|off [--dry-run]".into()),
            };
            m.insert("enabled".into(), json!(enabled));
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("set_youtube_support_auto_update", Value::Object(m)))
        }
        other => Err(format!(
            "unknown youtube action {other}; use status, check, diagnose, update, rollback or auto-update"
        )),
    }
}

/// `lyrics`, `transcript`, `analysis` and `detections` (slice 6).
fn parse_lyrics(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("show");
    let o = parse_opts(
        rest.get(1..).unwrap_or(&[]),
        &["--from", "--to", "--mode", "--source-hash"],
        &["--fallback", "--dry-run"],
    )?;
    let none = |usage: &str| -> Result<(), String> {
        if o.pos.is_empty() && !o.has("--dry-run") {
            Ok(())
        } else {
            Err(format!("usage: {usage}"))
        }
    };
    match verb {
        "show" | "get" => {
            none("lyrics [show]")?;
            Ok(query("get_lyrics", Map::new(), Shape::Record, true, None))
        }
        "search" => {
            none("lyrics search")?;
            Ok(query(
                "search_lyric_candidates",
                Map::new(),
                Shape::Record,
                true,
                None,
            ))
        }
        "select" => {
            let [scope, candidate] = o.pos.as_slice() else {
                return Err("usage: lyrics select <scopeId> <candidateId>".into());
            };
            Ok(mutating(
                "select_lyric_candidate",
                json!({"scopeId":scope,"candidateId":candidate}),
            ))
        }
        "translate" => {
            let [hash] = o.pos.as_slice() else {
                return Err(
                    "usage: lyrics translate <sourceHash> [--from N --to N] [--fallback]".into(),
                );
            };
            let mut m = Map::new();
            m.insert("sourceHash".into(), json!(hash));
            insert_num(&mut m, "lineStart", "--from", o.val("--from"))?;
            insert_num(&mut m, "lineEnd", "--to", o.val("--to"))?;
            if o.has("--fallback") {
                m.insert("useFallback".into(), json!(true));
            }
            Ok(mutating("translate_lyrics", Value::Object(m)))
        }
        "export" => {
            if !o.pos.is_empty() {
                return Err(
                    "usage: lyrics export [--mode text|lrc|embed] [--source-hash H] [--dry-run]"
                        .into(),
                );
            }
            let mut m = Map::new();
            if let Some(mode) = o.val("--mode") {
                if !matches!(mode, "text" | "lrc" | "embed") {
                    return Err("--mode must be text, lrc or embed".into());
                }
                m.insert("mode".into(), json!(mode));
            }
            insert_opt(&mut m, "sourceHash", o.val("--source-hash"));
            if o.has("--dry-run") {
                m.insert("dryRun".into(), json!(true));
            }
            let embed = o.val("--mode") == Some("embed");
            if embed {
                Ok(mutating("export_lyrics", Value::Object(m)))
            } else {
                Ok(query("export_lyrics", m, Shape::Record, true, None))
            }
        }
        other => Err(format!(
            "unknown lyrics action {other}; use show, search, select, translate or export"
        )),
    }
}

fn fields_arg(o: &Opts, flag: &str) -> Result<Value, String> {
    let list = o
        .val(flag)
        .ok_or_else(|| format!("{flag} bpm,key is required"))?;
    let fields: Vec<&str> = list.split(',').filter(|f| !f.is_empty()).collect();
    if fields.is_empty() || fields.iter().any(|f| !matches!(*f, "bpm" | "key")) {
        return Err(format!("{flag} must name bpm and/or key"));
    }
    Ok(json!(fields))
}

fn parse_analysis(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("");
    let o = parse_opts(
        rest.get(1..).unwrap_or(&[]),
        &["--metrics", "--replace"],
        &["--album", "--dry-run"],
    )?;
    let dry = |m: &mut Map<String, Value>| {
        if o.has("--dry-run") {
            m.insert("dryRun".into(), json!(true));
        }
    };
    let kind = |i: usize| -> Result<String, String> {
        match o.pos.get(i).map(String::as_str) {
            Some(k @ ("asset" | "stream")) => Ok(k.to_owned()),
            _ => Err("expected asset or stream".into()),
        }
    };
    match verb {
        "loudness" => {
            if o.pos.is_empty() {
                return Err("usage: analysis loudness <assetId>... [--album] [--dry-run]".into());
            }
            let mut m = Map::new();
            m.insert("assetIds".into(), json!(o.pos));
            if o.has("--album") {
                m.insert("interTrackGapsSeconds".into(), json!(vec![0.0; o.pos.len() - 1]));
            }
            dry(&mut m);
            Ok(mutating("start_loudness_analysis", Value::Object(m)))
        }
        "loudness-status" | "loudness-cancel" => {
            let [job] = o.pos.as_slice() else {
                return Err(format!("usage: analysis {verb} <jobId>"));
            };
            let m = json!({"jobId":job});
            if verb == "loudness-cancel" {
                Ok(mutating("cancel_loudness_analysis", m))
            } else {
                Ok(query("get_loudness_analysis_status", m.as_object().cloned().unwrap_or_default(), Shape::Record, true, None))
            }
        }
        "waveform-start" => {
            let [asset, bins] = o.pos.as_slice() else {
                return Err("usage: analysis waveform-start <assetId> <bins> [--dry-run]".into());
            };
            let mut m = Map::new();
            m.insert("assetId".into(), json!(asset));
            m.insert("binCount".into(), json!(parse_num("bins", bins, 1)?));
            dry(&mut m);
            Ok(mutating("start_waveform_analysis", Value::Object(m)))
        }
        "waveform" => {
            let mut m = Map::new();
            match o.pos.as_slice() {
                [job] => {
                    m.insert("jobId".into(), json!(job));
                }
                [asset, bins] => {
                    m.insert("assetId".into(), json!(asset));
                    m.insert("binCount".into(), json!(parse_num("bins", bins, 1)?));
                }
                _ => return Err("usage: analysis waveform <jobId> | <assetId> <bins>".into()),
            }
            Ok(query("get_waveform_analysis", m, Shape::Record, true, None))
        }
        "waveform-cancel" => {
            let [job] = o.pos.as_slice() else {
                return Err("usage: analysis waveform-cancel <jobId>".into());
            };
            Ok(mutating("cancel_waveform_analysis", json!({"jobId":job})))
        }
        "selected" => {
            let kind = kind(0)?;
            if o.pos.len() < 2 {
                return Err("usage: analysis selected asset|stream --metrics bpm,key <id>... [--dry-run]".into());
            }
            let mut m = Map::new();
            m.insert("kind".into(), json!(kind));
            m.insert("ids".into(), json!(&o.pos[1..]));
            m.insert("fields".into(), fields_arg(&o, "--metrics")?);
            dry(&mut m);
            Ok(mutating("start_selected_analysis", Value::Object(m)))
        }
        "selected-status" | "selected-cancel" => {
            let kind = kind(0)?;
            let [_, job] = o.pos.as_slice() else {
                return Err(format!("usage: analysis {verb} asset|stream <jobId>"));
            };
            let m = json!({"kind":kind,"jobId":job});
            if verb == "selected-cancel" {
                Ok(mutating("cancel_selected_analysis", m))
            } else {
                Ok(query("get_selected_analysis", m.as_object().cloned().unwrap_or_default(), Shape::Record, true, None))
            }
        }
        "apply" => {
            let kind = kind(0)?;
            let [_, job, id] = o.pos.as_slice() else {
                return Err("usage: analysis apply asset|stream <jobId> <id> --metrics bpm,key [--replace bpm,key] [--dry-run]".into());
            };
            let mut m = Map::new();
            m.insert("kind".into(), json!(kind));
            m.insert("jobId".into(), json!(job));
            m.insert("id".into(), json!(id));
            m.insert("fields".into(), fields_arg(&o, "--metrics")?);
            if o.val("--replace").is_some() {
                let replace = fields_arg(&o, "--replace")?;
                let mut policies = Map::new();
                for field in replace.as_array().into_iter().flatten() {
                    if let Some(name) = field.as_str() {
                        policies.insert(name.into(), json!("replace"));
                    }
                }
                m.insert("policies".into(), Value::Object(policies));
            }
            dry(&mut m);
            Ok(mutating("apply_selected_analysis", Value::Object(m)))
        }
        other => Err(format!(
            "unknown analysis action {other}; use loudness, loudness-status, loudness-cancel, waveform-start, waveform, waveform-cancel, selected, selected-status, selected-cancel or apply"
        )),
    }
}

fn parse_detections(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str);
    let (action, args) = match verb {
        Some("on") | Some("off") => (verb, rest.get(1..).unwrap_or(&[])),
        Some("review") => (verb, rest.get(1..).unwrap_or(&[])),
        _ => (None, rest),
    };
    let o = parse_opts(args, &[], &["--dry-run"])?;
    let mut m = Map::new();
    if o.has("--dry-run") {
        m.insert("dryRun".into(), json!(true));
    }
    match action {
        None => {
            if o.pos.len() > 1 || o.has("--dry-run") {
                return Err("usage: detections [trackId]".into());
            }
            if let Some(id) = o.pos.first() {
                m.insert("trackId".into(), json!(id));
            }
            Ok(query("get_track_detections", m, Shape::Record, true, None))
        }
        Some("review") => {
            let Some((asset, fields)) = o.pos.split_first() else {
                return Err("usage: detections review <assetId> <field>... [--dry-run]".into());
            };
            m.insert("assetId".into(), json!(asset));
            m.insert("fieldKeys".into(), json!(fields));
            Ok(mutating("review_recognition", Value::Object(m)))
        }
        Some(on_off) => {
            if o.pos.len() > 1 {
                return Err("usage: detections on|off [trackId] [--dry-run]".into());
            }
            m.insert("enabled".into(), json!(on_off == "on"));
            if let Some(id) = o.pos.first() {
                m.insert("trackId".into(), json!(id));
            }
            Ok(mutating("set_track_detection_enabled", Value::Object(m)))
        }
    }
}

fn read_text_file(path: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if text.len() > 2 * 1024 * 1024 {
        return Err("the file is larger than 2 MB".into());
    }
    Ok(text)
}

fn parse_bool_word(flag: &str, v: &str) -> Result<bool, String> {
    match v {
        "true" | "on" | "yes" => Ok(true),
        "false" | "off" | "no" => Ok(false),
        _ => Err(format!("{flag} must be true or false")),
    }
}

/// `portable ...`, `mirror ...`, `hierarchy-save` and `bindings` (slice 7).
fn parse_portable(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("local");
    let o = parse_opts(
        rest.get(1..).unwrap_or(&[]),
        &[
            "--purpose",
            "--file",
            "--snapshot",
            "--mode",
            "--target",
            "--name",
            "--folder",
            "--preview-id",
            "--hash",
        ],
        &["--preview", "--refresh", "--dry-run"],
    )?;
    let mut m = Map::new();
    if o.has("--dry-run") {
        m.insert("dryRun".into(), json!(true));
    }
    let options = |purpose: Option<&str>| -> Result<Value, String> {
        if let Some(p) = purpose {
            if !matches!(p, "share" | "mirror" | "history") {
                return Err("--purpose must be share, mirror or history".into());
            }
            return Ok(json!({"purpose":p}));
        }
        Ok(json!({}))
    };
    match verb {
        "export" | "history" => {
            let mut args = Map::new();
            let tool = if verb == "export" {
                let [id] = o.pos.as_slice() else {
                    return Err("usage: portable export <playlistId> [--purpose P] [--preview]".into());
                };
                args.insert("collectionId".into(), json!(id));
                if o.has("--preview") { "preview_portable_playlist_export" } else { "render_portable_playlist_export" }
            } else {
                if !o.pos.is_empty() {
                    return Err("usage: portable history [--preview] [--file N --snapshot S]".into());
                }
                if o.has("--preview") && (o.val("--file").is_some() || o.val("--snapshot").is_some()) {
                    return Err("--file and --snapshot choose a file to print; leave out --preview".into());
                }
                if let Some(value) = o.val("--file") {
                    let number = value.parse::<u32>().map_err(|_| "--file must be a number")?;
                    args.insert("file".into(), json!(number));
                }
                if let Some(value) = o.val("--snapshot") {
                    args.insert("snapshot".into(), json!(value));
                }
                if o.has("--preview") { "preview_history_playlist_export" } else { "render_history_playlist_export" }
            };
            args.insert("options".into(), options(o.val("--purpose"))?);
            Ok(query(tool, args, Shape::Record, true, None))
        }
        "resolve" => {
            let [id] = o.pos.as_slice() else {
                return Err("usage: portable resolve <trackId>".into());
            };
            m.insert("trackId".into(), json!(id));
            Ok(query("resolve_portable_playback_candidate", m, Shape::Record, true, None))
        }
        "local" => {
            if !o.pos.is_empty() {
                return Err("usage: portable local".into());
            }
            Ok(query("scan_local_playlists", Map::new(), Shape::Record, true, None))
        }
        "local-import" => {
            let [id] = o.pos.as_slice() else {
                return Err("usage: portable local-import <fileId> [--refresh] [--dry-run]".into());
            };
            m.insert("playlistId".into(), json!(id));
            if o.has("--refresh") {
                m.insert("refresh".into(), json!(true));
            }
            Ok(mutating("import_local_playlist", Value::Object(m)))
        }
        "import-preview" | "import" => {
            let [file] = o.pos.as_slice() else {
                return Err(format!("usage: portable {verb} <file>"));
            };
            m.insert("text".into(), json!(read_text_file(file)?));
            if verb == "import-preview" {
                let mut opts = Map::new();
                insert_opt(&mut opts, "mode", o.val("--mode"));
                insert_opt(&mut opts, "targetCollectionId", o.val("--target"));
                insert_opt(&mut opts, "destinationName", o.val("--name"));
                insert_opt(&mut opts, "destinationFolderPath", o.val("--folder"));
                m.insert("options".into(), Value::Object(opts));
                return Ok(mutating("preview_portable_playlist_import", Value::Object(m)));
            }
            let preview = o.val("--preview-id").ok_or("--preview-id is required")?;
            let hash = o.val("--hash").ok_or("--hash is required")?;
            m.insert("previewId".into(), json!(preview));
            m.insert("expectedSourceHash".into(), json!(hash));
            insert_opt(&mut m, "destinationName", o.val("--name"));
            insert_opt(&mut m, "destinationFolderPath", o.val("--folder"));
            Ok(mutating("apply_portable_playlist_import", Value::Object(m)))
        }
        other => Err(format!(
            "unknown portable action {other}; use export, history, resolve, local, local-import, import-preview or import"
        )),
    }
}

fn parse_mirror(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("");
    let o = parse_opts(
        rest.get(1..).unwrap_or(&[]),
        &["--included", "--dj-xml"],
        &["--dry-run"],
    )?;
    let mut m = Map::new();
    let dry = o.has("--dry-run");
    let one = |what: &str| -> Result<String, String> {
        match o.pos.as_slice() {
            [v] => Ok(v.clone()),
            _ => Err(format!("usage: mirror {verb} <{what}>")),
        }
    };
    match verb {
        "get" => {
            m.insert("collectionId".into(), json!(one("playlistId")?));
            Ok(query(
                "get_playlist_mirror_options",
                m,
                Shape::Record,
                true,
                None,
            ))
        }
        "history" => Ok(query(
            "get_history_mirror_options",
            m,
            Shape::Record,
            true,
            None,
        )),
        "set" => {
            m.insert("collectionId".into(), json!(one("playlistId")?));
            let mut opts = Map::new();
            if let Some(v) = o.val("--included") {
                opts.insert("included".into(), json!(parse_bool_word("--included", v)?));
            }
            if let Some(v) = o.val("--dj-xml") {
                opts.insert(
                    "includeDjXml".into(),
                    json!(parse_bool_word("--dj-xml", v)?),
                );
            }
            m.insert("options".into(), Value::Object(opts));
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("set_playlist_mirror_options", Value::Object(m)))
        }
        "history-set" => {
            let v = one("days|all")?;
            let days = if v == "all" {
                Value::Null
            } else {
                json!(parse_num("days", &v, 1)?)
            };
            m.insert("options".into(), json!({"recentDays":days}));
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("set_history_mirror_options", Value::Object(m)))
        }
        "sync" => {
            if !o.pos.is_empty() {
                return Err("usage: mirror sync [--dry-run]".into());
            }
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("sync_playlists", Value::Object(m)))
        }
        "resume" => {
            m.insert("collectionId".into(), json!(one("playlistId")?));
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("resume_playlist_mirror", Value::Object(m)))
        }
        other => Err(format!(
            "unknown mirror action {other}; use get, history, set, history-set, sync or resume"
        )),
    }
}

fn parse_bindings(rest: &[String]) -> Result<Action, String> {
    let o = parse_opts(rest, &[], &["--dry-run"])?;
    let mut m = Map::new();
    match o.pos.as_slice() {
        [] => Ok(query(
            "list_remote_playlist_bindings",
            m,
            Shape::Record,
            true,
            None,
        )),
        [p] if matches!(p.as_str(), "spotify" | "youtube") => {
            m.insert("provider".into(), json!(p));
            Ok(query(
                "list_remote_playlist_bindings",
                m,
                Shape::Record,
                true,
                None,
            ))
        }
        [w, p, v] if w == "write-sync" && matches!(p.as_str(), "spotify" | "youtube") => {
            m.insert("provider".into(), json!(p));
            m.insert("enabled".into(), json!(parse_bool_word("on|off", v)?));
            if o.has("--dry-run") {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating(
                "set_remote_playlist_write_sync_enabled",
                Value::Object(m),
            ))
        }
        _ => Err(
            "usage: bindings [spotify|youtube] | bindings write-sync <provider> on|off [--dry-run]"
                .into(),
        ),
    }
}

/// `reset settings|history|factory`: destructive, local only, two-step.
fn parse_reset(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("");
    let o = parse_opts(
        rest.get(1..).unwrap_or(&[]),
        &["--token", "--confirm"],
        &["--dry-run"],
    )?;
    if !o.pos.is_empty() {
        return Err(
            "usage: reset settings|history|factory [--dry-run] [--token T] [--confirm RESET]"
                .into(),
        );
    }
    let tool = match verb {
        "settings" => "reset_application_settings",
        "history" => "clear_playback_history",
        "factory" => "factory_reset",
        other => {
            return Err(format!(
                "unknown reset target {other}; use settings, history or factory"
            ))
        }
    };
    if verb != "factory" && o.val("--confirm").is_some() {
        return Err("--confirm RESET applies to reset factory only".into());
    }
    let mut m = Map::new();
    if o.has("--dry-run") {
        m.insert("dryRun".into(), json!(true));
    }
    insert_opt(&mut m, "confirmationToken", o.val("--token"));
    insert_opt(&mut m, "confirmation", o.val("--confirm"));
    Ok(mutating(tool, Value::Object(m)))
}

fn parse_prefs(rest: &[String]) -> Result<Action, String> {
    let o = parse_opts(rest, &[], &["--dry-run"])?;
    let mut m = Map::new();
    if o.has("--dry-run") {
        m.insert("dryRun".into(), json!(true));
    }
    match o.pos.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] | ["get"] => Ok(query("get_playlist_preferences", Map::new(), Shape::Record, true, None)),
        ["shortcut", slot, rest @ ..] if rest.len() <= 1 => {
            m.insert("slot".into(), json!(parse_num("slot", slot, 0)?));
            if let Some(id) = rest.first() {
                m.insert("collectionId".into(), json!(id));
            }
            Ok(mutating("set_playlist_shortcut", Value::Object(m)))
        }
        ["binding", slot, keys] => {
            m.insert("slot".into(), json!(parse_num("slot", slot, 0)?));
            m.insert("binding".into(), json!(keys));
            Ok(mutating("set_playlist_shortcut_binding", Value::Object(m)))
        }
        ["favorites", id] => {
            m.insert("collectionId".into(), json!(id));
            Ok(mutating("set_favorites_playlist", Value::Object(m)))
        }
        _ => Err("usage: prefs [get] | prefs shortcut <slot> [playlistId] | prefs binding <slot> <keys> | prefs favorites <playlistId>".into()),
    }
}

/// `backup status|estimate|list|schedule|inspect|restore-preview` (read) and
/// `backup create|cancel|schedule-set|restore` (mutating).
fn parse_backup(rest: &[String]) -> Result<Action, String> {
    let (verb, tail) = rest.split_first().ok_or(
        "backup needs status, estimate, list, schedule, inspect, restore-preview, create, cancel, schedule-set or restore",
    )?;
    let o = parse_opts(
        tail,
        &[
            "--dest",
            "--interval",
            "--days",
            "--keep-daily",
            "--keep-weekly",
            "--mode",
            "--components",
            "--token",
        ],
        &[
            "--media",
            "--no-media",
            "--enable",
            "--disable",
            "--dry-run",
        ],
    )?;
    let mut m = Map::new();
    let dry = o.has("--dry-run");
    let none = |what: &str| -> Result<(), String> {
        if o.pos.is_empty() {
            Ok(())
        } else {
            Err(format!("backup {what} takes no arguments"))
        }
    };
    let read_only = || -> Result<(), String> {
        if dry {
            Err(format!(
                "backup {verb} is read only; --dry-run does not apply"
            ))
        } else {
            Ok(())
        }
    };
    match verb.as_str() {
        "status" => {
            read_only()?;
            if o.pos.len() > 1 {
                return Err("usage: backup status [jobId]".into());
            }
            if let Some(id) = o.pos.first() {
                m.insert("jobId".into(), json!(id));
            }
            Ok(query("get_backup_job", m, Shape::Record, true, None))
        }
        "estimate" => {
            read_only()?;
            none("estimate")?;
            if o.has("--media") {
                m.insert("includeMedia".into(), json!(true));
            }
            Ok(query("estimate_backup", m, Shape::Record, true, None))
        }
        "list" => {
            read_only()?;
            none("list")?;
            Ok(query("list_backups", m, Shape::Record, true, None))
        }
        "schedule" => {
            read_only()?;
            none("schedule")?;
            Ok(query("get_backup_schedule", m, Shape::Record, true, None))
        }
        "inspect" => {
            read_only()?;
            if o.pos.len() != 1 {
                return Err("usage: backup inspect <path>".into());
            }
            m.insert("path".into(), json!(o.pos[0]));
            Ok(query("inspect_backup", m, Shape::Record, true, None))
        }
        "restore-preview" | "restore" => {
            if o.pos.len() != 1 {
                return Err(format!(
                    "usage: backup {verb} <previewId> --mode merge|replace --components a,b,c"
                ));
            }
            let mode = o.val("--mode").ok_or("--mode merge|replace is required")?;
            let components = o
                .val("--components")
                .ok_or("--components needs a comma-separated list of component ids")?;
            m.insert("previewId".into(), json!(o.pos[0]));
            m.insert("mode".into(), json!(mode));
            m.insert(
                "componentIds".into(),
                json!(components
                    .split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .collect::<Vec<_>>()),
            );
            if verb == "restore-preview" {
                read_only()?;
                return Ok(query(
                    "preview_backup_restore",
                    m,
                    Shape::Record,
                    true,
                    None,
                ));
            }
            insert_opt(&mut m, "confirmationToken", o.val("--token"));
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("restore_backup", Value::Object(m)))
        }
        "create" => {
            if o.pos.len() > 1 {
                return Err("usage: backup create [path] [--media] [--dry-run]".into());
            }
            if let Some(path) = o.pos.first() {
                m.insert("path".into(), json!(path));
            }
            if o.has("--media") {
                m.insert("includeMedia".into(), json!(true));
            }
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("create_backup", Value::Object(m)))
        }
        "cancel" => {
            read_only()?;
            if o.pos.len() != 1 {
                return Err("usage: backup cancel <jobId>".into());
            }
            m.insert("jobId".into(), json!(o.pos[0]));
            Ok(mutating("cancel_backup_job", Value::Object(m)))
        }
        "schedule-set" => {
            none("schedule-set")?;
            if o.has("--enable") && o.has("--disable") {
                return Err("choose --enable or --disable".into());
            }
            if o.has("--media") && o.has("--no-media") {
                return Err("choose --media or --no-media".into());
            }
            if o.has("--enable") || o.has("--disable") {
                m.insert("enabled".into(), json!(o.has("--enable")));
            }
            if o.has("--media") || o.has("--no-media") {
                m.insert("includeMedia".into(), json!(o.has("--media")));
            }
            insert_opt(&mut m, "destination", o.val("--dest"));
            insert_opt(&mut m, "interval", o.val("--interval"));
            insert_num(&mut m, "intervalDays", "--days", o.val("--days"))?;
            insert_num(
                &mut m,
                "retentionDaily",
                "--keep-daily",
                o.val("--keep-daily"),
            )?;
            insert_num(
                &mut m,
                "retentionWeekly",
                "--keep-weekly",
                o.val("--keep-weekly"),
            )?;
            if m.is_empty() && !dry {
                return Err("backup schedule-set needs at least one option".into());
            }
            if dry {
                m.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("set_backup_schedule", Value::Object(m)))
        }
        other => Err(format!("unknown backup action {other}")),
    }
}

/// `roots [list]`, `roots add|remove|scan ...`, `roots ls <rootId> [path]`,
/// `roots scan-status|scan-cancel <jobId>`.
fn parse_roots(rest: &[String]) -> Result<Action, String> {
    let verb = rest.first().map(String::as_str).unwrap_or("list");
    let o = parse_opts(rest.get(1..).unwrap_or(&[]), &[], &["--dry-run"])?;
    let dry = |mut args: Map<String, Value>| {
        if o.has("--dry-run") {
            args.insert("dryRun".into(), json!(true));
        }
        Value::Object(args)
    };
    let one = |what: &str| -> Result<String, String> {
        if o.pos.len() == 1 {
            Ok(o.pos[0].clone())
        } else {
            Err(format!("usage: roots {verb} <{what}>"))
        }
    };
    match verb {
        "list" => {
            if !o.pos.is_empty() || o.has("--dry-run") {
                return Err("usage: roots list".into());
            }
            Ok(query("list_directory_roots", Map::new(), Shape::Record, true, None))
        }
        "ls" => {
            if o.pos.is_empty() || o.pos.len() > 2 || o.has("--dry-run") {
                return Err("usage: roots ls <rootId> [relativePath]".into());
            }
            let mut m = Map::new();
            m.insert("rootId".into(), json!(o.pos[0]));
            if let Some(path) = o.pos.get(1) {
                m.insert("relativePath".into(), json!(path));
            }
            Ok(query("list_directory_children", m, Shape::Record, true, None))
        }
        "add" => {
            let mut m = Map::new();
            m.insert("path".into(), json!(one("path")?));
            Ok(mutating("add_directory_root", dry(m)))
        }
        "remove" => {
            let mut m = Map::new();
            m.insert("rootId".into(), json!(one("rootId")?));
            Ok(mutating("remove_directory_root", dry(m)))
        }
        "scan" => {
            let mut m = Map::new();
            m.insert("rootId".into(), json!(one("rootId")?));
            Ok(mutating("start_directory_scan", dry(m)))
        }
        "scan-status" | "scan-cancel" => {
            if o.has("--dry-run") {
                return Err(format!("usage: roots {verb} <jobId>"));
            }
            let mut m = Map::new();
            m.insert("jobId".into(), json!(one("jobId")?));
            if verb == "scan-cancel" {
                Ok(mutating("cancel_directory_scan", Value::Object(m)))
            } else {
                Ok(query("get_directory_scan", m, Shape::Record, true, None))
            }
        }
        other => Err(format!(
            "unknown roots action {other}; use list, ls, add, remove, scan, scan-status or scan-cancel"
        )),
    }
}

/// `files check|relocate-preview|undo-info` (read) and `files locate|forget|
/// relocate|undo-relocate|remove-missing-downloads` (mutating, `--dry-run`).
fn parse_files(rest: &[String]) -> Result<Action, String> {
    let (verb, tail) = rest.split_first().ok_or(
        "files needs check, locate, forget, relocate-preview, relocate, undo-relocate, undo-info or remove-missing-downloads",
    )?;
    let o = parse_opts(tail, &[], &["--dry-run"])?;
    let mut m = Map::new();
    if o.has("--dry-run") {
        m.insert("dryRun".into(), json!(true));
    }
    let need = |n: usize, usage: &str| -> Result<(), String> {
        if o.pos.len() == n {
            Ok(())
        } else {
            Err(format!("usage: files {verb} {usage}"))
        }
    };
    let read_only = |m: &Map<String, Value>| {
        if m.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "files {verb} is read only; --dry-run does not apply"
            ))
        }
    };
    match verb.as_str() {
        "check" => {
            need(0, "")?;
            read_only(&m)?;
            Ok(query(
                "check_library_files",
                Map::new(),
                Shape::Record,
                true,
                None,
            ))
        }
        "undo-info" => {
            need(0, "")?;
            read_only(&m)?;
            Ok(query(
                "get_relocate_assets_undo",
                Map::new(),
                Shape::Record,
                true,
                None,
            ))
        }
        "relocate-preview" => {
            need(2, "<oldRoot> <newRoot>")?;
            read_only(&m)?;
            m.insert("oldRoot".into(), json!(o.pos[0]));
            m.insert("newRoot".into(), json!(o.pos[1]));
            Ok(query(
                "preview_relocate_assets",
                m,
                Shape::Record,
                true,
                None,
            ))
        }
        "relocate" => {
            need(2, "<oldRoot> <newRoot>")?;
            m.insert("oldRoot".into(), json!(o.pos[0]));
            m.insert("newRoot".into(), json!(o.pos[1]));
            Ok(mutating("relocate_assets", Value::Object(m)))
        }
        "undo-relocate" => {
            need(0, "")?;
            Ok(mutating("undo_relocate_assets", Value::Object(m)))
        }
        "locate" => {
            need(3, "<trackId> <assetId> <path>")?;
            m.insert("trackId".into(), json!(o.pos[0]));
            m.insert("assetId".into(), json!(o.pos[1]));
            m.insert("path".into(), json!(o.pos[2]));
            Ok(mutating("locate_missing_track_file", Value::Object(m)))
        }
        "forget" => {
            need(2, "<trackId> <assetId>")?;
            m.insert("trackId".into(), json!(o.pos[0]));
            m.insert("assetId".into(), json!(o.pos[1]));
            Ok(mutating(
                "remove_missing_track_file_record",
                Value::Object(m),
            ))
        }
        "remove-missing-downloads" => {
            if o.pos.len() > 1 {
                return Err("usage: files remove-missing-downloads [trackId]".into());
            }
            if let Some(track) = o.pos.first() {
                m.insert("trackId".into(), json!(track));
            }
            Ok(mutating("remove_missing_downloads", Value::Object(m)))
        }
        other => Err(format!("unknown files action {other}")),
    }
}

/// `settings get [key]` and `settings set key=value... [--dry-run]`. Values are
/// numbers, booleans, JSON or plain strings (same rule as `call --arg`).
fn parse_settings(rest: &[String]) -> Result<Action, String> {
    let (verb, rest) = rest
        .split_first()
        .ok_or("settings needs get or set (settings get [key] | settings set key=value...)")?;
    let o = parse_opts(rest, &[], &["--dry-run"])?;
    match verb.as_str() {
        "get" => {
            if o.has("--dry-run") || o.pos.len() > 1 {
                return Err("usage: settings get [key]".into());
            }
            Ok(query("get_settings", Map::new(), Shape::Record, true, None))
        }
        "set" => {
            if o.pos.is_empty() {
                return Err("usage: settings set key=value [key=value...] [--dry-run]".into());
            }
            let mut patch = Map::new();
            for pair in &o.pos {
                let (key, value) = parse_kv(pair)
                    .map_err(|_| format!("settings set expects key=value, got '{pair}'"))?;
                patch.insert(key, value);
            }
            let mut args = Map::new();
            args.insert("settings".into(), Value::Object(patch));
            if o.has("--dry-run") {
                args.insert("dryRun".into(), json!(true));
            }
            Ok(mutating("update_settings", Value::Object(args)))
        }
        other => Err(format!("unknown settings action {other}; use get or set")),
    }
}

fn mutating(tool: &str, args: Value) -> Action {
    Action::Query(Query {
        call: Call {
            tool: tool.into(),
            args,
            ..Default::default()
        },
        shape: Shape::Record,
        server_paged: true,
        unwrap: None,
        mutating: true,
    })
}

const ARTIST_PROVIDERS: &[&str] = &["musicbrainz", "discogs", "youtube-music", "bandcamp"];

/// `provider:id` for a known catalog provider, otherwise a free-text name.
fn parse_artist_target(s: &str) -> ArtistTarget {
    if let Some((p, id)) = s.split_once(':') {
        if ARTIST_PROVIDERS.contains(&p) && !id.is_empty() {
            return ArtistTarget::Ref {
                provider: p.into(),
                id: id.into(),
            };
        }
    }
    ArtistTarget::Name(s.to_string())
}

fn parse_section(v: &str) -> Result<Section, String> {
    Ok(match v {
        "overview" => Section::Overview,
        "discography" => Section::Discography,
        "tracks" => Section::Tracks,
        "collaborations" => Section::Collaborations,
        "history" => Section::History,
        _ => {
            return Err(
                "--section must be overview, discography, tracks, collaborations or history".into(),
            )
        }
    })
}

/// Split `field[:asc|desc]` into the sort field and optional direction.
fn parse_sort(v: &str) -> Result<(String, Option<&'static str>), String> {
    match v.split_once(':') {
        None => Ok((v.to_string(), None)),
        Some((f, "asc")) if !f.is_empty() => Ok((f.to_string(), Some("asc"))),
        Some((f, "desc")) if !f.is_empty() => Ok((f.to_string(), Some("desc"))),
        _ => Err("--sort expects FIELD or FIELD:asc|desc".into()),
    }
}

fn insert_opt(m: &mut Map<String, Value>, key: &str, v: Option<&str>) {
    if let Some(v) = v {
        m.insert(key.into(), json!(v));
    }
}

fn insert_num(
    m: &mut Map<String, Value>,
    key: &str,
    flag: &str,
    v: Option<&str>,
) -> Result<(), String> {
    if let Some(v) = v {
        m.insert(key.into(), json!(parse_num(flag, v, 0)?));
    }
    Ok(())
}

fn parse_args(args: &[String], env_data_dir: Option<String>) -> Result<Parsed, String> {
    let mut g = Globals {
        raw: false,
        read_only: false,
        data_dir: env_data_dir.filter(|s| !s.is_empty()).map(PathBuf::from),
        url: None,
        token_file: None,
        fingerprint: None,
        format: Format::Compact,
        fields: None,
        limit: None,
        offset: None,
    };
    let mut specified_data_dir = false;
    let mut rest: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--raw" => g.raw = true,
            "--read-only" => g.read_only = true,
            "--data-dir" => {
                specified_data_dir = true;
                g.data_dir = Some(PathBuf::from(it.next().ok_or("--data-dir needs a value")?));
            }
            "--url" => g.url = Some(it.next().ok_or("--url needs a value")?.clone()),
            "--token-file" => {
                g.token_file = Some(PathBuf::from(
                    it.next().ok_or("--token-file needs a value")?,
                ))
            }
            "--fingerprint" => {
                g.fingerprint = Some(it.next().ok_or("--fingerprint needs a value")?.clone())
            }
            "--format" => g.format = parse_format(it.next().ok_or("--format needs a value")?)?,
            "--fields" => {
                let v = it.next().ok_or("--fields needs a value")?;
                let f: Vec<String> = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if f.is_empty() {
                    return Err("--fields needs at least one field".into());
                }
                g.fields = Some(f);
            }
            "--limit" => {
                g.limit = Some(parse_num(
                    "--limit",
                    it.next().ok_or("--limit needs a value")?,
                    1,
                )?)
            }
            "--offset" => {
                g.offset = Some(parse_num(
                    "--offset",
                    it.next().ok_or("--offset needs a value")?,
                    0,
                )?)
            }
            _ => rest.push(a.clone()),
        }
    }
    let mut r = rest.into_iter();
    let cmd = match r.next() {
        Some(c) => c,
        None => return Err(USAGE.into()),
    };
    let rest: Vec<String> = r.collect();
    let action = parse_command(&cmd, &rest, &g)?;
    if let Action::Terminal(options) = &action {
        if options.control && g.read_only {
            return Err("tui --control conflicts with --read-only".into());
        }
        if g.raw
            || g.format != Format::Compact
            || g.fields.is_some()
            || g.limit.is_some()
            || g.offset.is_some()
        {
            return Err("tui has its own display and pagination; omit --raw, --format, --fields, --limit and --offset".into());
        }
        if options.start.is_some()
            && (specified_data_dir
                || g.url.is_some()
                || g.token_file.is_some()
                || g.fingerprint.is_some())
        {
            return Err(
                "use --start-local PROFILE by itself instead of an attachment target".into(),
            );
        }
        if options.start.is_some() {
            g.data_dir = None;
        }
        g.read_only = !options.control;
    }
    // `settings get <key>` shows just that setting.
    if cmd == "settings" && rest.first().map(String::as_str) == Some("get") {
        if let Some(key) = rest.get(1) {
            if g.fields.is_none() {
                g.fields = Some(vec![key.clone()]);
            }
        }
    }
    Ok(Parsed { action, g })
}

fn parse_command(cmd: &str, rest: &[String], g: &Globals) -> Result<Action, String> {
    Ok(match cmd {
        "help" | "--help" | "-h" => Action::Help,
        "--version" | "-V" if rest.is_empty() => Action::Version,
        "--version" | "-V" => return Err("--version takes no arguments".into()),
        "tools" => Action::Tools,
        "tui" => Action::Terminal(terminal::parse(rest)?),
        "concerts" => Action::Concerts(concerts::parse(rest, g)?),
        "now" => Action::Now,
        "start" => Action::Start(background::parse_start(rest)?),
        "stop" if rest.is_empty() => Action::Stop,
        "stop" => return Err("stop takes no arguments".into()),
        "events" => {
            let o = parse_opts(rest, &["--names"], &[])?;
            if !o.pos.is_empty() {
                return Err("events takes no arguments".into());
            }
            Action::Events(o.vals.get("--names").cloned())
        }
        "call" => {
            let tool = rest.first().ok_or("call needs a tool name")?.clone();
            let (mut json_arg, mut kvs) = (None, Vec::new());
            let mut envelope = Map::new();
            let mut i = 1;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--json" => {
                        json_arg = Some(rest.get(i + 1).ok_or("--json needs a value")?.clone());
                        i += 2;
                    }
                    "--arg" => {
                        kvs.push(rest.get(i + 1).ok_or("--arg needs a value")?.clone());
                        i += 2;
                    }
                    "--dry-run" => {
                        envelope.insert("dryRun".into(), json!(true));
                        i += 1;
                    }
                    "--confirmation-token" => {
                        let token = rest
                            .get(i + 1)
                            .filter(|token| !token.trim().is_empty())
                            .ok_or("--confirmation-token needs a value")?;
                        envelope.insert("confirmationToken".into(), json!(token));
                        i += 2;
                    }
                    other => return Err(format!("unexpected argument: {other}")),
                }
            }
            if envelope.contains_key("dryRun") && envelope.contains_key("confirmationToken") {
                return Err(
                    "--dry-run and --confirmation-token are the two separate steps; use one".into(),
                );
            }
            let mut call = build_generic(&tool, json_arg.as_deref(), &kvs)?;
            call.envelope = envelope;
            Action::Call(call)
        }
        // `version` and `get_version` read the same summary: version, commit, build and busy.
        "status" | "version" | "get_version" => query(
            "get_app_status",
            json!({"detail":"summary"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            Shape::Record,
            true,
            None,
        ),
        "play" => playback::parse_play(rest)?,
        "resume" => playback::parse_resume(rest)?,
        "pause" if rest == ["--fade"] => mutating("pause_playback", json!({"fade": true})),
        "pause" | "next" | "prev" => {
            if !rest.is_empty() {
                return Err(format!("{cmd} takes no arguments"));
            }
            match cmd {
                "pause" => mutating("pause_playback", json!({})),
                "next" => mutating("playback_command", json!({"command": {"action": "next"}})),
                _ => mutating(
                    "playback_command",
                    json!({"command": {"action": "previous"}}),
                ),
            }
        }
        "pause-after" => playback::parse_pause_after(rest)?,
        "volume" => {
            let [value] = rest else {
                return Err("volume needs exactly one number from 0 to 100".into());
            };
            let n: f64 = value
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite() && (0.0..=100.0).contains(n))
                .ok_or("volume needs a number from 0 to 100")?;
            mutating("set_volume", json!({"volume": n / 100.0}))
        }
        "queue" if rest.is_empty() => query(
            "playback_state",
            page_args(g, 50, 200),
            Shape::Queue,
            true,
            None,
        ),
        "queue" => playback::parse_queue(rest)?,
        "track" => {
            let o = parse_opts(rest, &[], &[])?;
            let id = o.pos.first().ok_or("track needs a track id")?;
            query(
                "get_track",
                json!({"trackId": id})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                Shape::Record,
                true,
                Some("track"),
            )
        }
        "library" => {
            let o = parse_opts(
                rest,
                &[
                    "--view",
                    "--collection",
                    "--sort",
                    "--availability",
                    "--provider",
                    "--release-from",
                    "--release-to",
                    "--min-duration",
                    "--max-duration",
                    "--kind",
                    "--query",
                ],
                &[],
            )?;
            let text = o
                .val("--query")
                .map(str::to_string)
                .or_else(|| o.pos_text());
            if let Some(kind) = o.val("--kind") {
                if o.val("--release-from").is_some() || o.val("--release-to").is_some() {
                    return Err("Release dates filter songs only. Omit --kind.".into());
                }
                if !matches!(kind, "artist" | "album") {
                    return Err("--kind must be artist or album".into());
                }
                let mut m = page_args(g, DEFAULT_LIMIT, 200);
                m.insert("kind".into(), json!(kind));
                insert_opt(&mut m, "query", text.as_deref());
                return Ok(query(
                    "list_library_entities",
                    m,
                    Shape::Entities,
                    true,
                    None,
                ));
            }
            let mut m = page_args(g, DEFAULT_LIMIT, 200);
            m.insert("view".into(), json!(o.val("--view").unwrap_or("library")));
            insert_opt(&mut m, "collectionId", o.val("--collection"));
            insert_opt(&mut m, "query", text.as_deref());
            if let Some(s) = o.val("--sort") {
                let (field, dir) = parse_sort(s)?;
                m.insert("sortField".into(), json!(field));
                if let Some(d) = dir {
                    m.insert("direction".into(), json!(d));
                }
            }
            insert_opt(&mut m, "availability", o.val("--availability"));
            insert_opt(&mut m, "provider", o.val("--provider"));
            insert_num(
                &mut m,
                "minDurationSeconds",
                "--min-duration",
                o.val("--min-duration"),
            )?;
            insert_num(
                &mut m,
                "maxDurationSeconds",
                "--max-duration",
                o.val("--max-duration"),
            )?;
            insert_opt(&mut m, "releaseFrom", o.val("--release-from"));
            insert_opt(&mut m, "releaseTo", o.val("--release-to"));
            query("query_tracks", m, Shape::Tracks, true, None)
        }
        "history" => {
            let o = parse_opts(
                rest,
                &[
                    "--artist",
                    "--query",
                    "--provider",
                    "--station",
                    "--from",
                    "--to",
                    "--sort",
                    "--availability",
                    "--min-duration",
                    "--max-duration",
                ],
                &[],
            )?;
            let texts: Vec<String> = [o.val("--artist"), o.val("--query")]
                .into_iter()
                .flatten()
                .map(str::to_string)
                .chain(o.pos_text())
                .collect();
            if texts.len() > 1 {
                return Err("give only one of QUERY, --query or --artist".into());
            }
            let mut m = page_args(g, DEFAULT_LIMIT, 100);
            insert_opt(&mut m, "query", texts.first().map(|s| s.as_str()));
            insert_opt(&mut m, "provider", o.val("--provider"));
            insert_opt(&mut m, "stationId", o.val("--station"));
            insert_opt(&mut m, "from", o.val("--from"));
            insert_opt(&mut m, "to", o.val("--to"));
            insert_opt(&mut m, "availability", o.val("--availability"));
            if let Some(s) = o.val("--sort") {
                if matches!(s, "newest" | "oldest") {
                    m.insert("sort".into(), json!(s));
                } else {
                    let (field, dir) = parse_sort(s)?;
                    m.insert("sortField".into(), json!(field));
                    if let Some(d) = dir {
                        m.insert("direction".into(), json!(d));
                    }
                }
            }
            insert_num(
                &mut m,
                "minDurationSeconds",
                "--min-duration",
                o.val("--min-duration"),
            )?;
            insert_num(
                &mut m,
                "maxDurationSeconds",
                "--max-duration",
                o.val("--max-duration"),
            )?;
            query("list_playback_history", m, Shape::History, true, None)
        }
        "playlists" => {
            parse_opts(rest, &[], &[])?;
            query(
                "list_playlists",
                page_args(g, DEFAULT_LIMIT, 100),
                Shape::Playlists,
                true,
                None,
            )
        }
        "playlist" => {
            let o = parse_opts(rest, &["--snapshot", "--expect-digest"], &["--dry-run"])?;
            let id = o.pos.first().ok_or("playlist needs a playlist id")?;
            match o.pos.get(1).map(String::as_str) {
                Some("move") => return Ok(parse_playlist_move(id, &o)?),
                Some("remove") => return Ok(parse_playlist_remove(id, &o)?),
                Some(other) => {
                    return Err(format!(
                        "unknown playlist action {other}; use move or remove"
                    ))
                }
                None => {}
            }
            let mut m = page_args(g, DEFAULT_LIMIT, 100);
            m.insert("playlistId".into(), json!(id));
            insert_opt(&mut m, "snapshotId", o.val("--snapshot"));
            query("get_playlist", m, Shape::Tracks, true, None)
        }
        "download" => {
            let opts = parse_opts(
                rest,
                &["--source"],
                &["--on-server", "--album", "--playlist"],
            )?;
            let album = opts.has("--album");
            let playlist = opts.has("--playlist");
            if !opts.has("--on-server")
                || (album && playlist)
                || opts.pos.is_empty()
                || (!album && opts.pos.len() != 1)
                || opts.pos.len() > 500
            {
                return Err("usage: download --on-server [--source best|slskd|youtube|bandcamp|soundcloud|monochrome] [--album|--playlist] ID...".into());
            }
            let mut args = if playlist {
                json!({"playlistId":opts.pos[0]})
            } else {
                json!({"kind":if album{"album"}else{"track"},"trackIds":opts.pos})
            };
            if let Some(source) = opts.val("--source") {
                args["sourceProvider"] = json!(source);
            }
            mutating("download_on_server", args)
        }
        "download-sources" => {
            let opts = parse_opts(rest, &["--source"], &[])?;
            let (Some(source), [id]) = (opts.val("--source"), opts.pos.as_slice()) else {
                return Err("usage: download-sources --source monochrome|slskd|youtube|soundcloud|bandcamp TRACK_ID".into());
            };
            query(
                "find_server_candidates",
                Map::from_iter([
                    ("trackId".into(), json!(id)),
                    ("source".into(), json!(source)),
                ]),
                Shape::Record,
                true,
                None,
            )
        }
        "soulseek-share" => {
            let opts = parse_opts(rest, &[], &["--dry-run"])?;
            let Some((mode, ids)) = opts.pos.split_first() else {
                return Ok(query(
                    "get_soulseek_share",
                    Map::new(),
                    Shape::Record,
                    true,
                    None,
                ));
            };
            let usage = "usage: soulseek-share [off|library|chosen [TRACK_ID...]|add TRACK_ID...|remove TRACK_ID...] [--dry-run]";
            let mut args = if matches!(mode.as_str(), "add" | "remove") && !ids.is_empty() {
                let key = if mode == "add" {
                    "addTrackIds"
                } else {
                    "removeTrackIds"
                };
                let mut args = json!({});
                args[key] = json!(ids);
                args
            } else if matches!(mode.as_str(), "off" | "library" | "chosen")
                && (mode == "chosen" || ids.is_empty())
            {
                let mut args = json!({"mode": mode});
                if mode == "chosen" && !ids.is_empty() {
                    args["trackIds"] = json!(ids);
                }
                args
            } else {
                return Err(usage.into());
            };
            if opts.has("--dry-run") {
                args["dryRun"] = json!(true);
            }
            mutating("set_soulseek_share", args)
        }
        "download-server" if rest.is_empty() => query(
            "download_server_status",
            Map::new(),
            Shape::Record,
            true,
            None,
        ),
        "downloads" if rest == ["--on-server"] => query(
            "list_download_operations",
            Map::from_iter([("linked".into(), json!(true))]),
            Shape::Record,
            true,
            None,
        ),
        "downloads" if rest.first().map(String::as_str) == Some("retry-import") => {
            let id = rest
                .get(1)
                .filter(|v| !v.starts_with("--"))
                .ok_or("downloads retry-import needs a job or operation id")?
                .clone();
            let opts = parse_opts(&rest[2..], &[], &["--dry-run"])?;
            let key = if id.len() == 36 && id.matches('-').count() == 4 {
                "operationId"
            } else {
                "jobId"
            };
            let mut args = json!({ key: id });
            if opts.has("--dry-run") {
                args["dryRun"] = json!(true);
            }
            mutating("retry_download_import", args)
        }
        "downloads" if rest.first().map(String::as_str) == Some("clean") => {
            let opts = parse_opts(&rest[1..], &[], &["--dry-run"])?;
            let mut args = json!({});
            if opts.has("--dry-run") {
                args["dryRun"] = json!(true);
            }
            mutating("remove_unavailable_downloads", args)
        }
        "downloads" => {
            let opts = parse_opts(
                rest,
                &[
                    "--status", "--source", "--artist", "--album", "--format", "--since", "--query",
                ],
                &[],
            )?;
            let mut args = page_args(g, DEFAULT_LIMIT, 100);
            for (flag, key) in [
                ("--status", "status"),
                ("--source", "source"),
                ("--artist", "artist"),
                ("--album", "album"),
                ("--format", "format"),
                ("--since", "since"),
                ("--query", "query"),
            ] {
                if let Some(value) = opts.val(flag) {
                    args.insert(key.into(), json!(value));
                }
            }
            query("download_jobs", args, Shape::Jobs, true, None)
        }
        "radio" => parse_radio(rest, g)?,
        "sync" => parse_sync(rest)?,
        "server" if matches!(rest.first().map(String::as_str), Some("guests" | "party")) => {
            let (get, set) = if rest[0] == "guests" {
                ("get_guest_access", "set_guest_access")
            } else {
                ("get_party", "set_party_settings")
            };
            match &rest[1..] {
                [] => query(get, Map::new(), Shape::Record, false, None),
                [raw] => mutating(set, build_generic(set, Some(raw), &[])?.args),
                _ => return Err(format!("usage: server {} [JSON]", rest[0])),
            }
        }
        "server" | "servers" if rest.first().map(String::as_str) == Some("visibility") => {
            parse_server_visibility(&rest[1..])?
        }
        "server" | "servers" => parse_server_link(rest)?,
        "note" | "notes" => parse_note(rest, g)?,
        "bookmarks" | "bookmark" => parse_bookmarks(rest, g)?,
        "watches" | "watch" => parse_watches(rest)?,
        "youtube" | "yt-dlp" => parse_youtube(rest)?,
        "lyrics" => parse_lyrics(rest)?,
        "transcript" => match rest {
            [video] => query(
                "get_youtube_transcript",
                {
                    let mut m = Map::new();
                    m.insert("videoId".into(), json!(video));
                    m
                },
                Shape::Record,
                true,
                None,
            ),
            _ => return Err("usage: transcript <videoId>".into()),
        },
        "analysis" => parse_analysis(rest)?,
        "detections" => parse_detections(rest)?,
        "portable" => parse_portable(rest)?,
        "reset" => parse_reset(rest)?,
        "prefs" => parse_prefs(rest)?,
        "mirror" => parse_mirror(rest)?,
        "bindings" => parse_bindings(rest)?,
        "hierarchy-save" => {
            let o = parse_opts(rest, &[], &["--dry-run"])?;
            let [file] = o.pos.as_slice() else {
                return Err("usage: hierarchy-save <file.json> [--dry-run]".into());
            };
            let hierarchy: Value = serde_json::from_str(&read_text_file(file)?)
                .map_err(|e| format!("{file} is not valid JSON: {e}"))?;
            let mut m = Map::new();
            m.insert("hierarchy".into(), hierarchy);
            if o.has("--dry-run") {
                m.insert("dryRun".into(), json!(true));
            }
            mutating("save_playlist_hierarchy", Value::Object(m))
        }
        "popular" => {
            let o = parse_opts(
                rest,
                &["--from", "--to", "--country", "--genre", "--type"],
                &["--compilations"],
            )?;
            let year = |name: &str| -> Result<u64, String> {
                parse_num(
                    name,
                    o.val(name).ok_or("popular needs --from YEAR --to YEAR")?,
                    1,
                )
            };
            if !o.pos.is_empty() {
                return Err("popular takes only options: --from YEAR --to YEAR".into());
            }
            let mut m = page_args(g, 20, 50);
            m.insert("fromYear".into(), json!(year("--from")?));
            m.insert("toYear".into(), json!(year("--to")?));
            for (option, argument) in [
                ("--country", "countryCode"),
                ("--genre", "genre"),
                ("--type", "type"),
            ] {
                if let Some(value) = o.val(option) {
                    m.insert(argument.into(), json!(value));
                }
            }
            if o.has("--compilations") {
                m.insert("includeCompilations".into(), json!(true));
            }
            query("get_period_popularity", m, Shape::Popular, true, None)
        }
        "backup" | "backups" => parse_backup(rest)?,
        "roots" => parse_roots(rest)?,
        "files" => parse_files(rest)?,
        "deps" | "dependencies" => {
            parse_opts(rest, &[], &[])?;
            query("check_dependencies", Map::new(), Shape::Record, true, None)
        }
        "settings" => parse_settings(rest)?,
        "search" => {
            let o = parse_opts(
                rest,
                &["--source", "--kind", "--cursor", "--page", "--uploaded"],
                &[],
            )?;
            let q = o.pos_text().ok_or("search needs a query")?;
            let sources: Vec<String> = o
                .val("--source")
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let kinds: Vec<String> = o
                .val("--kind")
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let sources = if let Some(window) = o.val("--uploaded") {
                if !matches!(window, "hour" | "today" | "week" | "month" | "year" | "any") {
                    return Err("--uploaded needs any, hour, today, week, month or year".into());
                }
                if sources.is_empty() {
                    vec!["youtube".to_owned()]
                } else {
                    sources
                }
            } else {
                sources
            };
            let artists_only = sources.is_empty() && kinds == ["artist"];
            if artists_only {
                let mut m = Map::new();
                m.insert("query".into(), json!(q));
                if let Some(p) = o.val("--page") {
                    m.insert("page".into(), json!(parse_num("--page", p, 1)?));
                }
                query("search_artists", m, Shape::ArtistSearch, false, None)
            } else if sources.is_empty() && kinds.is_empty() {
                let mut m = page_args(g, DEFAULT_LIMIT, 100);
                m.insert("query".into(), json!(q));
                query("search_library", m, Shape::Tracks, true, None)
            } else {
                if g.offset.is_some() {
                    return Err(
                        "--offset is not supported with --source/--kind; use --cursor".into(),
                    );
                }
                let mut m = Map::new();
                m.insert("query".into(), json!(q));
                if !sources.is_empty() {
                    m.insert("sourceIds".into(), json!(sources));
                }
                if !kinds.is_empty() {
                    m.insert("kinds".into(), json!(kinds));
                }
                m.insert(
                    "limit".into(),
                    json!(g.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 100)),
                );
                insert_opt(&mut m, "cursor", o.val("--cursor"));
                insert_opt(&mut m, "uploaded", o.val("--uploaded"));
                query("discover_music", m, Shape::Discover, true, None)
            }
        }
        "artist" => {
            let o = parse_opts(rest, &["--section", "--cursor", "--type"], &[])?;
            let who = o.pos_text().ok_or("artist needs a name or provider:id")?;
            let section = match o.val("--section") {
                Some(s) => parse_section(s)?,
                None => Section::Overview,
            };
            Action::Artist(ArtistReq {
                target: parse_artist_target(&who),
                section,
                cursor: o.val("--cursor").map(str::to_string),
                release_type: o.val("--type").map(|s| s.to_ascii_lowercase()),
            })
        }
        "album" | "release" => {
            let o = parse_opts(rest, &["--artist", "--cursor"], &["--editions"])?;
            let who = o
                .pos_text()
                .ok_or("album/release needs a title or provider:id")?;
            match parse_artist_target(&who) {
                ArtistTarget::Ref { provider, id } => {
                    let artist = o
                        .val("--artist")
                        .ok_or("a release ref needs --artist <name|provider:id>")?;
                    Action::Release(ReleaseReq {
                        artist: parse_artist_target(artist),
                        provider,
                        id,
                        editions: o.has("--editions"),
                        cursor: o.val("--cursor").map(str::to_string),
                    })
                }
                ArtistTarget::Name(title) => {
                    let mut m = page_args(g, DEFAULT_LIMIT, 200);
                    m.insert("kind".into(), json!("album"));
                    m.insert("query".into(), json!(title));
                    query("list_library_entities", m, Shape::Entities, true, None)
                }
            }
        }
        other => return Err(format!("unknown command: {other}\n{USAGE}")),
    })
}

/// `burrata sync start|status|accept|decline|confirm|now|stop|remove|restore|use-connections`.
/// A code given on the command line is visible to other users in `ps`: it is
/// still accepted, with a warning. Without it, the code is read from stdin
/// (a pipe, or typed at a prompt).
fn secret_arg(arg: Option<&String>, what: &str) -> Result<String, String> {
    if let Some(value) = arg {
        eprintln!("warning: {what} on the command line can be seen by other users; omit it to be asked instead");
        return Ok(value.clone());
    }
    use std::io::{IsTerminal, Write};
    if std::io::stdin().is_terminal() {
        eprint!("Enter {what}: ");
        let _ = std::io::stderr().flush();
    }
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|_| format!("could not read {what}"))?;
    let line = line.trim().to_owned();
    if line.is_empty() {
        return Err(format!("{what} is empty"));
    }
    Ok(line)
}

/// `server visibility [--tailscale on|off] [--local-network on|off] [--guest-page on|off]
/// [--guest-port N]`: where a headless server is reachable from (owner devices only).
fn parse_server_visibility(rest: &[String]) -> Result<Action, String> {
    let o = parse_opts(
        rest,
        &[
            "--tailscale",
            "--local-network",
            "--guest-page",
            "--guest-port",
        ],
        &[],
    )?;
    let flag = |name: &str| -> Result<Option<bool>, String> {
        match o.val(name) {
            None => Ok(None),
            Some("on" | "true" | "yes") => Ok(Some(true)),
            Some("off" | "false" | "no") => Ok(Some(false)),
            Some(_) => Err(format!("{name} takes on or off")),
        }
    };
    let mut args = Map::new();
    for (name, key) in [
        ("--tailscale", "tailscale"),
        ("--local-network", "localNetwork"),
        ("--guest-page", "guestHttp"),
    ] {
        if let Some(value) = flag(name)? {
            args.insert(key.into(), json!(value));
        }
    }
    if let Some(port) = o.val("--guest-port") {
        let port: u16 = port
            .parse()
            .map_err(|_| "--guest-port takes a port number")?;
        args.insert("guestPort".into(), json!(port));
    }
    if args.is_empty() {
        Ok(query(
            "get_server_visibility",
            args,
            Shape::Record,
            false,
            None,
        ))
    } else {
        Ok(mutating("set_server_visibility", Value::Object(args)))
    }
}

/// `servers [status|list [library|downloads|device]] | servers link <library|downloads|device>
/// <link-or-number> [--name N] [--fingerprint SHA256:..] | servers unlink <library|downloads>
/// | servers unlink device <peer> | servers access <peer>`. `device` is a server or device to
/// sync with; this device only dials out, so its own sharing can stay off.
fn parse_server_link(rest: &[String]) -> Result<Action, String> {
    let kind_of = |value: Option<&String>| match value.map(String::as_str) {
        Some(kind @ ("library" | "downloads" | "device")) => Ok(kind.to_owned()),
        _ => Err("name the server kind: library, downloads or device".to_owned()),
    };
    let sub = rest.first().map(String::as_str);
    let tail = if rest.is_empty() { rest } else { &rest[1..] };
    Ok(match sub {
        None | Some("status") | Some("list") => {
            let o = parse_opts(tail, &[], &[])?;
            let mut args = Map::new();
            if let Some(kind) = o.pos.first() {
                args.insert("kind".into(), json!(kind_of(Some(kind))?));
            }
            query("get_server_link_status", args, Shape::Record, false, None)
        }
        Some("link") => {
            let o = parse_opts(tail, &["--name", "--fingerprint", "--tailnet"], &[])?;
            let kind = kind_of(o.pos.first())?;
            // One click, no code: a server of the same Tailscale account.
            if let Some(target) = o.val("--tailnet") {
                let mut args = json!({"kind": kind, "tailnet": target});
                if let Some(name) = o.val("--name") {
                    args["name"] = json!(name);
                }
                return Ok(mutating("link_server", args));
            }
            let text = o.pos[1..].join(" ");
            if text.trim().is_empty() {
                return Err("servers link <library|downloads> <pairing link or number>".into());
            }
            let mut args = json!({"kind": kind});
            // A bare number is searched for; anything else is a pasted link.
            if text
                .chars()
                .all(|c| c.is_ascii_digit() || c == ' ' || c == '-')
            {
                args["code"] = json!(text);
            } else {
                args["link"] = json!(text);
            }
            if let Some(name) = o.val("--name") {
                args["name"] = json!(name);
            }
            if let Some(fp) = o.val("--fingerprint") {
                args["fingerprint"] = json!(fp);
            }
            mutating("link_server", args)
        }
        Some("unlink") => {
            let o = parse_opts(tail, &[], &[])?;
            let kind = kind_of(o.pos.first())?;
            let mut args = json!({"kind": kind});
            if kind == "device" {
                let peer = o
                    .pos
                    .get(1)
                    .ok_or("servers unlink device <peer id or name>")?;
                args["peer"] = json!(peer);
            }
            mutating("unlink_server", args)
        }
        Some("tailnet") => {
            parse_opts(tail, &[], &[])?;
            query(
                "list_tailnet_servers",
                Map::new(),
                Shape::Record,
                false,
                None,
            )
        }
        Some("access") => {
            let o = parse_opts(tail, &[], &[])?;
            let peer = o.pos.first().ok_or("servers access <peer id or name>")?;
            mutating("request_device_sync_access", json!({"peer": peer}))
        }
        Some(other) => {
            return Err(format!(
                "unknown servers action {other}; use status, list, link, unlink or access"
            ))
        }
    })
}

fn parse_sync(rest: &[String]) -> Result<Action, String> {
    let sub = rest.first().map(|s| s.as_str());
    let tail = if rest.is_empty() { rest } else { &rest[1..] };
    let step = |action: &str, extra: Value| {
        let mut args = json!({"action": action});
        if let (Some(map), Some(more)) = (args.as_object_mut(), extra.as_object()) {
            map.extend(more.clone());
        }
        mutating("start_device_sync", args)
    };
    Ok(match sub {
        None | Some("status") => {
            parse_opts(tail, &[], &[])?;
            query(
                "get_device_sync_status",
                Map::new(),
                Shape::Record,
                false,
                None,
            )
        }
        Some("start") => {
            let o = parse_opts(tail, &["--categories"], &["--dry-run"])?;
            let peer = o
                .pos
                .first()
                .ok_or("sync start needs a paired device name")?;
            let mut args = json!({"action": "request", "peer": peer});
            if let Some(list) = o.val("--categories") {
                args["categories"] = json!(list.split(',').map(str::trim).collect::<Vec<_>>());
            }
            if o.flags.contains("--dry-run") {
                args["dryRun"] = json!(true);
            }
            mutating("start_device_sync", args)
        }
        Some("accept") | Some("decline") => {
            let o = parse_opts(tail, &["--categories"], &["--replace-identity"])?;
            let mut extra = json!({});
            if let Some(peer) = o.pos.first() {
                extra["peer"] = json!(peer);
            }
            if let Some(list) = o.val("--categories") {
                extra["categories"] = json!(list.split(',').map(str::trim).collect::<Vec<_>>());
            }
            if o.flags.contains("--replace-identity") {
                extra["replaceIdentity"] = json!(true);
            }
            step(sub.unwrap_or("accept"), extra)
        }
        Some("confirm") => {
            let o = parse_opts(tail, &[], &["--replace-identity"])?;
            let Some(peer) = o.pos.first() else {
                return Err(
                    "sync confirm needs a device name (the code is read from stdin)".into(),
                );
            };
            let code = secret_arg(o.pos.get(1), "the confirmation code")?;
            let mut extra = json!({"peer": peer, "code": code});
            if o.flags.contains("--replace-identity") {
                extra["replaceIdentity"] = json!(true);
            }
            step("confirm", extra)
        }
        Some("pair") => {
            let o = parse_opts(tail, &["--fingerprint"], &[])?;
            let (Some(address), Some(code)) = (o.pos.first(), o.pos.get(1)) else {
                return Err(
                    "sync pair needs the other device's address and its pairing code".into(),
                );
            };
            let mut extra = json!({"address": address, "code": code});
            if let Some(fp) = o.val("--fingerprint") {
                extra["fingerprint"] = json!(fp);
            }
            step("pairPeer", extra)
        }
        Some("approve") => {
            let o = parse_opts(tail, &[], &[])?;
            step(
                "approveDevice",
                json!({"peer": o.pos.first().ok_or("sync approve needs a device id or key fingerprint")?}),
            )
        }
        Some("allow-hub") => {
            let o = parse_opts(tail, &[], &[])?;
            let Some(hub) = o.pos.first() else {
                return Err("sync allow-hub needs a hub and the providers to allow".into());
            };
            step(
                "allowHub",
                json!({"peer": hub, "providers": o.pos.iter().skip(1).collect::<Vec<_>>()}),
            )
        }
        Some("forget-removal") => {
            let o = parse_opts(tail, &[], &[])?;
            step(
                "forgetRemoval",
                json!({"peer": o.pos.first().ok_or("sync forget-removal needs a device")?}),
            )
        }
        Some("now") => step("syncNow", json!({})),
        Some("remove") => {
            let o = parse_opts(tail, &[], &[])?;
            step(
                "removeDevice",
                json!({"peer": o.pos.first().ok_or("sync remove needs a device")?}),
            )
        }
        Some("restore") => {
            let o = parse_opts(tail, &[], &[])?;
            let (Some(kind), Some(key)) = (o.pos.first(), o.pos.get(1)) else {
                return Err("sync restore needs a kind and a key (see sync status, trash)".into());
            };
            step("restore", json!({"kind": kind, "key": key}))
        }
        Some("use-connections") => {
            let o = parse_opts(tail, &[], &[])?;
            step("useConnections", json!({"providers": o.pos}))
        }
        Some("stop") => {
            let o = parse_opts(tail, &[], &[])?;
            mutating(
                "stop_device_sync",
                json!({"peer": o.pos.first().ok_or("sync stop needs a device")?}),
            )
        }
        Some(other) => return Err(format!("unknown sync subcommand: {other}")),
    })
}

fn parse_radio(rest: &[String], g: &Globals) -> Result<Action, String> {
    let sub = rest.first().map(|s| s.as_str());
    let tail = if rest.is_empty() { rest } else { &rest[1..] };
    Ok(match sub {
        None | Some("list") => {
            parse_opts(tail, &[], &[])?;
            query(
                "list_radio_stations",
                Map::new(),
                Shape::Stations,
                false,
                None,
            )
        }
        Some("search") => {
            let o = parse_opts(tail, &["--country", "--tag"], &[])?;
            let mut m = Map::new();
            insert_opt(&mut m, "query", o.pos_text().as_deref());
            insert_opt(&mut m, "country", o.val("--country"));
            insert_opt(&mut m, "tag", o.val("--tag"));
            if m.is_empty() {
                return Err("radio search needs a query, --country or --tag".into());
            }
            m.insert(
                "limit".into(),
                json!(g.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 50)),
            );
            query("search_radio_stations", m, Shape::Stations, false, None)
        }
        Some("info") | Some("play") => {
            let o = parse_opts(tail, &[], &[])?;
            let id = o.pos.first().ok_or("radio info/play needs a station id")?;
            if sub == Some("play") {
                if o.pos.len() != 1 {
                    return Err("radio play needs exactly one station id".into());
                }
                mutating("play_radio_station", json!({"stationId": id}))
            } else {
                query(
                    "get_station_details",
                    json!({"stationId": id})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    Shape::Record,
                    true,
                    None,
                )
            }
        }
        Some(other) => return Err(format!("unknown radio subcommand: {other}")),
    })
}

/// Read credentials permit cache writes. The CLI's --read-only flag excludes them.
const CACHING_TOOLS: &[&str] = &[
    "browse_soulseek_directory",
    "browse_spotify_track",
    "catalog_artist_corroborate",
    "catalog_artist_crosswalk",
    "catalog_artist_suggestions",
    "catalog_search_identity_links",
    "catalog_search_release_links",
    "discover_music",
    "get_artist_ai_text",
    "get_artist_popularity",
    "get_artist_profile",
    "get_artist_top_tracks",
    "get_artist_tracks",
    "get_catalog_work",
    "get_chart",
    "get_discogs_master_versions",
    "get_lastfm_top_track_artwork",
    "get_lyrics",
    "get_period_popularity",
    "get_release_tracks",
    "get_song_radio",
    "get_track_details",
    "inspect_source_chapters",
    "list_artists_by_area",
    "list_composer_works",
    "list_work_recordings",
    "lookup_recording_artwork",
    "prepare_bandcamp_playback_source",
    "prepare_download_match_identity",
    "prepare_playback_catalog_identity",
    "prepare_spotify_recording_crosswalk",
    "read_analysis_cache_record",
    "rename_this_device",
    "resolve_artist_biography_entities",
    "resolve_artist_biography_links",
    "resolve_bandcamp_artist_alias",
    "resolve_classical_work_composer",
    "resolve_radio_station_artwork",
    "resolve_radio_station_artwork_large",
    "resolve_recording_metadata",
    "resolve_track_album",
    "resolve_youtube_link",
    "search_artist_areas",
    "search_audio_sources",
    "search_source",
    "search_tracks",
    "verify_spotify_album_membership",
];

/// Registered read tools without the CacheWrite effect. Unknown tools fail closed.
const PURE_READ_TOOLS: &[&str] = &[
    "get_beat_correction",
    "youtube_upload_dates",
    "check_downloads_page",
    "get_directory_sort_availability",
    "load_browser_import",
    "preview_import_tracks",
    "preview_unsorted_library_entries",
    "start_directory_sort_availability",
    "analysis_status",
    "assess_download_source",
    "browse_directory",
    "browse_jellyfin",
    "browse_remote_artist_tracks",
    "browse_subsonic",
    "browse_youtube_channel_videos",
    "cached_spotify_artist_ref",
    "cancel_slskd_search",
    "capture_main_ui",
    "catalog_search_verified_playback_links",
    "check_dependencies",
    "check_library_files",
    "check_youtube_support_update",
    "count_assets",
    "diagnose_youtube_support",
    "download_jobs",
    "estimate_backup",
    "explain_playback_failure",
    "filter_owned_for_download",
    "find_download_candidates",
    "find_server_candidates",
    "get_acquisition_preferences",
    "get_app_status",
    "get_artist_artwork",
    "get_artist_collaborations",
    "get_artist_discography",
    "get_artist_overrides",
    "get_artist_releases",
    "get_asset_by_id",
    "get_automation_audit",
    "get_autotag_settings",
    "get_autotag_status",
    "get_backup_job",
    "get_backup_schedule",
    "get_cached_track_album",
    "get_capabilities",
    "get_device_name",
    "get_catalog_release_download_status",
    "get_changes",
    "get_chart_memberships",
    "get_connections",
    "get_directory_scan",
    "get_download_operation",
    "get_history_mirror_options",
    "get_library_entity",
    "get_live_show",
    "list_live_shows",
    "list_live_venues",
    "search_live_artists",
    "search_live_songs",
    "get_jellyfin_status",
    "get_jellyfin_track_artwork",
    "get_library_track_membership",
    "get_lidarr_status",
    "get_live_bpm",
    "get_output_delay",
    "get_live_playback_estimates",
    "get_local_playlist_download_status",
    "get_album_loudness",
    "get_loudness_analysis_status",
    "get_loudness_settings",
    "get_managed_provider_session_status",
    "get_managed_slskd_download_settings",
    "get_musicbrainz_recording_credits",
    "get_notes",
    "get_organize_downloads",
    "get_party_state",
    "get_playback_diagnostics_report",
    "get_playback_diagnostics_status",
    "get_playback_history_entry",
    "get_playback_snapshot",
    "get_playlist",
    "get_playlist_artwork",
    "get_playlist_enrichment_status",
    "get_playlist_hierarchy",
    "get_playlist_mirror_options",
    "get_playlist_preferences",
    "get_playlist_sync_preview",
    "get_radio_history_setting",
    "get_radio_playlist_option",
    "get_radio_song_track",
    "get_regional_song_chart",
    "get_release_editions",
    "get_release_setup",
    "get_subsonic_status",
    "get_subsonic_track_artwork",
    "get_cached_stream_analysis",
    "get_cached_stream_media_analysis",
    "find_soulseek_album_candidates",
    "get_playback_waveform",
    "list_local_album_matches",
    "enrich_chapters",
    "get_relocate_assets_undo",
    "get_remote_album_tracks",
    "get_remote_artist",
    "get_remote_playlist",
    "get_remote_playlist_import_job",
    "get_remote_track",
    "get_selected_analysis",
    "get_settings",
    "get_my_permissions",
    "get_server_link_status",
    "get_server_visibility",
    "list_tailnet_servers",
    "get_sidebar_layout",
    "get_slskd_search",
    "get_slskd_shares",
    "get_soulseek_share",
    "get_station_details",
    "get_track",
    "get_track_detections",
    "get_track_library_summary",
    "get_tracks",
    "get_waveform_analysis",
    "get_youtube_support_status",
    "get_youtube_transcript",
    "identify_radio_station",
    "inspect_audio_source",
    "inspect_backup",
    "inspect_native_output",
    "inspect_playback_layout",
    "inspect_search_cards",
    "inspect_search_ui",
    "library_artists_by_area",
    "library_stats",
    "lidarr_album_status",
    "list_artist_local_assets_page",
    "list_assets",
    "list_assets_by_ids",
    "list_backups",
    "list_browser_imports",
    "list_collections",
    "list_deleted_collections",
    "list_directory_children",
    "list_directory_roots",
    "list_saf_library_folders",
    "scan_saf_library_folder",
    "list_download_operations",
    "download_server_status",
    "list_download_watches",
    "list_enrichment_suggestions",
    "list_favorite_track_ids",
    "list_dictionaries",
    "list_genres",
    "list_library_albums_for_track",
    "list_library_entities",
    "list_library_entity_tracks",
    "list_notes",
    "list_playback_history",
    "list_playlists",
    "list_radio_playlist_targets",
    "list_radio_stations",
    "list_recent_failures",
    "list_release_owned_tracks",
    "list_remote_playlist_bindings",
    "list_remote_playlists",
    "list_search_sources",
    "list_snapshots",
    "list_track_bookmarks",
    "list_track_files",
    "list_track_files_for_recordings",
    "list_track_info_files",
    "list_track_prefix",
    "list_tracks",
    "list_tracks_page",
    "load_snapshot",
    "load_youtube_transcript",
    "load_youtube_video_description",
    "local_ownership",
    "match_artist_playback_sources",
    "notes_album_summaries",
    "notes_markers",
    "playback_state",
    "poll_music_search",
    "poll_radio_station",
    "poll_search_source",
    "preview_artist_links",
    "preview_backup_restore",
    "preview_history_playlist_export",
    "get_folder_index_status",
    "preview_organize_downloads",
    "preview_portable_playlist_export",
    "preview_relocate_assets",
    "public_spotify_duration_repair_running",
    "query_tracks",
    "remote_playlist_connection_status",
    "render_history_playlist_export",
    "render_portable_playlist_export",
    "resolve_any",
    "resolve_portable_playback_candidate",
    "resolve_youtube_display_artist",
    "scan_local_playlists",
    "search_albums",
    "search_artists",
    "search_library",
    "search_lyric_candidates",
    "search_playback_history",
    "search_radio_stations",
    "search_remote_playlist_writeback_candidates",
    "search_remote_playlists",
    "start_slskd_search",
    "test_connections",
    "ui_list_library_entities",
    "ui_list_tracks_page",
    "wait_for",
    "lookup_dictionary_word",
    "lookup_word_online",
];

/// Read-scoped tools whose only cache writes are metadata/evidence caches (no library rows),
/// so `--read-only` follows the registry scope and allows them.
const READ_ONLY_CACHE_OK: &[&str] = &[
    "catalog_artist_corroborate",
    "catalog_artist_crosswalk",
    "get_artist_profile",
];

fn read_only_tool_allowed(tool: &str) -> bool {
    // Artist membership is a read-scoped operation reserved for the library owner.
    if tool == "library_artists_by_area" {
        return false;
    }
    if CACHING_TOOLS.contains(&tool) {
        READ_ONLY_CACHE_OK.contains(&tool)
    } else {
        PURE_READ_TOOLS.contains(&tool)
    }
}

/// Whether CLI preflight must refuse the action under `--read-only`.
fn is_mutating(action: &Action) -> bool {
    match action {
        Action::Query(q) => q.mutating || !read_only_tool_allowed(&q.call.tool),
        Action::Call(c) => !read_only_tool_allowed(&c.tool),
        Action::Concerts(req) => !read_only_tool_allowed(&req.call.tool),
        Action::ResolvePlayback(_) => true,
        // release tracks and artist profile/recordings write tracks into the library cache
        Action::Release(_) => true,
        Action::Start(_) | Action::Stop => true,
        Action::Artist(a) => matches!(a.section, Section::Overview | Section::Tracks),
        _ => false,
    }
}

// ---------- Result shaping ----------

#[derive(Debug, Default, PartialEq)]
struct Meta {
    total: Option<u64>,
    has_more: bool,
    next_cursor: Option<String>,
    offset: u64,
}

#[derive(Debug)]
struct Block {
    shape: Shape,
    items: Vec<Value>,
    meta: Meta,
    header: Option<String>,
}

/// Add a derived `ref` ("provider:id") for artist/release style entries.
fn enrich(mut item: Value) -> Value {
    if item.get("ref").is_none() {
        let r = ["release", "artist"].iter().find_map(|k| {
            let o = item.get(*k)?.as_object()?;
            Some(format!(
                "{}:{}",
                o.get("provider")?.as_str()?,
                o.get("id")?.as_str()?
            ))
        });
        if let (Some(r), Some(obj)) = (r, item.as_object_mut()) {
            obj.insert("ref".into(), json!(r));
        }
    }
    item
}

fn extract_items(shape: Shape, v: &Value) -> Vec<Value> {
    if shape == Shape::Record {
        return vec![v.clone()];
    }
    if shape == Shape::Queue {
        let Some(rows) = v["queue"].as_array() else {
            return Vec::new();
        };
        // Both arrays describe this page. Never infer an occurrence from the
        // track ID, absolute offset or another page of a changing queue.
        let ids = v["queueEntryIds"]
            .as_array()
            .filter(|ids| ids.len() <= 200 && ids.len() == rows.len());
        let marker = v["pauseAfterEntryId"].as_str();
        return rows
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, row)| {
                let mut row = enrich(row);
                if let Some(fields) = row.as_object_mut() {
                    let id = ids.and_then(|ids| {
                        let id = ids[i].as_str()?;
                        (playback::valid_pause_entry(id)
                            && ids
                                .iter()
                                .filter(|v| v.as_str() == Some(id))
                                .take(2)
                                .count()
                                == 1)
                            .then_some(id)
                    });
                    fields.insert("entryId".into(), json!(id));
                    fields.insert("pauseAfter".into(), json!(id.is_some() && id == marker));
                }
                row
            })
            .collect();
    }
    let list: Vec<Value> = if shape == Shape::Discover {
        v["pages"]
            .as_array()
            .map(|pages| {
                pages
                    .iter()
                    .flat_map(|p| {
                        let src = p["sourceId"].clone();
                        p["results"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(move |mut r| {
                                if let Some(o) = r.as_object_mut() {
                                    o.entry("sourceId").or_insert_with(|| src.clone());
                                }
                                r
                            })
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        ["items", "tracks", "stations", "results", "queue"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_array()))
            .cloned()
            .unwrap_or_default()
    };
    list.into_iter().map(enrich).collect()
}

fn extract_meta(v: &Value) -> Meta {
    let num = |ks: &[&str]| ks.iter().find_map(|k| v.get(*k).and_then(|x| x.as_u64()));
    Meta {
        total: num(&["total", "queueTotal"]),
        has_more: ["hasMore", "queueHasMore"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_bool()))
            .unwrap_or(false),
        next_cursor: v
            .get("nextCursor")
            .and_then(|c| c.as_str())
            .map(str::to_string),
        offset: num(&["offset", "queueOffset"]).unwrap_or(0),
    }
}

fn header_of(tool: &str, v: &Value) -> Option<String> {
    if tool == "get_playlist" {
        let name = v.pointer("/playlist/name")?.as_str()?;
        let id = v
            .pointer("/playlist/id")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        return Some(format!("playlist {name} ({id})"));
    }
    None
}

/// Apply a local offset/limit window to a fully fetched list.
fn slice_items(items: Vec<Value>, offset: u64, limit: Option<u64>) -> (Vec<Value>, Meta) {
    let total = items.len() as u64;
    let start = offset.min(total) as usize;
    let end = match limit {
        Some(l) => (start as u64 + l).min(total) as usize,
        None => total as usize,
    };
    let out: Vec<Value> = items[start..end].to_vec();
    (
        out,
        Meta {
            total: Some(total),
            has_more: (end as u64) < total,
            next_cursor: None,
            offset: start as u64,
        },
    )
}

fn make_block(q: &Query, result: &Value, g: &Globals) -> Block {
    let v = match q.unwrap {
        Some(k) => result.get(k).cloned().unwrap_or(Value::Null),
        None => result.clone(),
    };
    let header = header_of(&q.call.tool, &v);
    let items = extract_items(q.shape, &v);
    if q.server_paged || q.shape == Shape::Record {
        let meta = extract_meta(&v);
        Block {
            shape: q.shape,
            items,
            meta,
            header,
        }
    } else {
        let mut meta_src = extract_meta(&v);
        let (items, mut meta) = slice_items(items, g.offset.unwrap_or(0), g.limit);
        meta.next_cursor = meta_src.next_cursor.take();
        Block {
            shape: q.shape,
            items,
            meta,
            header,
        }
    }
}

// ---------- Rendering ----------

fn path_get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in path.split('.') {
        cur = match cur {
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => cur.get(seg)?,
        };
    }
    Some(cur)
}

fn fmt_clock(secs: f64) -> String {
    let t = secs.max(0.0).round() as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t % 3600 / 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

// Escape sequences, line breaks and direction overrides in provider text
// must never act as terminal commands. Leave JSON and raw output intact.
fn display_text(s: &str, width: usize) -> String {
    let text = s
        .chars()
        .take(width.saturating_add(1))
        .map(|c| {
            if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>();
    truncate(&text, width)
}

fn scalar_text(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.replace(['\n', '\r', '\t'], " "),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => format!("{f}"),
            _ => n.to_string(),
        },
        Value::Array(a) => {
            if a.is_empty() {
                return "-".into();
            }
            a.iter()
                .map(|x| match x.get("name").and_then(|n| n.as_str()) {
                    Some(n) => n.to_string(),
                    None => scalar_text(x),
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        Value::Object(_) => v.to_string(),
    }
}

/// Display text for one field of an item; durations render as m:ss.
fn field_text(item: &Value, field: &str, max: usize) -> String {
    let v = path_get(item, field).unwrap_or(&Value::Null);
    let last = field.rsplit('.').next().unwrap_or(field);
    if let (true, Some(f)) = (
        matches!(last, "durationSeconds" | "duration" | "position"),
        v.as_f64(),
    ) {
        return fmt_clock(f);
    }
    // A queue occurrence must remain usable when copied from a table.
    display_text(&scalar_text(v), if last == "entryId" { 256 } else { max })
}

/// Bulky keys left out of default record output (still available via --fields/json).
const NOISY_KEYS: &[&str] = &["provenance", "artworkUrl", "previewUrl"];

fn record_fields(item: &Value, wanted: Option<&[String]>) -> Vec<String> {
    match wanted {
        Some(f) => f.to_vec(),
        None => item
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, v)| !v.is_null() && !NOISY_KEYS.contains(&k.as_str()))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn block_fields(b: &Block, wanted: Option<&[String]>) -> Vec<String> {
    match wanted {
        Some(f) => f.to_vec(),
        None => b
            .shape
            .default_fields()
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

fn footer(meta: &Meta, shown: usize) -> Option<String> {
    let more = if meta.has_more {
        Some(format!("more: --offset {}", meta.offset + shown as u64))
    } else {
        meta.next_cursor
            .as_ref()
            .map(|c| format!("more: --cursor {c}"))
    };
    let count = match (meta.total, &meta.next_cursor) {
        (Some(t), Some(_)) => format!("showing {shown} of {t}+"),
        (Some(t), None) => format!("showing {shown} of {t}"),
        (None, _) => format!("showing {shown}"),
    };
    if more.is_none() && meta.total.is_none_or(|t| t == shown as u64) {
        return None;
    }
    Some(match more {
        Some(m) => format!("# {count}; {m}"),
        None => format!("# {count}"),
    })
}

fn render_table(header: &[String], rows: &[Vec<String>]) -> String {
    let n = header.len();
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate().take(n) {
            widths[i] = widths[i].max(c.chars().count());
        }
    }
    let line = |cells: &[String]| {
        let mut s = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                s.push_str("  ");
            }
            if i + 1 == cells.len() {
                s.push_str(c);
            } else {
                s.push_str(c);
                s.push_str(&" ".repeat(widths[i].saturating_sub(c.chars().count())));
            }
        }
        s
    };
    let mut out = vec![line(
        &header.iter().map(|h| h.to_uppercase()).collect::<Vec<_>>(),
    )];
    out.extend(rows.iter().map(|r| line(r)));
    out.join("\n")
}

fn project(item: &Value, fields: &[String]) -> Value {
    let mut m = Map::new();
    for f in fields {
        m.insert(f.clone(), path_get(item, f).cloned().unwrap_or(Value::Null));
    }
    Value::Object(m)
}

/// Render one block: (stdout body, notes for stderr such as headers and paging footers).
fn render_parts(b: &Block, fmt: Format, wanted: Option<&[String]>) -> (String, Vec<String>) {
    let mut lines: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    if let Some(h) = &b.header {
        if fmt != Format::Json {
            notes.push(format!("# {}", display_text(h, 512)));
        }
    }
    match (fmt, b.shape) {
        (Format::Json, Shape::Record) => {
            let item = b.items.first().cloned().unwrap_or(Value::Null);
            let v = match wanted {
                Some(f) => project(&item, f),
                None => item,
            };
            return (serde_json::to_string_pretty(&v).unwrap_or_default(), notes);
        }
        (Format::Json, _) => {
            let items: Vec<Value> = match wanted {
                Some(f) => b.items.iter().map(|i| project(i, f)).collect(),
                None => b.items.clone(),
            };
            let mut o = Map::new();
            o.insert("items".into(), Value::Array(items));
            if let Some(t) = b.meta.total {
                o.insert("total".into(), json!(t));
            }
            o.insert("offset".into(), json!(b.meta.offset));
            o.insert("hasMore".into(), json!(b.meta.has_more));
            if let Some(c) = &b.meta.next_cursor {
                o.insert("nextCursor".into(), json!(c));
            }
            if let Some(h) = &b.header {
                o.insert("header".into(), json!(h));
            }
            return (
                serde_json::to_string_pretty(&Value::Object(o)).unwrap_or_default(),
                notes,
            );
        }
        (_, Shape::Record) => {
            let item = b.items.first().cloned().unwrap_or(Value::Null);
            let fields = record_fields(&item, wanted);
            let max = if fmt == Format::Table { 60 } else { 200 };
            if fmt == Format::Table {
                let rows: Vec<Vec<String>> = fields
                    .iter()
                    .map(|f| vec![display_text(f, 128), field_text(&item, f, max)])
                    .collect();
                lines.push(render_table(&["field".into(), "value".into()], &rows));
            } else {
                for f in &fields {
                    lines.push(format!(
                        "{}: {}",
                        display_text(f, 128),
                        field_text(&item, f, max)
                    ));
                }
            }
        }
        (Format::Compact, _) => {
            let fields = block_fields(b, wanted);
            for it in &b.items {
                let cells: Vec<String> = fields.iter().map(|f| field_text(it, f, 120)).collect();
                lines.push(cells.join("\t"));
            }
            notes.extend(footer(&b.meta, b.items.len()));
        }
        (Format::Table, _) => {
            let fields = block_fields(b, wanted);
            let rows: Vec<Vec<String>> = b
                .items
                .iter()
                .map(|it| fields.iter().map(|f| field_text(it, f, 40)).collect())
                .collect();
            let labels = fields
                .iter()
                .map(|f| display_text(f, 128))
                .collect::<Vec<_>>();
            lines.push(render_table(&labels, &rows));
            notes.extend(footer(&b.meta, b.items.len()));
        }
    }
    (
        lines.join("\n"),
        notes.into_iter().map(|n| display_text(&n, 1024)).collect(),
    )
}

#[cfg(test)]
fn render_block(b: &Block, fmt: Format, wanted: Option<&[String]>) -> String {
    render_parts(b, fmt, wanted).0
}

fn render_blocks(
    blocks: &[Block],
    fmt: Format,
    wanted: Option<&[String]>,
) -> (String, Vec<String>) {
    let take = if fmt == Format::Json { 1 } else { blocks.len() };
    let mut bodies = Vec::new();
    let mut notes = Vec::new();
    for b in blocks.iter().take(take) {
        let (body, n) = render_parts(b, fmt, wanted);
        bodies.push(body);
        notes.extend(n);
    }
    (bodies.join("\n"), notes)
}

/// Locate a release in a discography page by provider and id.
fn find_release<'a>(items: &'a [Value], provider: &str, id: &str) -> Option<&'a Value> {
    items.iter().find(|i| {
        i.pointer("/release/provider").and_then(|v| v.as_str()) == Some(provider)
            && i.pointer("/release/id").and_then(|v| v.as_str()) == Some(id)
    })
}

fn filter_release_type(items: Vec<Value>, ty: Option<&str>) -> Vec<Value> {
    match ty {
        None => items,
        Some(t) => items
            .into_iter()
            .filter(|i| {
                i["primaryType"]
                    .as_str()
                    .is_some_and(|p| p.eq_ignore_ascii_case(t))
                    || i["secondaryTypes"].as_array().is_some_and(|a| {
                        a.iter()
                            .any(|s| s.as_str().is_some_and(|s| s.eq_ignore_ascii_case(t)))
                    })
            })
            .collect(),
    }
}

fn compact_now(state: &Value) -> Value {
    let t = &state["track"];
    json!({
        "status": state["status"],
        "title": t["title"],
        "artist": t["artist"],
        "position": state["position"],
        "duration": t.get("duration").or_else(|| state.get("duration")).cloned().unwrap_or(Value::Null),
    })
}

fn print_value(v: &Value, raw: bool) {
    let s = if raw {
        v.to_string()
    } else {
        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
    };
    println!("{s}");
}

// ---------- Execution ----------

fn call_tool(ep: &Endpoint, token: &str, call: &Call) -> Result<Value, CliError> {
    // Enforce the same policy on downstream calls, including terminal browsing
    // and fallback calls issued after a named command passes CLI preflight.
    if ep.read_only && !read_only_tool_allowed(&call.tool) {
        return Err(CliError::Usage(READ_ONLY_REFUSAL.into()));
    }
    let mut body = json!({"name": call.tool, "arguments": call.args});
    for (key, value) in &call.envelope {
        body[key] = value.clone();
    }
    let (status, resp) =
        http(ep, token, "POST", "/call", Some(&body)).map_err(CliError::Unreachable)?;
    if status != 401
        && resp["isError"] != true
        && (!(200..300).contains(&status) || resp.pointer("/structuredContent/result").is_none())
    {
        return Err(CliError::Unreachable(format!(
            "unexpected automation response (HTTP {status})"
        )));
    }
    interpret_call(status, &resp).map_err(CliError::Tool)
}

fn tool_call(tool: &str, args: Value) -> Call {
    Call {
        tool: tool.into(),
        args,
        ..Default::default()
    }
}

fn artist_json(provider: &str, id: &str) -> Value {
    json!({"provider": provider, "id": id})
}

/// Resolve a name or ref to (provider, id, display name when known).
fn resolve_artist(
    ep: &Endpoint,
    token: &str,
    target: &ArtistTarget,
) -> Result<(String, String, Option<String>), CliError> {
    match target {
        ArtistTarget::Ref { provider, id } => Ok((provider.clone(), id.clone(), None)),
        ArtistTarget::Name(n) => {
            let r = call_tool(ep, token, &tool_call("search_artists", json!({"query": n})))?;
            let first = r["results"]
                .as_array()
                .and_then(|a| a.first())
                .ok_or_else(|| CliError::Tool(format!("no artist found for \"{n}\"")))?;
            let provider = first["artist"]["provider"].as_str().unwrap_or_default();
            let id = first["artist"]["id"].as_str().unwrap_or_default();
            if provider.is_empty() || id.is_empty() {
                return Err(CliError::Tool("artist search returned no reference".into()));
            }
            Ok((
                provider.into(),
                id.into(),
                first["name"].as_str().map(str::to_string),
            ))
        }
    }
}

fn run_artist(
    ep: &Endpoint,
    token: &str,
    req: &ArtistReq,
    g: &Globals,
) -> Result<(Vec<Block>, Value), CliError> {
    let (provider, id, mut name) = resolve_artist(ep, token, &req.target)?;
    let aref = artist_json(&provider, &id);
    let mut args = json!({"artist": aref});
    if let Some(c) = &req.cursor {
        args["cursor"] = json!(c);
    }
    let head = |name: &Option<String>| {
        Some(format!(
            "artist {} ({provider}:{id})",
            name.as_deref().unwrap_or("?")
        ))
    };
    let client_q = |shape: Shape, r: &Value, items: Vec<Value>, header: Option<String>| {
        let (items, mut meta) = slice_items(
            items,
            g.offset.unwrap_or(0),
            Some(g.limit.unwrap_or(DEFAULT_LIMIT)),
        );
        meta.next_cursor = r["nextCursor"].as_str().map(str::to_string);
        Block {
            shape,
            items,
            meta,
            header,
        }
    };
    match req.section {
        Section::Overview => {
            let r = call_tool(
                ep,
                token,
                &tool_call("get_artist_profile", json!({"artist": aref})),
            )?;
            name = name.or_else(|| {
                r.pointer("/artist/name")
                    .and_then(|n| n.as_str())
                    .map(str::to_string)
            });
            let mut flat = r.clone();
            if let (Some(a), Some(o)) = (r["artist"].as_object(), flat.as_object_mut()) {
                for k in [
                    "name",
                    "artistType",
                    "country",
                    "beginDate",
                    "endDate",
                    "disambiguation",
                ] {
                    if let Some(v) = a.get(k) {
                        o.insert(k.into(), v.clone());
                    }
                }
                o.insert("ref".into(), json!(format!("{provider}:{id}")));
                o.remove("artist");
                for k in [
                    "topTracks",
                    "images",
                    "links",
                    "biographies",
                    "sourceCoverage",
                    "releases",
                    "warnings",
                    "imageUrl",
                    "biographySource",
                    "discogsAvailable",
                    "lastfmAvailable",
                ] {
                    o.remove(k);
                }
            }
            let top = extract_items(Shape::Tracks, &json!({"items": r["topTracks"]}));
            let mut blocks = vec![Block {
                shape: Shape::Record,
                items: vec![flat],
                meta: Meta::default(),
                header: head(&name),
            }];
            if !top.is_empty() {
                let (items, meta) =
                    slice_items(top, g.offset.unwrap_or(0), Some(g.limit.unwrap_or(10)));
                blocks.push(Block {
                    shape: Shape::Tracks,
                    items,
                    meta,
                    header: Some("top tracks".into()),
                });
            }
            Ok((blocks, r))
        }
        Section::Discography => {
            let r = call_tool(ep, token, &tool_call("get_artist_discography", args))?;
            let items = filter_release_type(
                extract_items(Shape::Releases, &r),
                req.release_type.as_deref(),
            );
            Ok((vec![client_q(Shape::Releases, &r, items, head(&name))], r))
        }
        Section::Tracks => {
            let r = call_tool(ep, token, &tool_call("get_artist_tracks", args))?;
            let items = extract_items(Shape::Tracks, &r);
            Ok((vec![client_q(Shape::Tracks, &r, items, head(&name))], r))
        }
        Section::Collaborations => {
            let r = call_tool(ep, token, &tool_call("get_artist_collaborations", args))?;
            let items = extract_items(Shape::Collabs, &r);
            Ok((vec![client_q(Shape::Collabs, &r, items, head(&name))], r))
        }
        Section::History => {
            if name.is_none() {
                let p = call_tool(
                    ep,
                    token,
                    &tool_call("get_artist_profile", json!({"artist": aref})),
                )?;
                name = p
                    .pointer("/artist/name")
                    .and_then(|n| n.as_str())
                    .map(str::to_string);
            }
            let n = name
                .clone()
                .ok_or_else(|| CliError::Tool("artist name unavailable".into()))?;
            let mut a = page_args(g, DEFAULT_LIMIT, 100);
            a.insert("query".into(), json!(n));
            let r = call_tool(
                ep,
                token,
                &tool_call("list_playback_history", Value::Object(a)),
            )?;
            let items = extract_items(Shape::History, &r);
            Ok((
                vec![Block {
                    shape: Shape::History,
                    items,
                    meta: extract_meta(&r),
                    header: head(&name),
                }],
                r,
            ))
        }
    }
}

fn run_release(
    ep: &Endpoint,
    token: &str,
    req: &ReleaseReq,
    g: &Globals,
) -> Result<(Vec<Block>, Value), CliError> {
    let (provider, id, name) = resolve_artist(ep, token, &req.artist)?;
    let aref = artist_json(&provider, &id);
    let mut cursor: Option<String> = None;
    let mut found: Option<Value> = None;
    for _ in 0..40 {
        let mut a = json!({"artist": aref});
        if let Some(c) = &cursor {
            a["cursor"] = json!(c);
        }
        let r = call_tool(ep, token, &tool_call("get_artist_discography", a))?;
        let items = r["items"].as_array().cloned().unwrap_or_default();
        if let Some(f) = find_release(&items, &req.provider, &req.id) {
            found = Some(f.clone());
            break;
        }
        match r["nextCursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    let release = found.ok_or_else(|| {
        CliError::Tool(format!(
            "release {}:{} not found in the discography of {}",
            req.provider,
            req.id,
            name.as_deref().unwrap_or(&id)
        ))
    })?;
    let header = Some(format!(
        "release {} ({}:{})",
        release["title"].as_str().unwrap_or("?"),
        req.provider,
        req.id
    ));
    if req.editions {
        let mut a = json!({"release": release, "artist": aref});
        if let Some(c) = &req.cursor {
            a["cursor"] = json!(c);
        }
        let r = call_tool(ep, token, &tool_call("get_release_editions", a))?;
        let items = extract_items(Shape::Releases, &r);
        let (items, mut meta) =
            slice_items(items, g.offset.unwrap_or(0), Some(g.limit.unwrap_or(100)));
        meta.next_cursor = r["nextCursor"].as_str().map(str::to_string);
        Ok((
            vec![Block {
                shape: Shape::Releases,
                items,
                meta,
                header,
            }],
            r,
        ))
    } else {
        let r = call_tool(
            ep,
            token,
            &tool_call(
                "get_release_tracks",
                json!({"release": release, "artist": aref}),
            ),
        )?;
        let items = extract_items(Shape::Tracks, &r);
        let (items, meta) = slice_items(items, g.offset.unwrap_or(0), g.limit);
        Ok((
            vec![Block {
                shape: Shape::Tracks,
                items,
                meta,
                header,
            }],
            r,
        ))
    }
}

fn output(blocks: &[Block], raw_value: &Value, g: &Globals) {
    if g.raw {
        print_value(raw_value, true);
    } else {
        let (body, notes) = render_blocks(blocks, g.format, g.fields.as_deref());
        for n in notes {
            eprintln!("{n}");
        }
        println!("{body}");
    }
}

fn automation_endpoint(g: &Globals) -> Result<(Endpoint, String), CliError> {
    if let Some(url) = &g.url {
        return remote_endpoint(url, g);
    }
    if g.token_file.is_some() || g.fingerprint.is_some() {
        return Err(CliError::Usage(
            "--token-file and --fingerprint need --url".into(),
        ));
    }
    let dir = g
        .data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or("cannot determine data directory; use --data-dir")?;
    resolve_endpoint(&dir, g.read_only).map_err(CliError::Unreachable)
}

fn run() -> Result<(), CliError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let p = parse_args(&args, std::env::var("BURRATA_DATA_DIR").ok())?;
    let g = p.g;
    match &p.action {
        Action::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Action::Version => {
            let info = client_info();
            println!("burrata-cli {} ({})", info.app_version, info.build_id);
            return Ok(());
        }
        Action::Terminal(options) => return terminal::run(options, &g),
        a if g.read_only && is_mutating(a) => {
            return Err(CliError::Usage(READ_ONLY_REFUSAL.into()));
        }
        Action::Start(options) => return background::start(options, &g),
        Action::Stop => return background::stop(&g),
        _ => {}
    }
    let (ep, token) = automation_endpoint(&g)?;
    match p.action {
        Action::Help | Action::Version | Action::Terminal(_) | Action::Start(_) | Action::Stop => {}
        Action::Tools => {
            let (status, resp) =
                http(&ep, &token, "GET", "/tools", None).map_err(CliError::Unreachable)?;
            if status == 401 {
                return Err(CliError::Tool(
                    "unauthorized: the automation credentials were rejected".into(),
                ));
            }
            let tools = resp["tools"]
                .as_array()
                .ok_or_else(|| CliError::Tool("unexpected tools response".into()))?;
            if g.raw {
                print_value(&Value::Array(tools.clone()), true);
            } else {
                for t in tools {
                    let desc = t["description"].as_str().unwrap_or("");
                    let first = desc.split(". ").next().unwrap_or(desc);
                    println!(
                        "{}\t{}",
                        display_text(t["name"].as_str().unwrap_or("?"), 128),
                        display_text(first, 512)
                    );
                }
            }
        }
        Action::Events(names) => {
            stream_events(&ep, &token, names.as_deref(), g.format)?;
        }
        Action::Now => {
            // Preserve the read-only status summary for existing scripts.
            let call = if g.read_only {
                tool_call("get_app_status", json!({"detail":"summary"}))
            } else {
                tool_call("playback_state", json!({"limit": 1}))
            };
            let r = call_tool(&ep, &token, &call)?;
            let out = if g.read_only { r } else { compact_now(&r) };
            print_value(&out, g.raw);
        }
        Action::Call(call) => {
            if matches!(call.tool.as_str(), "next_track" | "previous_track") {
                check_tool_known(&ep, &token, &call.tool)?;
            }
            let r = call_tool(&ep, &token, &call)?;
            print_value(&r, g.raw);
        }
        Action::Query(q) => {
            if q.call.tool == "playback_command" {
                check_tool_known(&ep, &token, &q.call.tool)?;
            }
            let r = call_tool(&ep, &token, &q.call)?;
            if q.mutating {
                print_value(&r, g.raw);
            } else {
                if q.shape == Shape::Discover && !g.raw {
                    for source in r["sources"].as_array().into_iter().flatten() {
                        let id = source["id"].as_str().unwrap_or("source");
                        match source["status"].as_str() {
                            Some("timeout") => {
                                eprintln!("{} search timed out", display_text(id, 128))
                            }
                            Some("error") => eprintln!("{} search failed", display_text(id, 128)),
                            _ => {}
                        }
                    }
                }
                let block = make_block(&q, &r, &g);
                output(&[block], &r, &g);
            }
        }
        Action::Concerts(req) => {
            let result = call_tool(&ep, &token, &req.call)?;
            concerts::print(&req, result, &g);
        }
        Action::ResolvePlayback(selection) => {
            let result = playback::play_selection(
                &selection,
                |call| call_tool(&ep, &token, &call),
                || {
                    automation_endpoint(&g)
                        .is_ok_and(|current| current.0 == ep && current.1 == token)
                },
            )?;
            print_value(&result, g.raw);
        }
        Action::Artist(req) => {
            let (blocks, r) = run_artist(&ep, &token, &req, &g)?;
            output(&blocks, &r, &g);
        }
        Action::Release(req) => {
            let (blocks, r) = run_release(&ep, &token, &req, &g)?;
            output(&blocks, &r, &g);
        }
    }
    Ok(())
}

fn check_tool_known(ep: &Endpoint, token: &str, tool: &str) -> Result<(), CliError> {
    let (status, resp) = http(ep, token, "GET", "/tools", None).map_err(CliError::Unreachable)?;
    require_listed_tool(status, &resp, tool)
}

fn require_listed_tool(status: u16, resp: &Value, tool: &str) -> Result<(), CliError> {
    if status == 401 {
        return Err(CliError::Tool(
            "unauthorized: the automation credentials were rejected".into(),
        ));
    }
    if status == 200
        && resp["tools"]
            .as_array()
            .is_some_and(|t| t.iter().any(|x| x["name"] == tool))
    {
        Ok(())
    } else {
        Err(CliError::Tool(format!(
            "this Burrata host does not expose {tool} for this connection"
        )))
    }
}

/// True when the command line asks for `--format json` (or `--format=json`): errors then go to stdout as JSON
/// too, so a script reads one stream.
fn wants_json_errors(args: &[String]) -> bool {
    args.iter().enumerate().any(|(i, a)| {
        a == "--format=json"
            || (a == "--format" && args.get(i + 1).map(String::as_str) == Some("json"))
    })
}

fn error_json(e: &CliError) -> Value {
    let kind = match e {
        CliError::Usage(_) => "USAGE",
        CliError::Unreachable(_) => "UNREACHABLE",
        CliError::Tool(_) => "TOOL_ERROR",
    };
    json!({"error": {"code": kind, "message": e.message(), "exitCode": e.code()}})
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run() {
        if wants_json_errors(&args) {
            println!("{}", error_json(&e));
        } else if e.message() == USAGE {
            eprintln!("{USAGE}");
        } else {
            eprintln!("burrata-cli: {}", display_text(e.message(), 2048));
        }
        std::process::exit(e.code());
    }
}

#[cfg(test)]
mod tests {
    /// A program on the port of a player that crashed, with its discovery file still there.
    #[test]
    fn a_stranger_on_a_players_port_never_sees_the_token() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let hears = heard.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut head = [0u8; 4096];
                let read = stream.read(&mut head).unwrap_or(0);
                hears
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&head[..read]));
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            }
        });
        let data = tempfile::tempdir().unwrap();
        let token = "a".repeat(64);
        burrata_daemon::discovery::write_file_for(
            data.path(),
            "automation.json",
            &format!("http://127.0.0.1:{port}/automation"),
            &token,
            "app",
            burrata_daemon::local_credential::LocalCredential::generate()
                .ok()
                .as_ref(),
        )
        .unwrap();
        assert!(super::resolve_endpoint(data.path(), false).is_err());
        let heard = heard.lock().unwrap();
        assert!(heard.starts_with("GET /v1/window/hello?nonce="), "{heard}");
        assert!(!heard.contains(&token));
    }

    use super::*;

    #[test]
    fn discovery_calls_outlast_the_provider_deadline() {
        let call = |tool: &str| read_timeout_for(Some(&json!({"name": tool, "arguments": {}})));
        assert!(call("discover_music") > Duration::from_secs(60));
        assert!(call("search_source") > Duration::from_secs(60));
        assert_eq!(call("get_playlist"), IO_TIMEOUT);
        assert_eq!(read_timeout_for(None), IO_TIMEOUT);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    fn call_of(v: &[&str]) -> Call {
        match parse_args(&s(v), None).unwrap().action {
            Action::Call(c) => c,
            Action::Query(q) => q.call,
            _ => panic!("not a call"),
        }
    }
    fn action_of(v: &[&str]) -> Action {
        parse_args(&s(v), None).unwrap().action
    }

    #[test]
    fn errors_are_json_on_stdout_only_with_format_json() {
        assert!(wants_json_errors(&s(&["status", "--format", "json"])));
        assert!(wants_json_errors(&s(&["--format=json", "status"])));
        assert!(!wants_json_errors(&s(&["status", "--format", "table"])));
        assert!(!wants_json_errors(&s(&["status"])));
        let error = error_json(&CliError::Tool("boom".into()));
        assert_eq!(error["error"]["code"], "TOOL_ERROR");
        assert_eq!(error["error"]["message"], "boom");
        assert_eq!(error["error"]["exitCode"], 4);
        // `version` and `get_version` read the same summary as `status`.
        assert_eq!(call_of(&["version"]).tool, "get_app_status");
        assert_eq!(call_of(&["get_version"]).tool, "get_app_status");
    }

    #[test]
    fn popular_in_a_period_reaches_the_shared_command() {
        let call = call_of(&[
            "popular",
            "--from",
            "1970",
            "--to",
            "1979",
            "--country",
            "DE",
            "--compilations",
        ]);
        assert_eq!(call.tool, "get_period_popularity");
        assert_eq!(
            call.args,
            json!({"limit":20,"fromYear":1970,"toYear":1979,"countryCode":"DE",
                "includeCompilations":true})
        );
        assert!(parse_args(&s(&["popular", "--from", "1970"]), None).is_err());
    }

    #[test]
    fn linked_download_cli() {
        let call = call_of(&["download", "--on-server", "t"]);
        assert_eq!(call.tool, "download_on_server");
        assert_eq!(call.args, json!({"kind":"track","trackIds":["t"]}));
        assert_eq!(
            call_of(&["download", "--on-server", "--source", "youtube", "t"]).args
                ["sourceProvider"],
            "youtube"
        );
        assert_eq!(
            call_of(&["download", "--on-server", "--playlist", "p"]).args["playlistId"],
            "p"
        );
        assert_eq!(call_of(&["downloads", "--on-server"]).args["linked"], true);
        assert_eq!(call_of(&["soulseek-share"]).tool, "get_soulseek_share");
        let share = call_of(&["soulseek-share", "chosen", "t1", "t2", "--dry-run"]);
        assert_eq!(share.tool, "set_soulseek_share");
        assert_eq!(
            share.args,
            json!({"mode":"chosen","trackIds":["t1","t2"],"dryRun":true})
        );
        let added = call_of(&["soulseek-share", "add", "t3"]);
        assert_eq!(added.args, json!({"addTrackIds":["t3"]}));
        assert_eq!(
            call_of(&["soulseek-share", "remove", "t3"]).args,
            json!({"removeTrackIds":["t3"]})
        );
        assert!(is_mutating(&action_of(&["soulseek-share", "off"])));
        assert!(!is_mutating(&action_of(&["soulseek-share"])));
        let status = call_of(&["download-server"]);
        assert_eq!(status.tool, "download_server_status");
        assert!(!is_mutating(&action_of(&["download-server"])));
        let sources = call_of(&[
            "download-sources",
            "--source",
            "slskd",
            "0f6d1a52-4b0e-4f3a-9a3e-6a1f2d0c9b11",
        ]);
        assert_eq!(sources.tool, "find_server_candidates");
        assert_eq!(sources.args["source"], "slskd");
        assert_eq!(
            sources.args["trackId"],
            "0f6d1a52-4b0e-4f3a-9a3e-6a1f2d0c9b11"
        );
    }

    #[test]
    fn bookmarks_watches_and_deps_parse() {
        let list = call_of(&["bookmarks", "list", "intro", "--track", "t1"]);
        assert_eq!(list.tool, "list_track_bookmarks");
        assert_eq!(list.args["trackId"], "t1");
        assert_eq!(list.args["query"], "intro");
        let update = call_of(&["bookmarks", "update", "b1", "--note", "", "--dry-run"]);
        assert_eq!(update.tool, "update_track_bookmark");
        assert_eq!(update.args, json!({"id":"b1","note":"","dryRun":true}));
        let delete = call_of(&["bookmark", "delete", "b1"]);
        assert_eq!(delete.tool, "delete_track_bookmark");
        assert!(is_mutating(&action_of(&["bookmarks", "delete", "b1"])));
        assert!(!is_mutating(&action_of(&["bookmarks", "list"])));
        let queue = call_of(&["watches", "queue", "t1", "--lossless"]);
        assert_eq!(queue.tool, "queue_download_watch");
        assert_eq!(
            queue.args,
            json!({"trackId":"t1","outputProfile":"source","requiresLossless":true})
        );
        let pause = call_of(&["watches", "pause", "w1", "--dry-run"]);
        assert_eq!(pause.tool, "control_download_watch");
        assert_eq!(
            pause.args,
            json!({"id":"w1","action":"pause","dryRun":true})
        );
        assert_eq!(call_of(&["watches"]).tool, "list_download_watches");
        assert!(!is_mutating(&action_of(&["watches", "list"])));
        assert_eq!(call_of(&["deps"]).tool, "check_dependencies");
        assert_eq!(call_of(&["notes", "list"]).tool, "list_notes");
        for bad in [
            &["bookmarks"][..],
            &["bookmarks", "update", "b1"],
            &["bookmarks", "delete"],
            &["watches", "queue"],
            &["watches", "frob"],
            &["watches", "list", "--dry-run"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn youtube_commands_parse() {
        assert_eq!(call_of(&["youtube"]).tool, "get_youtube_support_status");
        assert_eq!(
            call_of(&["youtube", "check", "--channel", "nightly"]).args,
            json!({"channel":"nightly"})
        );
        assert_eq!(
            call_of(&["youtube", "diagnose", "https://youtu.be/x"]).args,
            json!({"url":"https://youtu.be/x"})
        );
        let update = call_of(&["youtube", "update", "--dry-run"]);
        assert_eq!(update.tool, "update_youtube_support");
        assert_eq!(update.args, json!({"dryRun":true}));
        assert!(is_mutating(&action_of(&["youtube", "rollback"])));
        assert!(!is_mutating(&action_of(&["youtube", "status"])));
        let auto = call_of(&["youtube", "auto-update", "off", "--dry-run"]);
        assert_eq!(auto.tool, "set_youtube_support_auto_update");
        assert_eq!(auto.args, json!({"enabled":false,"dryRun":true}));
        for bad in [
            &["youtube", "frob"][..],
            &["youtube", "auto-update"],
            &["youtube", "auto-update", "maybe"],
            &["youtube", "check", "--channel", "beta"],
            &["youtube", "status", "--dry-run"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn lyrics_analysis_and_detection_commands_parse() {
        assert_eq!(call_of(&["lyrics"]).tool, "get_lyrics");
        assert_eq!(
            call_of(&["lyrics", "search"]).tool,
            "search_lyric_candidates"
        );
        let tr = call_of(&[
            "lyrics",
            "translate",
            "h1",
            "--from",
            "0",
            "--to",
            "8",
            "--fallback",
        ]);
        assert_eq!(
            tr.args,
            json!({"sourceHash":"h1","lineStart":0,"lineEnd":8,"useFallback":true})
        );
        assert!(matches!(
            action_of(&["lyrics", "export", "--mode", "lrc"]),
            Action::Query(_)
        ));
        let embed = call_of(&[
            "lyrics",
            "export",
            "--mode",
            "embed",
            "--source-hash",
            "h",
            "--dry-run",
        ]);
        assert_eq!(
            embed.args,
            json!({"mode":"embed","sourceHash":"h","dryRun":true})
        );
        assert!(is_mutating(&action_of(&[
            "lyrics", "export", "--mode", "embed"
        ])));
        assert_eq!(
            call_of(&["transcript", "abc"]).args,
            json!({"videoId":"abc"})
        );
        let loud = call_of(&["analysis", "loudness", "a1", "a2", "--album", "--dry-run"]);
        assert_eq!(loud.args["interTrackGapsSeconds"], json!([0.0]));
        assert_eq!(loud.args["dryRun"], json!(true));
        assert_eq!(
            call_of(&["analysis", "waveform", "a1", "64"]).args,
            json!({"assetId":"a1","binCount":64})
        );
        let sel = call_of(&[
            "analysis",
            "selected",
            "asset",
            "a1",
            "--metrics",
            "bpm,key",
        ]);
        assert_eq!(
            sel.args,
            json!({"kind":"asset","ids":["a1"],"fields":["bpm","key"]})
        );
        let apply = call_of(&[
            "analysis",
            "apply",
            "asset",
            "j",
            "a1",
            "--metrics",
            "bpm",
            "--replace",
            "bpm",
        ]);
        assert_eq!(apply.args["policies"], json!({"bpm":"replace"}));
        assert_eq!(call_of(&["detections"]).tool, "get_track_detections");
        let on = call_of(&["detections", "off", "t1", "--dry-run"]);
        assert_eq!(
            on.args,
            json!({"enabled":false,"trackId":"t1","dryRun":true})
        );
        for bad in [
            &["lyrics", "frob"][..],
            &["lyrics", "select", "a"],
            &["lyrics", "export", "--mode", "pdf"],
            &["analysis", "selected", "asset", "a", "--metrics", "tempo"],
            &["analysis", "selected", "disk", "a", "--metrics", "bpm"],
            &["transcript"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn portable_mirror_and_binding_commands_parse() {
        let export = call_of(&["portable", "export", "p1", "--purpose", "mirror"]);
        assert_eq!(export.tool, "render_portable_playlist_export");
        assert_eq!(
            export.args,
            json!({"collectionId":"p1","options":{"purpose":"mirror"}})
        );
        assert_eq!(
            call_of(&["portable", "export", "p1", "--preview"]).tool,
            "preview_portable_playlist_export"
        );
        let part = call_of(&[
            "portable",
            "history",
            "--file",
            "2",
            "--snapshot",
            "5940-abc",
        ]);
        assert_eq!(
            (&part.args["file"], &part.args["snapshot"]),
            (&json!(2), &json!("5940-abc"))
        );
        assert_eq!(
            call_of(&["portable", "history"]).tool,
            "render_history_playlist_export"
        );
        assert_eq!(call_of(&["portable"]).tool, "scan_local_playlists");
        let li = call_of(&["portable", "local-import", "ab12", "--refresh", "--dry-run"]);
        assert_eq!(
            li.args,
            json!({"playlistId":"ab12","refresh":true,"dryRun":true})
        );
        assert!(is_mutating(&action_of(&[
            "portable",
            "local-import",
            "ab12"
        ])));
        assert_eq!(
            call_of(&["mirror", "get", "p1"]).tool,
            "get_playlist_mirror_options"
        );
        let set = call_of(&[
            "mirror",
            "set",
            "p1",
            "--included",
            "false",
            "--dj-xml",
            "on",
            "--dry-run",
        ]);
        assert_eq!(
            set.args,
            json!({"collectionId":"p1","options":{"included":false,"includeDjXml":true},"dryRun":true})
        );
        assert_eq!(
            call_of(&["mirror", "history-set", "all"]).args,
            json!({"options":{"recentDays":null}})
        );
        assert_eq!(
            call_of(&["mirror", "sync", "--dry-run"]).args,
            json!({"dryRun":true})
        );
        assert_eq!(call_of(&["bindings"]).tool, "list_remote_playlist_bindings");
        assert_eq!(
            call_of(&["bindings", "write-sync", "spotify", "off"]).args,
            json!({"provider":"spotify","enabled":false})
        );
        for bad in [
            &["portable", "frob"][..],
            &["portable", "export"],
            &["portable", "export", "p", "--purpose", "zip"],
            &["portable", "import", "/nonexistent-fake-file"],
            &["mirror", "set"],
            &["mirror", "history-set", "0"],
            &["bindings", "write-sync", "tidal", "on"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reset_and_prefs_commands_parse() {
        let dry = call_of(&["reset", "settings", "--dry-run"]);
        assert_eq!(dry.tool, "reset_application_settings");
        assert_eq!(dry.args, json!({"dryRun":true}));
        let real = call_of(&[
            "reset",
            "factory",
            "--token",
            "fake-token",
            "--confirm",
            "RESET",
        ]);
        assert_eq!(real.tool, "factory_reset");
        assert_eq!(
            real.args,
            json!({"confirmationToken":"fake-token","confirmation":"RESET"})
        );
        assert!(is_mutating(&action_of(&["reset", "history"])));
        assert_eq!(call_of(&["prefs"]).tool, "get_playlist_preferences");
        assert_eq!(
            call_of(&["prefs", "shortcut", "2", "p1"]).args,
            json!({"slot":2,"collectionId":"p1"})
        );
        for bad in [
            &["reset"][..],
            &["reset", "everything"],
            &["reset", "history", "--confirm", "RESET"],
            &["reset", "settings", "extra"],
            &["prefs", "binding", "1"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn backup_commands_parse() {
        assert_eq!(call_of(&["backup", "status"]).tool, "get_backup_job");
        assert_eq!(
            call_of(&["backup", "status", "j1"]).args,
            json!({"jobId":"j1"})
        );
        assert_eq!(
            call_of(&["backup", "estimate", "--media"]).args,
            json!({"includeMedia":true})
        );
        assert_eq!(call_of(&["backup", "list"]).tool, "list_backups");
        assert_eq!(call_of(&["backup", "schedule"]).tool, "get_backup_schedule");
        assert_eq!(
            call_of(&["backup", "inspect", "/a.burrata-backup"]).tool,
            "inspect_backup"
        );
        let create = call_of(&["backup", "create", "/x", "--media", "--dry-run"]);
        assert_eq!(create.tool, "create_backup");
        assert_eq!(
            create.args,
            json!({"path":"/x","includeMedia":true,"dryRun":true})
        );
        assert!(is_mutating(&action_of(&["backup", "create"])));
        assert!(!is_mutating(&action_of(&["backup", "status"])));
        let set = call_of(&[
            "backup",
            "schedule-set",
            "--enable",
            "--dest",
            "/d",
            "--days",
            "3",
            "--no-media",
        ]);
        assert_eq!(
            set.args,
            json!({"enabled":true,"includeMedia":false,"destination":"/d","intervalDays":3})
        );
        let restore = call_of(&[
            "backup",
            "restore",
            "p1",
            "--mode",
            "replace",
            "--components",
            "library,history",
            "--token",
            "tk",
        ]);
        assert_eq!(restore.tool, "restore_backup");
        assert_eq!(
            restore.args,
            json!({"previewId":"p1","mode":"replace","componentIds":["library","history"],"confirmationToken":"tk"})
        );
        assert!(is_mutating(&action_of(&[
            "backup",
            "restore",
            "p1",
            "--mode",
            "merge",
            "--components",
            "library",
            "--dry-run"
        ])));
        assert_eq!(
            call_of(&[
                "backup",
                "restore-preview",
                "p1",
                "--mode",
                "merge",
                "--components",
                "library"
            ])
            .tool,
            "preview_backup_restore"
        );
        for bad in [
            &["backup"][..],
            &["backup", "frob"],
            &["backup", "inspect"],
            &["backup", "restore", "p1"],
            &["backup", "schedule-set"],
            &["backup", "schedule-set", "--enable", "--disable"],
            &["backup", "status", "--dry-run"],
            &["backup", "cancel"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn roots_and_files_parse() {
        assert_eq!(call_of(&["roots"]).tool, "list_directory_roots");
        let add = call_of(&["roots", "add", "/music", "--dry-run"]);
        assert_eq!(add.tool, "add_directory_root");
        assert_eq!(add.args, json!({"path":"/music","dryRun":true}));
        assert_eq!(
            call_of(&["roots", "ls", "r1", "Album"]).args,
            json!({"rootId":"r1","relativePath":"Album"})
        );
        assert_eq!(
            call_of(&["roots", "scan", "r1"]).tool,
            "start_directory_scan"
        );
        assert_eq!(
            call_of(&["roots", "scan-status", "j"]).tool,
            "get_directory_scan"
        );
        assert!(!is_mutating(&action_of(&["roots", "scan-status", "j"])));
        assert!(is_mutating(&action_of(&["roots", "remove", "r1"])));
        assert_eq!(call_of(&["files", "check"]).tool, "check_library_files");
        let locate = call_of(&["files", "locate", "t", "a", "/x.flac"]);
        assert_eq!(locate.tool, "locate_missing_track_file");
        assert_eq!(
            locate.args,
            json!({"trackId":"t","assetId":"a","path":"/x.flac"})
        );
        let rel = call_of(&["files", "relocate", "/o", "/n", "--dry-run"]);
        assert_eq!(
            rel.args,
            json!({"oldRoot":"/o","newRoot":"/n","dryRun":true})
        );
        assert!(!is_mutating(&action_of(&[
            "files",
            "relocate-preview",
            "/o",
            "/n"
        ])));
        assert_eq!(
            call_of(&["files", "forget", "t", "a"]).tool,
            "remove_missing_track_file_record"
        );
        assert_eq!(
            call_of(&["files", "remove-missing-downloads"]).args,
            json!({})
        );
        for bad in [
            &["roots", "add"][..],
            &["roots", "frob"],
            &["roots", "list", "--dry-run"],
            &["files"],
            &["files", "locate", "t"],
            &["files", "check", "--dry-run"],
            &["files", "frob"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn settings_get_and_set_parse() {
        let get = call_of(&["settings", "get"]);
        assert_eq!((get.tool.as_str(), get.args), ("get_settings", json!({})));
        let one = parse_args(&s(&["settings", "get", "theme"]), None).unwrap();
        assert_eq!(one.g.fields, Some(vec!["theme".to_string()]));
        let set = call_of(&[
            "settings",
            "set",
            "theme=light",
            "crossfadeSeconds=8",
            "autoPreview=false",
            "downloadFallbackSources=[\"youtube\"]",
            "--dry-run",
        ]);
        assert_eq!(set.tool, "update_settings");
        assert_eq!(
            set.args,
            json!({"settings":{"theme":"light","crossfadeSeconds":8,"autoPreview":false,
                "downloadFallbackSources":["youtube"]},"dryRun":true})
        );
        for bad in [
            &["settings"][..],
            &["settings", "frob"],
            &["settings", "set"],
            &["settings", "set", "theme"],
            &["settings", "get", "a", "b"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
        assert!(is_mutating(&action_of(&["settings", "set", "theme=dark"])));
        assert!(!is_mutating(&action_of(&["settings", "get"])));
    }

    #[test]
    fn generic_call_merges_json_and_args() {
        let c = call_of(&[
            "call",
            "search_library",
            "--json",
            r#"{"query":"a","limit":5}"#,
            "--arg",
            "limit=7",
            "--arg",
            "name=x y",
            "--arg",
            "ok=true",
        ]);
        assert_eq!(c.tool, "search_library");
        assert_eq!(
            c.args,
            json!({"query":"a","limit":7,"name":"x y","ok":true})
        );
    }

    #[test]
    fn generic_call_carries_envelope_dry_run_and_confirmation_token() {
        let dry = call_of(&["call", "cancel_download", "--arg", "jobId=j1", "--dry-run"]);
        assert_eq!(dry.args, json!({"jobId":"j1"}));
        assert_eq!(dry.envelope.get("dryRun"), Some(&json!(true)));
        let confirm = call_of(&[
            "call",
            "cancel_download",
            "--arg",
            "jobId=j1",
            "--confirmation-token",
            "tok",
        ]);
        assert_eq!(
            confirm.envelope.get("confirmationToken"),
            Some(&json!("tok"))
        );
        assert!(!confirm.envelope.contains_key("dryRun"));
        let plain = call_of(&["call", "get_track"]);
        assert!(plain.envelope.is_empty());
        assert!(parse_args(
            &s(&["call", "t", "--dry-run", "--confirmation-token", "x"]),
            None
        )
        .is_err());
        assert!(parse_args(&s(&["call", "t", "--confirmation-token"]), None).is_err());
    }

    #[test]
    fn rejects_bad_json_and_args() {
        assert!(parse_args(&s(&["call", "t", "--json", "[1]"]), None).is_err());
        assert!(parse_args(&s(&["call", "t", "--arg", "novalue"]), None).is_err());
        assert!(parse_args(&s(&["call"]), None).is_err());
    }

    #[test]
    fn queue_projects_the_marker_onto_only_one_occurrence_in_this_page() {
        let mut page = json!({"queueOffset":50,"queue":[{"id":"same"},{"id":"same"}],
            "queueEntryIds":["a","b"],"pauseAfterEntryId":"b"});
        let rows = extract_items(Shape::Queue, &page);
        assert_eq!(rows[0]["entryId"], "a");
        assert_eq!(rows[0]["pauseAfter"], false);
        assert_eq!(rows[1]["entryId"], "b");
        assert_eq!(rows[1]["pauseAfter"], true);
        let long_id = "a".repeat(120);
        assert_eq!(
            field_text(&json!({"entryId":long_id}), "entryId", 40),
            long_id
        );
        page["queueEntryIds"] = json!(["b"]);
        for row in extract_items(Shape::Queue, &page) {
            assert!(row["entryId"].is_null());
            assert_eq!(row["pauseAfter"], false);
        }
    }

    #[test]
    fn pause_after_targets_queue_occurrences_and_requires_control() {
        for (args, expected) in [
            (vec!["pause-after"], json!({"target":"current"})),
            (
                vec!["pause-after", "entry-2"],
                json!({"target":"entry","entryId":"entry-2"}),
            ),
            (vec!["pause-after", "--clear"], json!({"target":"clear"})),
        ] {
            let call = call_of(&args);
            assert!(is_mutating(&action_of(&args)));
            assert_eq!(call.tool, "set_pause_after");
            assert_eq!(call.args, expected);
        }
        for args in [
            &["pause-after", "--clear", "entry"][..],
            &["pause-after", "--unknown"],
            &["pause-after", ""],
            &["pause-after", "a\nb"],
        ] {
            assert!(parse_args(&s(args), None).is_err());
        }
    }

    #[test]
    fn aliases_map_to_tools() {
        assert_eq!(call_of(&["status"]).args, json!({"detail":"summary"}));
        assert_eq!(call_of(&["pause"]).tool, "pause_playback");
        assert_eq!(call_of(&["pause", "--fade"]).args, json!({"fade": true}));
        assert_eq!(call_of(&["play"]).tool, "resume_playback");
        let q = call_of(&["queue", "--limit", "10"]);
        assert_eq!(
            (q.tool.as_str(), q.args),
            ("playback_state", json!({"limit":10}))
        );
        assert_eq!(
            call_of(&["search", "pink", "floyd"]).args,
            json!({"query":"pink floyd","limit":25})
        );
        let h = call_of(&["history", "--artist", "Can", "--limit", "3"]);
        assert_eq!(h.tool, "list_playback_history");
        assert_eq!(h.args, json!({"limit":3,"query":"Can"}));
        assert_eq!(call_of(&["volume", "50"]).args, json!({"volume":0.5}));
        assert!(parse_args(&s(&["volume", "101"]), None).is_err());
        assert!(parse_args(&s(&["queue", "--limit", "0"]), None).is_err());
    }

    #[test]
    fn explicit_play_and_queue_preserve_exact_ids() {
        assert_eq!(call_of(&["resume"]).tool, "resume_playback");
        let play = call_of(&["play", "local:first", "local:first", "spotify:second"]);
        assert_eq!(play.tool, "play_tracks");
        assert_eq!(
            play.args,
            json!({"trackIds": ["local:first", "local:first", "spotify:second"]})
        );
        for (action, mode) in [("add", "append"), ("next", "next")] {
            let queue = call_of(&["queue", action, "local:x", "local:x"]);
            assert_eq!(queue.tool, "queue_tracks");
            assert_eq!(
                queue.args,
                json!({"trackIds": ["local:x", "local:x"], "mode": mode})
            );
        }
        assert_eq!(
            action_of(&["play", "--query", "Song", "--artist", "Artist"]),
            Action::ResolvePlayback(playback::Selection::Library {
                title: "Song".into(),
                artist: Some("Artist".into()),
            }),
        );
        assert_eq!(
            action_of(&["play", "--playlist", "p1"]),
            Action::ResolvePlayback(playback::Selection::Playlist("p1".into())),
        );
    }

    #[test]
    fn skip_shortcuts_use_the_registered_playback_command() {
        for (shortcut, action) in [("next", "next"), ("prev", "previous")] {
            let call = call_of(&[shortcut]);
            assert_eq!(call.tool, "playback_command");
            assert_eq!(call.args, json!({"command": {"action": action}}));
            assert!(is_mutating(&action_of(&[shortcut])));
        }
        for tool in ["next_track", "previous_track", "playback_command"] {
            let Action::Call(call) = action_of(&["call", tool]) else {
                panic!("explicit calls must stay generic");
            };
            assert_eq!(call.tool, tool);
        }
    }

    #[test]
    fn skip_requires_current_connection_to_list_the_transport_tool() {
        let listed = json!({"tools": [{"name": "playback_command"}]});
        let legacy = json!({"tools": [{"name": "next_track"}, {"name": "previous_track"}]});
        assert!(require_listed_tool(200, &listed, "playback_command").is_ok());
        assert!(require_listed_tool(200, &legacy, "playback_command").is_err());
        assert!(require_listed_tool(404, &listed, "playback_command").is_err());
        assert!(matches!(
            require_listed_tool(401, &listed, "playback_command"),
            Err(CliError::Tool(message)) if message.contains("unauthorized")
        ));
    }

    #[test]
    fn playback_mutations_reject_incomplete_or_unknown_arguments() {
        for args in [
            &["play", "--query"][..],
            &["play", "--query", "--typo"],
            &["play", "--query", "Song", "--typo"],
            &["play", "--query", "Song", "--query", "Other"],
            &["play", "--query", "Song", "local:x"],
            &["play", "--playlist", "p1", "--query", "Song"],
            &["play", "local:x", "-q"],
            &["play", ""],
            &["resume", "--typo"],
            &["pause", "unexpected"],
            &["next", "unexpected"],
            &["prev", "--typo"],
            &["volume", "50", "unexpected"],
            &["radio", "play", "station", "unexpected"],
            &["queue", "add"],
            &["queue", "next"],
            &["queue", "add", "local:x", "--typo"],
            &["queue", "clear"],
        ] {
            assert!(parse_args(&s(args), None).is_err(), "{args:?}");
        }
        let mut args = vec!["local:x".to_string(); 502];
        args[0] = "play".to_string();
        assert!(parse_args(&args, None).is_err());
    }

    #[test]
    fn global_flags_and_env() {
        let p = parse_args(
            &s(&["--read-only", "--raw", "--data-dir", "/x", "tools"]),
            Some("/env".into()),
        )
        .unwrap();
        assert!(p.g.read_only && p.g.raw);
        assert_eq!(p.g.data_dir, Some(PathBuf::from("/x")));
        let p = parse_args(&s(&["tools"]), Some("/env".into())).unwrap();
        assert_eq!(p.g.data_dir, Some(PathBuf::from("/env")));
    }

    #[test]
    fn discovery_fixture_parses() {
        let fixture = br#"{"url":"http://127.0.0.1:43123/automation","token":"fixture-token"}"#;
        let (ep, tok) = parse_discovery(fixture).unwrap();
        assert_eq!(
            ep,
            Endpoint {
                host: "127.0.0.1".into(),
                port: 43123,
                base_path: "/automation".into(),
                pin: None,
                read_only: false,
            }
        );
        assert_eq!(tok, "fixture-token");
        assert!(parse_discovery(br#"{"url":"http://127.0.0.1:1/a","token":""}"#).is_err());
        assert!(parse_discovery(b"nope").is_err());
    }

    #[test]
    fn malformed_discovery_and_credential_files_are_refused_before_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("automation-read.json");
        for token in [
            "bad token",
            "line\nbreak",
            "token\u{1b}",
            "\r",
            &"t".repeat(5000),
        ] {
            let record = json!({"token":token,"url":"http://127.0.0.1:1234/automation"});
            assert!(parse_discovery(record.to_string().as_bytes()).is_err());
        }
        std::fs::write(&file, vec![b' '; 17 * 1024]).unwrap();
        assert!(credential_bytes(&file).is_err());
        for url in [
            "http://[::1]wrong:42/automation",
            "http://127.0.0.1:0/automation",
            "http://127.0.0.1:1234/one\ntwo",
            "https://example.test/one two",
        ] {
            assert!(parse_remote_endpoint(url, Some([1; 32])).is_err());
        }
    }

    #[test]
    fn invalid_chunk_framing_never_reaches_the_tool_reader() {
        for data in [
            b"ffffffffffffffff\r\n".as_slice(),
            b"1\r\nx??0\r\n\r\n",
            b"0\r\nXX",
        ] {
            assert!(dechunk(data).is_err());
            assert!(ChunkDecoder::default().feed(data).is_err());
        }
        assert!(dechunk(b"0\r\n").is_err());
        assert!(parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n{}").is_err());
        assert!(parse_http_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n{}"
        )
        .is_err());
        assert!(interpret_call(302, &json!({"structuredContent":{"result":true}})).is_err());
    }

    #[test]
    fn non_json_fields_render_without_terminal_controls() {
        let dirty = "strange\u{1b}[2J\n\u{202e}";
        let row = json!({"names":[{"name":dirty}],"title":dirty});
        for field in ["names", "title"] {
            let printed = field_text(&row, field, 120);
            assert!(!printed.contains(char::is_control));
            assert!(!printed.contains('\u{202e}'));
        }
        assert_eq!(row["title"], dirty);
    }

    #[test]
    fn loopback_validation() {
        assert!(parse_endpoint("http://localhost:1/automation").is_ok());
        assert!(parse_endpoint("http://[::1]:9/automation").is_ok());
        assert!(parse_endpoint("http://127.0.0.1:9").is_ok());
        assert!(parse_endpoint("http://10.0.0.5:9/automation").is_err());
        assert!(parse_endpoint("http://example.com:9/automation").is_err());
        assert!(parse_endpoint("http://127.0.0.1@evil.com:9/a").is_err());
        assert!(parse_endpoint("https://127.0.0.1:9/a").is_err());
        assert!(parse_endpoint("http://127.0.0.1:9/a?x=1").is_err());
    }

    #[test]
    fn response_envelopes() {
        let ok = json!({"content":[],"structuredContent":{"result":{"a":1}},"isError":false});
        assert_eq!(interpret_call(200, &ok).unwrap(), json!({"a":1}));
        let err =
            json!({"isError":true,"structuredContent":{"error":{"code":"BUSY","message":"later"}}});
        assert_eq!(interpret_call(200, &err).unwrap_err(), "BUSY: later");
        assert!(interpret_call(401, &json!({}))
            .unwrap_err()
            .contains("unauthorized"));
    }

    #[test]
    fn sse_parser_frames_events_across_arbitrary_splits() {
        let wire = b":heartbeat\n\nid: 1\ndata: {\"seq\":1,\"name\":\"a\"}\n\nid: 2\r\ndata: line1\r\ndata:line2\r\n\r\n:hb\n\n";
        let mut whole = SseParser::default();
        let all = whole.feed(wire);
        assert_eq!(all, vec!["{\"seq\":1,\"name\":\"a\"}", "line1\nline2"]);
        // Same result with one byte at a time.
        let mut split = SseParser::default();
        let mut got = Vec::new();
        for b in wire {
            got.extend(split.feed(&[*b]));
        }
        assert_eq!(got, all);
        // An unterminated event is not emitted.
        assert!(SseParser::default().feed(b"data: partial\n").is_empty());
    }

    #[test]
    fn chunk_decoder_handles_split_chunks_and_terminator() {
        let mut d = ChunkDecoder::default();
        let mut out = d.feed(b"5\r\nhel").unwrap();
        out.extend(d.feed(b"lo\r\n3;ext\r\n wo\r\n").unwrap());
        assert_eq!(out, b"hello wo");
        assert!(!d.done);
        assert!(d.feed(b"0\r\n\r\n").unwrap().is_empty());
        assert!(d.done);
    }

    #[test]
    fn events_command_parsing_and_formatting() {
        assert_eq!(action_of(&["events"]), Action::Events(None));
        assert_eq!(
            action_of(&["events", "--names", "a,b"]),
            Action::Events(Some("a,b".into()))
        );
        assert!(parse_args(&s(&["events", "extra"]), None).is_err());
        assert!(!is_mutating(&Action::Events(None)));
        assert_eq!(events_path(None).unwrap(), "/events");
        assert_eq!(events_path(Some("a,dl-*")).unwrap(), "/events?names=a,dl-*");
        assert!(events_path(Some("a&b=1")).is_err());
        let data = r#"{"seq":3,"name":"x","payload":{"k":1},"atUnixMs":9}"#;
        assert_eq!(format_event_line(data, Format::Compact), r#"3 x {"k":1}"#);
        assert_eq!(format_event_line(data, Format::Json), data);
        assert_eq!(format_event_line("not json", Format::Compact), "not json");
    }

    #[test]
    fn http_parsing_and_chunks() {
        let r = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        assert_eq!(parse_http_response(r).unwrap(), (200, json!({"a":1})));
        let c = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(c).unwrap(), (200, json!({"a":1})));
    }

    #[test]
    fn global_format_fields_paging_anywhere() {
        let p = parse_args(
            &s(&[
                "library",
                "--format",
                "table",
                "--fields",
                "id, title",
                "--limit",
                "5",
                "--offset",
                "10",
                "jazz",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(p.g.format, Format::Table);
        assert_eq!(
            p.g.fields,
            Some(vec!["id".to_string(), "title".to_string()])
        );
        let c = call_of(&["library", "jazz", "--limit", "5", "--offset", "10"]);
        assert_eq!(c.tool, "query_tracks");
        assert_eq!(
            c.args,
            json!({"view":"library","query":"jazz","limit":5,"offset":10})
        );
        assert!(parse_args(&s(&["library", "--format", "xml"]), None).is_err());
        assert!(parse_args(&s(&["library", "--offset", "x"]), None).is_err());
        assert!(parse_args(&s(&["library", "--fields", ","]), None).is_err());
        // limits are clamped to the tool maximum
        assert_eq!(call_of(&["history", "--limit", "999"]).args["limit"], 100);
    }

    #[test]
    fn library_release_bounds_are_song_only_and_optional() {
        let c = call_of(&[
            "library",
            "--release-from",
            "1985",
            "--release-to",
            "1996-11",
        ]);
        assert_eq!(c.tool, "query_tracks");
        assert_eq!(c.args["releaseFrom"], "1985");
        assert_eq!(c.args["releaseTo"], "1996-11");
        let single = call_of(&["library", "--release-to", "2014-01-20"]);
        assert!(single.args.get("releaseFrom").is_none());
        assert_eq!(single.args["releaseTo"], "2014-01-20");
        assert!(parse_args(
            &s(&["library", "--kind", "album", "--release-to", "1985"]),
            None
        )
        .is_err());
    }

    #[test]
    fn library_filters_and_sort() {
        let c = call_of(&[
            "library",
            "--view",
            "favorites",
            "--sort",
            "title:desc",
            "--availability",
            "local",
            "--provider",
            "youtube",
            "--min-duration",
            "60",
            "--max-duration",
            "300",
        ]);
        assert_eq!(c.tool, "query_tracks");
        assert_eq!(c.args["view"], "favorites");
        assert_eq!(c.args["sortField"], "title");
        assert_eq!(c.args["direction"], "desc");
        assert_eq!(c.args["availability"], "local");
        assert_eq!(c.args["minDurationSeconds"], 60);
        assert_eq!(c.args["maxDurationSeconds"], 300);
        assert!(parse_args(&s(&["library", "--sort", "title:up"]), None).is_err());
        assert!(parse_args(&s(&["library", "--bogus", "1"]), None).is_err());
        let e = call_of(&["library", "--kind", "album", "gold"]);
        assert_eq!(e.tool, "list_library_entities");
        assert_eq!(e.args["kind"], "album");
        assert_eq!(e.args["query"], "gold");
        assert!(parse_args(&s(&["library", "--kind", "song"]), None).is_err());
    }

    #[test]
    fn history_filters() {
        let c = call_of(&[
            "history",
            "--provider",
            "radio",
            "--station",
            "main",
            "--from",
            "2026-01-01",
            "--to",
            "2026-02-01",
            "--sort",
            "oldest",
        ]);
        assert_eq!(c.args["provider"], "radio");
        assert_eq!(c.args["stationId"], "main");
        assert_eq!(c.args["from"], "2026-01-01");
        assert_eq!(c.args["sort"], "oldest");
        let c = call_of(&["history", "--sort", "plays:desc"]);
        assert_eq!(c.args["sortField"], "plays");
        assert!(parse_args(&s(&["history", "--artist", "A", "B"]), None).is_err());
    }

    #[test]
    fn other_data_commands_map_to_tools() {
        assert_eq!(call_of(&["playlists"]).tool, "list_playlists");
        let p = call_of(&["playlist", "abc", "--snapshot", "s1"]);
        assert_eq!(p.tool, "get_playlist");
        assert_eq!(p.args["playlistId"], "abc");
        assert_eq!(p.args["snapshotId"], "s1");
        assert_eq!(call_of(&["downloads"]).tool, "download_jobs");
        assert_eq!(
            call_of(&["downloads", "--status", "failed"]).args["status"],
            "failed"
        );
        let clean = call_of(&["downloads", "clean", "--dry-run"]);
        assert_eq!(
            (clean.tool.as_str(), clean.args["dryRun"].clone()),
            ("remove_unavailable_downloads", json!(true))
        );
        let retry = call_of(&["downloads", "retry-import", "job-9", "--dry-run"]);
        assert_eq!(
            (retry.tool.as_str(), retry.args),
            (
                "retry_download_import",
                json!({"jobId":"job-9","dryRun":true})
            )
        );
        assert_eq!(call_of(&["track", "t1"]).args, json!({"trackId":"t1"}));
        assert_eq!(call_of(&["server", "guests"]).tool, "get_guest_access");
        assert_eq!(
            call_of(&[
                "server",
                "guests",
                r#"{"permissions":{"guestConversions":1}}"#
            ])
            .args["permissions"]["guestConversions"],
            1
        );
        assert_eq!(
            call_of(&["server", "party", r#"{"beats":true}"#]).tool,
            "set_party_settings"
        );
        assert_eq!(call_of(&["radio"]).tool, "list_radio_stations");
        let r = call_of(&["radio", "search", "jazz", "--country", "France"]);
        assert_eq!(r.tool, "search_radio_stations");
        assert_eq!(r.args["country"], "France");
        assert_eq!(
            call_of(&["radio", "info", "main"]).tool,
            "get_station_details"
        );
        assert_eq!(
            call_of(&["radio", "play", "main"]).tool,
            "play_radio_station"
        );
        assert!(parse_args(&s(&["radio", "search"]), None).is_err());
        assert!(parse_args(&s(&["track"]), None).is_err());
    }

    #[test]
    fn search_routes_by_source_and_kind() {
        assert_eq!(call_of(&["search", "x"]).tool, "search_library");
        assert_eq!(
            call_of(&["search", "x", "--kind", "artist"]).tool,
            "search_artists"
        );
        let d = call_of(&[
            "search",
            "x",
            "--source",
            "musicbrainz,youtube",
            "--limit",
            "7",
        ]);
        assert_eq!(d.tool, "discover_music");
        assert_eq!(d.args["sourceIds"], json!(["musicbrainz", "youtube"]));
        assert_eq!(d.args["limit"], 7);
        assert!(parse_args(
            &s(&["search", "x", "--source", "youtube", "--offset", "3"]),
            None
        )
        .is_err());
        assert!(parse_args(&s(&["search"]), None).is_err());
    }

    #[test]
    fn artist_and_release_requests() {
        match action_of(&[
            "artist",
            "Ry",
            "Cooder",
            "--section",
            "discography",
            "--type",
            "Album",
        ]) {
            Action::Artist(a) => {
                assert_eq!(a.target, ArtistTarget::Name("Ry Cooder".into()));
                assert_eq!(a.section, Section::Discography);
                assert_eq!(a.release_type.as_deref(), Some("album"));
            }
            _ => panic!(),
        }
        match action_of(&["artist", "musicbrainz:abc-1"]) {
            Action::Artist(a) => {
                assert_eq!(
                    a.target,
                    ArtistTarget::Ref {
                        provider: "musicbrainz".into(),
                        id: "abc-1".into()
                    }
                );
                assert_eq!(a.section, Section::Overview);
            }
            _ => panic!(),
        }
        // not a known provider prefix: treated as a name
        assert_eq!(
            parse_artist_target("AC:DC"),
            ArtistTarget::Name("AC:DC".into())
        );
        assert!(parse_args(&s(&["artist", "x", "--section", "nope"]), None).is_err());
        match action_of(&["release", "musicbrainz:r1", "--artist", "Can", "--editions"]) {
            Action::Release(r) => {
                assert!(r.editions);
                assert_eq!((r.provider.as_str(), r.id.as_str()), ("musicbrainz", "r1"));
            }
            _ => panic!(),
        }
        assert!(parse_args(&s(&["release", "musicbrainz:r1"]), None).is_err());
        assert_eq!(
            call_of(&["album", "Tago", "Mago"]).tool,
            "list_library_entities"
        );
    }

    #[test]
    fn playlist_move_and_remove_build_registry_calls() {
        let mv = call_of(&["playlist", "p1", "move", "5", "2", "--dry-run"]);
        assert_eq!(mv.tool, "move_playlist_entry");
        assert_eq!(
            mv.args,
            json!({"playlistId":"p1","from":5,"to":2,"dryRun":true})
        );
        let rm = call_of(&["playlist", "p1", "remove", "t1", "t2"]);
        assert_eq!(rm.tool, "remove_playlist_entries");
        assert_eq!(rm.args, json!({"playlistId":"p1","trackIds":["t1","t2"]}));
        for bad in [
            &["playlist", "p1", "move", "1"][..],
            &["playlist", "p1", "move", "a", "2"],
            &["playlist", "p1", "remove"],
            &["playlist", "p1", "shuffle"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
        assert_eq!(call_of(&["playlist", "p1"]).tool, "get_playlist");
    }

    #[test]
    fn note_commands_build_registry_calls() {
        let get = call_of(&["note", "get", "track", "t1"]);
        assert_eq!(get.tool, "get_notes");
        assert_eq!(get.args, json!({"kind":"track","trackId":"t1"}));
        let stack = call_of(&[
            "note",
            "get",
            "--track",
            "t1",
            "--playlist",
            "p",
            "--position",
            "3",
        ]);
        assert_eq!(
            stack.args,
            json!({"trackId":"t1","playlistId":"p","position":3})
        );
        let set = call_of(&["note", "set", "entry", "p1", "4", "--body", "why"]);
        assert_eq!(set.tool, "set_note");
        assert_eq!(
            set.args,
            json!({"kind":"playlist_entry","playlistId":"p1","position":4,"body":"why"})
        );
        let at = call_of(&["note", "set", "track", "t1", "--body", "x", "--at", "12.5"]);
        assert_eq!(at.args["positionSeconds"], json!(12.5));
        let del = call_of(&["note", "delete", "artist", "Can", "--dry-run"]);
        assert_eq!(del.tool, "delete_note");
        assert_eq!(
            del.args,
            json!({"kind":"artist","artist":"Can","dryRun":true})
        );
        let version = call_of(&[
            "note",
            "set",
            "track",
            "t1",
            "--body",
            "x",
            "--version-only",
        ]);
        assert_eq!(version.args["versionOnly"], json!(true));
        let mb = call_of(&[
            "note",
            "get",
            "artist",
            "Can",
            "--musicbrainz-id",
            "11111111-2222-4333-8444-555555555555",
        ]);
        assert_eq!(
            mb.args["musicbrainzId"],
            json!("11111111-2222-4333-8444-555555555555")
        );
        assert!(parse_args(
            &s(&[
                "note",
                "set",
                "album",
                "t1",
                "--body",
                "x",
                "--version-only"
            ]),
            None
        )
        .is_err());
        let list = call_of(&["note", "list", "live", "--kind", "album"]);
        assert_eq!(list.tool, "list_notes");
        assert_eq!(list.args["query"], json!("live"));
        for bad in [
            &["note"][..],
            &["note", "frob"],
            &["note", "set", "track", "t1"],
            &["note", "set", "--body", "x"],
            &["note", "get"],
            &["note", "get", "genre", "x"],
            &["note", "set", "entry", "p", "x", "--body", "y"],
            &["note", "set", "track", "t", "--body", "y", "--at", "-1"],
        ] {
            assert!(parse_args(&s(bad), None).is_err(), "{bad:?}");
        }
        assert!(is_mutating(&action_of(&[
            "note", "set", "track", "t", "--body", "x"
        ])));
        assert!(is_mutating(&action_of(&["note", "delete", "track", "t"])));
        assert!(!is_mutating(&action_of(&["note", "list"])));
    }

    #[test]
    fn generic_read_only_dispatch_matches_registered_scopes() {
        // Use the same catalog as burrata_service::catalog::registry().
        let tools: Vec<Value> =
            serde_json::from_str(include_str!("../../burrata-service/data/commands.json")).unwrap();
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            let caches = tool["effects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|effect| effect == "CacheWrite");
            let read = tool["scope"] == "read";
            let allowed = read
                && (!caches || READ_ONLY_CACHE_OK.contains(&name))
                && name != "library_artists_by_area";
            assert_eq!(PURE_READ_TOOLS.contains(&name), read && !caches, "{name}");
            assert_eq!(CACHING_TOOLS.contains(&name), read && caches, "{name}");
            assert_eq!(
                !is_mutating(&action_of(&["--read-only", "call", name])),
                allowed,
                "{name}"
            );
        }
        for name in PURE_READ_TOOLS.iter().chain(CACHING_TOOLS) {
            assert!(tools.iter().any(|tool| tool["name"] == *name));
        }
        for name in READ_ONLY_CACHE_OK {
            assert!(CACHING_TOOLS.contains(name));
        }
        assert!(is_mutating(&action_of(&["call", "unknown_tool"])));
        for name in [
            "get_artist_profile",
            "preview_artist_links",
            "catalog_artist_crosswalk",
        ] {
            assert!(
                !is_mutating(&action_of(&["--read-only", "call", name])),
                "{name}"
            );
        }
    }

    #[test]
    fn read_only_terminal_attachments_guard_late_tool_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("automation-read.json");
        std::fs::write(
            &record,
            json!({"url":"http://127.0.0.1:43123/automation","token":"a".repeat(64),"pid":1,"identity":"app"})
                .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&record, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let token_file = dir.path().join("device.token");
        std::fs::write(&token_file, "fixture-token").unwrap();
        let dir_text = dir.path().to_str().unwrap();
        // Windows takes a record only with its private access list, which the player writes.
        let local = cfg!(unix).then(|| vec!["--data-dir", dir_text]);
        for options in local.into_iter().chain([vec![
            "--url",
            "http://127.0.0.1:43123/automation",
            "--token-file",
            token_file.to_str().unwrap(),
        ]]) {
            let args = [options, vec!["tui", "--line"]].concat();
            let parsed = parse_args(&s(&args), None).unwrap();
            let (ep, token) = automation_endpoint(&parsed.g).unwrap();
            assert!(ep.read_only);
            for tool in [
                "queue_tracks",
                "get_catalog_work",
                "get_device_sync_status",
                "library_artists_by_area",
                "future_tool",
            ] {
                assert!(matches!(
                    call_tool(&ep, &token, &tool_call(tool, json!({}))),
                    Err(CliError::Usage(message)) if message == READ_ONLY_REFUSAL
                ));
            }
        }
        for tool in [
            "playback_state",
            "query_tracks",
            "search_library",
            "list_playlists",
            "get_playlist",
            "get_artist_profile",
            "get_regional_song_chart",
        ] {
            assert!(read_only_tool_allowed(tool), "{tool}");
        }
    }

    #[test]
    fn playback_diagnostics_reads_are_allowed_under_read_only() {
        for name in [
            "get_playback_diagnostics_status",
            "get_playback_diagnostics_report",
            "inspect_native_output",
        ] {
            assert!(
                !is_mutating(&action_of(&["--read-only", "call", name])),
                "{name}"
            );
        }
        for name in [
            "clear_playback_diagnostics",
            "set_playback_diagnostics_enabled",
        ] {
            assert!(
                is_mutating(&action_of(&["--read-only", "call", name])),
                "{name}"
            );
        }
    }

    #[test]
    fn read_only_refuses_mutations() {
        for a in [
            action_of(&["play"]),
            action_of(&["play", "local:x"]),
            action_of(&["play", "--query", "Song"]),
            action_of(&["play", "--playlist", "p1"]),
            action_of(&["queue", "add", "local:x"]),
            action_of(&["queue", "next", "local:x"]),
            action_of(&["resume"]),
            action_of(&["pause"]),
            action_of(&["next"]),
            action_of(&["volume", "10"]),
            action_of(&["radio", "play", "main"]),
            action_of(&["call", "queue_tracks"]),
            action_of(&["playlist", "p1", "move", "0", "3"]),
            action_of(&["playlist", "p1", "remove", "t1", "t2"]),
            action_of(&["call", "get_release_tracks"]),
            action_of(&["release", "musicbrainz:r1", "--artist", "Can"]),
            action_of(&["artist", "x"]),
            action_of(&["artist", "x", "--section", "tracks"]),
            action_of(&["search", "x", "--source", "youtube"]),
        ] {
            assert!(is_mutating(&a), "{a:?}");
        }
        for a in [
            action_of(&["library"]),
            action_of(&["artist", "x", "--section", "discography"]),
            action_of(&["queue"]),
            action_of(&["call", "get_track"]),
            action_of(&["radio", "info", "x"]),
        ] {
            assert!(!is_mutating(&a), "{a:?}");
        }
    }

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(CliError::Usage("x".into()).code(), 2);
        assert_eq!(CliError::Unreachable("x".into()).code(), 3);
        assert_eq!(CliError::Tool("x".into()).code(), 4);
        assert!(matches!(CliError::from("bad"), CliError::Usage(_)));
    }

    fn sample_tracks() -> Value {
        json!({"items":[
            {"id":"a","artist":"Can","title":"Halleluhwah","album":null,"durationSeconds":1090.0},
            {"id":"b","artist":"Neu!","title":"Hallogallo","album":"Neu!","durationSeconds":611.5}
        ],"total":10,"hasMore":true,"offset":0})
    }

    fn tracks_block() -> Block {
        let v = sample_tracks();
        Block {
            shape: Shape::Tracks,
            items: extract_items(Shape::Tracks, &v),
            meta: extract_meta(&v),
            header: None,
        }
    }

    #[test]
    fn compact_one_line_per_item_with_footer() {
        let (out, notes) = render_parts(&tracks_block(), Format::Compact, None);
        assert_eq!(
            notes,
            vec!["# showing 2 of 10; more: --offset 2".to_string()]
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "a\tCan\tHalleluhwah\t-\t18:10");
        assert_eq!(lines[1], "b\tNeu!\tHallogallo\tNeu!\t10:12");
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn fields_select_and_dotted_paths() {
        let b = Block {
            shape: Shape::History,
            items: vec![json!({"playedAt":"t","track":{"title":"T","artist":"A"},"provider":"p"})],
            meta: Meta::default(),
            header: None,
        };
        let f = vec!["track.title".to_string(), "provider".to_string()];
        assert_eq!(render_block(&b, Format::Compact, Some(&f)), "T\tp");
        let j = render_block(&b, Format::Json, Some(&f));
        let v: Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["items"][0], json!({"track.title":"T","provider":"p"}));
        assert_eq!(path_get(&json!({"a":[{"b":1}]}), "a.0.b"), Some(&json!(1)));
        assert_eq!(path_get(&json!({"a":1}), "a.b"), None);
    }

    #[test]
    fn table_aligns_columns() {
        let f = vec!["id".to_string(), "title".to_string()];
        let out = render_block(&tracks_block(), Format::Table, Some(&f));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "ID  TITLE");
        assert_eq!(lines[1], "a   Halleluhwah");
        assert_eq!(lines[2], "b   Hallogallo");
    }

    #[test]
    fn record_output_and_json() {
        let b = Block {
            shape: Shape::Record,
            items: vec![json!({"name":"X","n":3,"gone":null,"provenance":{"a":1}})],
            meta: Meta::default(),
            header: Some("h".into()),
        };
        let out = render_block(&b, Format::Compact, None);
        assert_eq!(out, "n: 3\nname: X");
        assert_eq!(
            render_parts(&b, Format::Compact, None).1,
            vec!["# h".to_string()]
        );
        let j: Value = serde_json::from_str(&render_block(&b, Format::Json, None)).unwrap();
        assert_eq!(j["name"], "X");
    }

    #[test]
    fn slicing_and_footer() {
        let items: Vec<Value> = (0..5).map(|i| json!({"i":i})).collect();
        let (out, meta) = slice_items(items.clone(), 1, Some(2));
        assert_eq!(out, vec![json!({"i":1}), json!({"i":2})]);
        assert_eq!((meta.total, meta.has_more, meta.offset), (Some(5), true, 1));
        assert_eq!(
            footer(&meta, 2).unwrap(),
            "# showing 2 of 5; more: --offset 3"
        );
        let (all, meta) = slice_items(items, 0, None);
        assert_eq!(all.len(), 5);
        assert_eq!(footer(&meta, 5), None);
        let m = Meta {
            total: Some(9),
            has_more: false,
            next_cursor: Some("c1".into()),
            offset: 0,
        };
        assert_eq!(
            footer(&m, 9).unwrap(),
            "# showing 9 of 9+; more: --cursor c1"
        );
    }

    #[test]
    fn extraction_shapes() {
        let search = json!({"results":[{"artist":{"provider":"musicbrainz","id":"x"},"name":"N"}]});
        let items = extract_items(Shape::ArtistSearch, &search);
        assert_eq!(items[0]["ref"], "musicbrainz:x");
        let disc = json!({"pages":[{"sourceId":"mb","results":[{"id":"1"}]},{"sourceId":"yt","results":[{"id":"2"}]}]});
        let items = extract_items(Shape::Discover, &disc);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1]["sourceId"], "yt");
        let q = json!({"queue":[{"id":"q"}],"queueTotal":30,"queueHasMore":true,"queueOffset":3});
        assert_eq!(extract_items(Shape::Tracks, &q).len(), 1);
        let m = extract_meta(&q);
        assert_eq!((m.total, m.has_more, m.offset), (Some(30), true, 3));
    }

    #[test]
    fn playlist_move_and_discover_pass_their_guards() {
        let mv = call_of(&[
            "playlist",
            "p1",
            "move",
            "5",
            "2",
            "--expect-digest",
            "9:abc",
        ]);
        assert_eq!(mv.args["expectedDigest"], "9:abc");
        let d = call_of(&[
            "search",
            "x",
            "--source",
            "youtube",
            "--kind",
            "track",
            "--uploaded",
            "week",
        ]);
        assert_eq!(d.tool, "discover_music");
        assert_eq!(d.args["uploaded"], "week");
    }

    #[test]
    fn release_lookup_and_type_filter() {
        let items = vec![
            json!({"release":{"provider":"musicbrainz","id":"r1"},"primaryType":"Album","secondaryTypes":["Live"]}),
            json!({"release":{"provider":"musicbrainz","id":"r2"},"primaryType":"EP","secondaryTypes":[]}),
        ];
        assert_eq!(
            find_release(&items, "musicbrainz", "r2").unwrap()["primaryType"],
            "EP"
        );
        assert!(find_release(&items, "discogs", "r2").is_none());
        assert_eq!(filter_release_type(items.clone(), Some("ep")).len(), 1);
        assert_eq!(filter_release_type(items.clone(), Some("live")).len(), 1);
        assert_eq!(filter_release_type(items, None).len(), 2);
    }

    #[test]
    fn value_text_helpers() {
        assert_eq!(scalar_text(&json!(167.0)), "167");
        assert_eq!(scalar_text(&json!(null)), "-");
        assert_eq!(scalar_text(&json!("a\tb\nc")), "a b c");
        assert_eq!(scalar_text(&json!([{"name":"A"},{"name":"B"}])), "A, B");
        assert_eq!(fmt_clock(3725.0), "1:02:05");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }

    #[test]
    fn cli_version_aliases_select_the_local_action() {
        for flag in ["--version", "-V"] {
            assert_eq!(action_of(&[flag]), Action::Version);
            assert!(parse_args(&s(&[flag, "unexpected"]), None).is_err());
        }
    }

    #[test]
    fn help_and_usage() {
        assert!(matches!(action_of(&["help"]), Action::Help));
        assert!(parse_args(&s(&[]), None).is_err());
        for c in [
            "library",
            "artist",
            "album",
            "playlists",
            "history",
            "radio",
            "downloads",
            "search",
            "queue",
            "track",
        ] {
            assert!(USAGE.contains(c), "{c}");
        }
    }

    #[test]
    fn missing_discovery_reports_not_running() {
        let e = resolve_endpoint(Path::new("/nonexistent-burrata-dir"), false).unwrap_err();
        assert_eq!(e, NOT_RUNNING);
        assert!(
            resolve_endpoint(Path::new("/nonexistent-burrata-dir"), true)
                .unwrap_err()
                .contains("Read-only")
        );
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;

    #[test]
    fn handshake_failures_are_not_blamed_on_the_certificate() {
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        let eof = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert_eq!(handshake_failure(false, &reset), SERVER_RESTARTING);
        assert_eq!(handshake_failure(false, &eof), SERVER_RESTARTING);
        // The verifier saw a different certificate.
        assert_eq!(handshake_failure(true, &reset), PIN_MISMATCH);
        let rejected = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ),
        );
        assert_eq!(handshake_failure(false, &rejected), PIN_MISMATCH);
    }

    fn response(headers: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n{body}").into_bytes()
    }

    #[test]
    fn server_version_is_checked_on_every_response() {
        let ok = format!(
            "{}: app={}; build={}; contract={}; min-client=1",
            api_version::SERVER_HEADER,
            client_info().app_version,
            client_info().build_id,
            api_version::CONTRACT_VERSION
        );
        assert_eq!(
            check_server_version(&response(&ok, "{}"), 200, &json!({})),
            Ok(())
        );
        // No header (an older daemon) is accepted.
        assert_eq!(
            check_server_version(&response("A: b", "{}"), 200, &json!({})),
            Ok(())
        );
        // A server that needs a newer client than this one.
        let newer = format!(
            "{}: app=9.9.9; build=abc; contract={}; min-client={}",
            api_version::SERVER_HEADER,
            api_version::CONTRACT_VERSION + 1,
            api_version::CONTRACT_VERSION + 1
        );
        let error = check_server_version(&response(&newer, "{}"), 200, &json!({})).unwrap_err();
        assert!(
            error.starts_with("Update needed") && error.contains("9.9.9"),
            "{error}"
        );
        // A server that refused this client outright.
        let refused = json!({"error":{"code":"UPDATE_NEEDED","message":"Update needed: x"}});
        assert_eq!(
            check_server_version(&response("A: b", ""), 426, &refused),
            Err("Update needed: x".into())
        );
        // Merely different builds only warn.
        let different = format!(
            "{}: app=0.0.1; build=zzz; contract={}; min-client=1",
            api_version::SERVER_HEADER,
            api_version::CONTRACT_VERSION
        );
        assert_eq!(
            check_server_version(&response(&different, "{}"), 200, &json!({})),
            Ok(())
        );
    }

    const FP: &str = "SHA256:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";

    #[test]
    fn fingerprints_parse_in_every_form() {
        let pin = parse_fingerprint(FP).unwrap();
        assert_eq!(pin[0], 0x00);
        assert_eq!(pin[15], 0xFF);
        let bare: String = FP
            .trim_start_matches("SHA256:")
            .replace(':', "")
            .to_lowercase();
        assert_eq!(parse_fingerprint(&bare).unwrap(), pin);
        assert!(parse_fingerprint("abc").is_err());
        assert!(parse_fingerprint(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn remote_urls_need_https_and_a_pin() {
        let pin = parse_fingerprint(FP).unwrap();
        let ep = parse_remote_endpoint("https://nas.lan:8787", Some(pin)).unwrap();
        assert_eq!(
            (ep.host.as_str(), ep.port, ep.base_path.as_str()),
            ("nas.lan", 8787, "/automation")
        );
        assert_eq!(ep.pin, Some(pin));
        assert!(parse_remote_endpoint("https://nas.lan:8787", None).is_err());
        assert!(parse_remote_endpoint("http://nas.lan:8787", Some(pin)).is_err());
        assert!(parse_remote_endpoint("ftp://x", Some(pin)).is_err());
        assert!(parse_remote_endpoint("https://u@nas.lan", Some(pin)).is_err());
        assert!(parse_remote_endpoint("http://127.0.0.1:9/automation", None)
            .unwrap()
            .pin
            .is_none());
    }
}
