//! The `burrata-daemon token ...` subcommands.
//!
//! With a daemon running on the data directory (its `daemon.lock` is held)
//! the command talks to it over loopback with the full discovery token, so
//! the daemon stays the only writer of the token store. With no daemon
//! running it opens the store directly while holding the same lock.
use crate::{
    discovery::FULL_FILE,
    tokens::{Tier, TokenInfo, TokenStore},
    LOCK_FILE,
};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    path::Path,
    time::Duration,
};

pub const TOKEN_HELP: &str = "USAGE:
    burrata-daemon [--data-dir DIR] token create --access full|library|playback|downloads --name DEVICE [--out FILE] [--json]
    burrata-daemon [--data-dir DIR] token list [--json]
    burrata-daemon [--data-dir DIR] token revoke ID_OR_NAME

create    mint a device token for a network client. The clear token is shown
          once (or written 0600 to --out). --access picks what it may do:
          full (Library, Playback, Downloads, Settings, Connections; settings
          need the daemon's remoteManage), library (browse only), playback
          (library and playback), downloads (download on the server only).
          Fine switches (and Deleting, off by default) are set per device in the
          app's Devices and Sharing list.
list      show name, what each token may do, created and last-used (never the secret)
revoke    remove a token by id or name; effective immediately on a running daemon
";

enum Backend {
    /// No daemon running: this process holds the lock and edits the file.
    Direct { store: TokenStore, _lock: File },
    /// A daemon holds the lock: ask it over loopback.
    Daemon { base: String, token: String },
}

fn backend(data_dir: &Path) -> Result<Backend, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|error| format!("cannot create {}: {error}", data_dir.display()))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join(LOCK_FILE))
        .map_err(|error| format!("cannot open the daemon lock file: {error}"))?;
    // The lock can be held briefly without a daemon: a concurrent fork in this
    // process (a spawned child inherits the descriptor until it execs, which
    // keeps a released flock alive on macOS), or a daemon still starting or
    // stopping before/after its discovery file exists. Retry while there is no
    // discovery file before concluding the daemon is running.
    let mut attempts = 0;
    let file: Value = loop {
        if lock.try_lock().is_ok() {
            return Ok(Backend::Direct {
                store: TokenStore::open(data_dir)?,
                _lock: lock,
            });
        }
        // The app holds the same lock but has no device routes to ask.
        if burrata_engine::profile_lock::holder(data_dir)
            == Some(burrata_engine::profile_lock::Owner::App)
        {
            return Err(
                "the Burrata app has this library open: manage devices in the app, or close it first"
                    .into(),
            );
        }
        match burrata_core::safe_file::read_record(&data_dir.join(FULL_FILE)) {
            Ok(file) => break file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if attempts >= 100 {
                    return Err("the daemon is running but its discovery file is missing".into());
                }
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let url = file["url"].as_str().unwrap_or_default();
    let token = file["token"].as_str().unwrap_or_default();
    // `http://127.0.0.1:PORT/automation` -> `http://127.0.0.1:PORT`.
    let base = url
        .strip_suffix("/automation")
        .filter(|base| base.starts_with("http://") && !token.is_empty())
        .ok_or("the discovery file is malformed")?;
    Ok(Backend::Daemon {
        base: base.to_owned(),
        token: token.to_owned(),
    })
}

/// One blocking HTTP/1.1 request to the loopback daemon (`Connection: close`).
pub fn loopback_request(
    base: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let authority = base
        .strip_prefix("http://")
        .ok_or("daemon URL must be plain http on loopback")?;
    let addr: SocketAddr = authority
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .find(|addr| addr.ip().is_loopback())
        .ok_or("daemon URL is not a loopback address")?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|error| format!("cannot reach the daemon: {error}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n"
    );
    if body.is_some() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&payload);
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("malformed response")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or("malformed response status")?;
    let value = serde_json::from_slice(&raw[split + 4..]).unwrap_or(Value::Null);
    Ok((status, value))
}

fn daemon_error(status: u16, body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("the daemon answered HTTP {status}"))
}

fn describe(info: &TokenInfo) -> String {
    format!(
        "{}\t{}\t{}\tcreated {}\t{}",
        info.id,
        crate::device_access::summary(&info.permissions, info.device_type),
        info.name,
        info.created_at.format("%Y-%m-%d %H:%M"),
        info.last_used_at
            .map(|at| format!("last used {}", at.format("%Y-%m-%d %H:%M")))
            .unwrap_or_else(|| "never used".into()),
    )
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|error| error.to_string())
    }
    #[cfg(not(unix))]
    std::fs::write(path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Run `token <args>` and return the text to print.
pub fn run_token_command(data_dir: &Path, args: &[String]) -> Result<String, String> {
    let mut args = args.iter();
    let sub = args.next().map(String::as_str).unwrap_or("");
    let mut name = None;
    let mut tier = None;
    let mut out = None;
    let mut as_json = false;
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--name" => name = Some(args.next().ok_or("--name needs a value")?.clone()),
            "--tier" | "--access" => {
                tier = Some(args.next().ok_or("--access needs a value")?.clone())
            }
            "--out" => out = Some(args.next().ok_or("--out needs a value")?.clone()),
            "--json" => as_json = true,
            other if other.starts_with("--") => {
                return Err(format!("unknown option {other:?}\n{TOKEN_HELP}"))
            }
            other => positional.push(other.to_owned()),
        }
    }
    match sub {
        "create" => {
            let name = name.ok_or("token create needs --name DEVICE")?;
            let tier = tier.ok_or("token create needs --access full|library|playback|downloads")?;
            // The access words are switch presets; the old tier words still work for scripts.
            let tier = match tier.as_str() {
                "full" => Tier::Manage,
                "library" => Tier::Read,
                "playback" => Tier::Control,
                "downloads" => Tier::Downloads,
                other => Tier::parse(other)
                    .ok_or("--access must be full, library, playback or downloads")?,
            };
            let (info, token) = match backend(data_dir)? {
                Backend::Direct { store, .. } => store.create(&name, tier)?,
                Backend::Daemon { base, token } => {
                    let (status, body) = loopback_request(
                        &base,
                        &token,
                        "POST",
                        "/v1/tokens",
                        Some(&json!({"name":name,"tier":tier.as_str()})),
                    )?;
                    if status != 200 {
                        return Err(daemon_error(status, &body));
                    }
                    let info: TokenInfo = serde_json::from_value(body["info"].clone())
                        .map_err(|error| error.to_string())?;
                    (info, body["token"].as_str().unwrap_or_default().to_owned())
                }
            };
            let written = out.is_some();
            if let Some(out) = out {
                write_private(Path::new(&out), &format!("{token}\n"))?;
            }
            if as_json {
                let mut value = json!({"info":info});
                if !written {
                    value["token"] = json!(token);
                }
                return Ok(value.to_string());
            }
            let head = format!(
                "created token {} for {:?} ({})",
                info.id,
                info.name,
                crate::device_access::summary(&info.permissions, info.device_type)
            );
            Ok(if written {
                format!("{head}\ntoken written to the --out file (owner-only)")
            } else {
                format!("{head}\ntoken (shown once): {token}")
            })
        }
        "list" => {
            let tokens = match backend(data_dir)? {
                Backend::Direct { store, .. } => store.list()?,
                Backend::Daemon { base, token } => {
                    let (status, body) =
                        loopback_request(&base, &token, "GET", "/v1/tokens", None)?;
                    if status != 200 {
                        return Err(daemon_error(status, &body));
                    }
                    serde_json::from_value(body["tokens"].clone())
                        .map_err(|error| error.to_string())?
                }
            };
            if as_json {
                return Ok(json!({"tokens":tokens}).to_string());
            }
            if tokens.is_empty() {
                return Ok("no device tokens".into());
            }
            Ok(tokens.iter().map(describe).collect::<Vec<_>>().join("\n"))
        }
        "revoke" => {
            let [id] = positional.as_slice() else {
                return Err(format!("token revoke needs one id or name\n{TOKEN_HELP}"));
            };
            let info = match backend(data_dir)? {
                Backend::Direct { store, .. } => store.revoke(id)?,
                Backend::Daemon { base, token } => {
                    let (status, body) = loopback_request(
                        &base,
                        &token,
                        "DELETE",
                        &format!("/v1/tokens/{}", url_segment(id)),
                        None,
                    )?;
                    if status != 200 {
                        return Err(daemon_error(status, &body));
                    }
                    serde_json::from_value(body["revoked"].clone())
                        .map_err(|error| error.to_string())?
                }
            };
            Ok(format!("revoked {} ({:?})", info.id, info.name))
        }
        _ => Err(TOKEN_HELP.to_owned()),
    }
}

/// Percent-encode a path segment (ids are hex, names may hold anything).
fn url_segment(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

pub const PAIR_HELP: &str = "USAGE:
    burrata-daemon [--data-dir DIR] pair [--ttl SECONDS] [--json] [--name LABEL]
    burrata-daemon [--data-dir DIR] guest create [--ttl SECONDS] [--network-wide | --close-network-wide]

pair          print a QR code and a short code (single use, 5 minutes by default)
              that pairs a browser as the owner. Open the printed address and
              scan or type the code. The daemon must be running.
guest create  print a share code/link for guests (reusable until it expires,
              1 hour by default). Guests play what you share with them
              (Devices & Sharing, or the set_guest_access tool) and cannot change
              anything on the server. --network-wide also
              lets anyone who can reach the daemon join as a guest, without a
              code, for the same period. --close-network-wide closes that open
              window now (a plain create leaves it as it is).
";

/// Render `text` as a terminal QR code (two rows per text line).
pub fn qr_text(text: &str) -> Result<String, String> {
    use qrcode::{Color, QrCode};
    let code = QrCode::new(text.as_bytes()).map_err(|error| error.to_string())?;
    let width = code.width();
    let colors = code.to_colors();
    const QUIET: usize = 2;
    let dark = |x: isize, y: isize| -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < width
            && colors[y as usize * width + x as usize] == Color::Dark
    };
    let mut out = String::new();
    let span = (width + 2 * QUIET) as isize;
    let mut y = -(QUIET as isize);
    while y < span - QUIET as isize {
        for x in -(QUIET as isize)..span - QUIET as isize {
            // Inverted for dark terminals: a dark module is a blank.
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (false, false) => '\u{2588}',
                (true, false) => '\u{2584}',
                (false, true) => '\u{2580}',
                (true, true) => ' ',
            });
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}

/// Run `pair` or `guest create` against the running daemon.
pub fn run_web_command(data_dir: &Path, command: &str, args: &[String]) -> Result<String, String> {
    let mut args = args.iter();
    let mut role = "owner";
    if command == "guest" {
        match args.next().map(String::as_str) {
            Some("create") => role = "guest",
            _ => return Err(PAIR_HELP.to_owned()),
        }
    }
    let mut json_output = false;
    let mut ttl: Option<u64> = None;
    // None leaves an open guest window as it is; Some(false) closes it.
    let mut network_wide: Option<bool> = None;
    let mut name = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ttl" => {
                ttl = Some(
                    args.next()
                        .ok_or("--ttl needs a number of seconds")?
                        .parse()
                        .map_err(|_| "--ttl must be a number of seconds")?,
                )
            }
            "--network-wide" if role == "guest" && network_wide != Some(false) => {
                network_wide = Some(true)
            }
            "--close-network-wide" if role == "guest" && network_wide != Some(true) => {
                network_wide = Some(false)
            }
            "--json" if role == "owner" => json_output = true,
            "--name" if role == "owner" => name = args.next().cloned(),
            other => return Err(format!("unknown option {other:?}\n{PAIR_HELP}")),
        }
    }
    let _ = name;
    let Backend::Daemon { base, token } = backend(data_dir)? else {
        return Err(
            "no daemon is running on this data directory; start burrata-daemon first".into(),
        );
    };
    let mut body = json!({"role":role});
    if let Some(wide) = network_wide {
        body["networkWide"] = json!(wide);
    }
    if let Some(ttl) = ttl {
        body["ttlSeconds"] = json!(ttl);
    }
    let (status, reply) =
        loopback_request(&base, &token, "POST", "/v1/web/invitations", Some(&body))?;
    if status != 200 {
        return Err(daemon_error(status, &reply));
    }
    if json_output {
        return Ok(format!("{reply}\n"));
    }
    let display = reply["display"].as_str().unwrap_or_default();
    let minutes = reply["expiresInSeconds"].as_u64().unwrap_or(0) / 60;
    let links: Vec<&str> = reply["links"]
        .as_array()
        .map(|links| links.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut text = String::new();
    // The first non-loopback link is the one another device can reach.
    if let Some(link) = links
        .iter()
        .find(|link| !link.contains("127.0.0.1"))
        .or(links.first())
    {
        text.push_str(&qr_text(link)?);
        text.push_str(&format!("{link}\n\n"));
    }
    let who = if role == "guest" {
        "Guest code"
    } else {
        "Pairing code"
    };
    text.push_str(&format!("{who}: {display}\n"));
    text.push_str(&format!(
        "Valid for {minutes} min{}.\n",
        if role == "owner" { ", single use" } else { "" }
    ));
    // The confirmed state of the network-wide window comes from the daemon,
    // with its own deadline: it is independent of this link's expiry.
    if role == "guest" {
        match reply["networkWideExpiresInSeconds"].as_u64() {
            Some(left) if reply["networkWide"].as_bool() == Some(true) => text.push_str(&format!(
                "Network-wide guest access is OPEN for another {} min: anyone on this network may join as a guest without a code.\n",
                left.div_ceil(60)
            )),
            _ => text.push_str("Network-wide guest access is closed.\n"),
        }
    }
    // One QR and one link. With no https address to open (a loopback-only
    // server) the app link stands in as the one link.
    if links.is_empty() {
        if let Some(app_link) = reply["appLink"].as_str() {
            text.push_str(&qr_text(app_link)?);
            text.push_str(&format!("{app_link}\n"));
        }
    }
    // The https link also carries the certificate
    // fingerprint (`fp`), so a Burrata app reads host, port, code and pin from
    // it and a browser opens the page and pairs. The old `burrata://` form is
    // still parsed but not printed.
    if let Some(urls) = reply["urls"].as_array() {
        text.push_str("Open one of:\n");
        for url in urls.iter().filter_map(Value::as_str) {
            text.push_str(&format!("  {url}\n"));
        }
    }
    // Browsers must trust the built-in CA once: show where to get it.
    let setup = &reply["setup"];
    if setup["state"].as_str() == Some("needsTrust") {
        if let Some(ca_url) = setup["caUrl"].as_str() {
            text.push_str("\nFirst, on each new device, trust this server (one time):\n");
            text.push_str(&qr_text(ca_url)?);
            text.push_str(&format!("{ca_url}\n"));
            for step in setup["trustSteps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                text.push_str(&format!("  {step}\n"));
            }
        }
    }
    if let Some(url) = setup["plainHttpUrl"].as_str() {
        text.push_str(&format!(
            "\nWARNING: plain HTTP is enabled for testing ({url}); tokens and codes are not encrypted.\n"
        ));
    }
    Ok(text)
}

pub const TLS_HELP: &str = "USAGE:
    burrata-daemon [--data-dir DIR] tls status [--json]
    burrata-daemon [--data-dir DIR] tls set-dns-token      (reads the token from stdin)
    burrata-daemon [--data-dir DIR] tls ca                 (built-in CA certificate path + fingerprint)

status         the browser TLS option the daemon picked (your own domain via Let's
               Encrypt, Tailscale, the built-in CA, or your own certificate) and the
               one step left, if any
set-dns-token  store the DNS provider API token for the `domain` in daemon.json
               (owner-only file; never printed or logged). BURRATA_DNS_API_TOKEN
               overrides it.
ca             print where the built-in CA certificate is and its fingerprint
";

/// `burrata-daemon tls ...`. Works from files, so it needs no running daemon.
pub fn run_tls_command(
    data_dir: &Path,
    args: &[String],
    stdin: &mut dyn Read,
) -> Result<String, String> {
    match args.first().map(String::as_str) {
        Some("status") => {
            let json = args.iter().any(|arg| arg == "--json");
            match crate::chain::read_status(data_dir) {
                Some(status) if json => Ok(format!("{status:#}\n")),
                Some(status) => Ok(crate::chain::status_text(&status)),
                None => {
                    let config = crate::FileConfig::load(data_dir)?.chain();
                    config.validate()?;
                    let have_token = crate::secrets::dns_token(data_dir).is_some();
                    let plan = crate::chain::plan(&config, have_token, None);
                    let mut text = String::from(
                        "The daemon has not published a result yet (start it with a network listen).\nPlanned order (Tailscale is only detected by the running daemon):\n",
                    );
                    for candidate in &plan.candidates {
                        text.push_str(&format!("  {}\n", candidate.kind.label()));
                    }
                    for note in &plan.skipped {
                        text.push_str(&format!("warning: {note}\n"));
                    }
                    Ok(text)
                }
            }
        }
        Some("set-dns-token") => {
            let mut token = String::new();
            stdin
                .take(16 * 1024)
                .read_to_string(&mut token)
                .map_err(|error| format!("cannot read the token: {error}"))?;
            let token = token.trim();
            if token.is_empty() || token.contains(char::is_whitespace) {
                return Err("expected a single token on stdin".into());
            }
            crate::secrets::write_secret(data_dir, crate::secrets::DNS_TOKEN, token.as_bytes())?;
            Ok(format!(
                "stored the DNS API token in {} (owner-only); restart the daemon to use it\n",
                crate::secrets::secret_path(data_dir, crate::secrets::DNS_TOKEN).display()
            ))
        }
        Some("ca") => {
            let path = crate::ca::ca_cert_path(data_dir);
            let ca = crate::ca::load_or_create(data_dir)?;
            Ok(format!(
                "CA certificate: {}\nSHA-256 fingerprint: {}\n",
                path.display(),
                ca.fingerprint
            ))
        }
        _ => Err(TLS_HELP.to_owned()),
    }
}

pub const MANAGE_HELP: &str = "USAGE:
    burrata-daemon [--data-dir DIR] manage status|enable|disable

Remote management, set on the server itself (no desktop app needed).
enable    set remoteManage in DATA_DIR/daemon.json. From the next start the
          daemon lets manage/admin device tokens call manage tools and run
          two-step deletions, and turns the manage permission switch on
          (otherwise manage tools answer PERMISSION_DENIED). Restart a
          running daemon to apply. `burrata-daemon --remote-manage` does the
          same for one run without editing the file.
disable   set remoteManage to false (the manage switch is left as it is).
status    show the setting in daemon.json.
";

/// `manage status|enable|disable`: edits only `remoteManage` in `daemon.json`
/// (other settings and their order are kept), atomically.
pub fn run_manage_command(data_dir: &Path, args: &[String]) -> Result<String, String> {
    let action = match args {
        [action] => action.as_str(),
        _ => return Err(MANAGE_HELP.to_owned()),
    };
    let path = data_dir.join(crate::FileConfig::FILE);
    let mut file: serde_json::Map<String, Value> = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is invalid: {error}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    // On unless the server is locked to this machine (`onlyLocalChanges`).
    let current = !file
        .get("onlyLocalChanges")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let wanted = match action {
        "status" => {
            return Ok(format!(
                "remoteManage is {} ({})\n",
                if current { "on" } else { "off" },
                path.display()
            ))
        }
        "enable" => true,
        "disable" => false,
        _ => return Err(MANAGE_HELP.to_owned()),
    };
    if wanted == current && file.contains_key("remoteManage") {
        return Ok(format!(
            "remoteManage is already {}\n",
            if wanted { "on" } else { "off" }
        ));
    }
    file.insert("remoteManage".into(), Value::Bool(wanted));
    // `disable` locks the server to this machine; `enable` lifts the lock.
    file.insert("onlyLocalChanges".into(), Value::Bool(!wanted));
    let text = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(data_dir)
        .map_err(|error| format!("cannot create {}: {error}", data_dir.display()))?;
    crate::secrets::write_owner_only(data_dir, crate::FileConfig::FILE, text.as_bytes())?;
    let running = std::fs::read(data_dir.join(FULL_FILE)).is_ok();
    Ok(format!(
        "remoteManage is now {} in {}{}\n",
        if wanted { "on" } else { "off" },
        path.display(),
        if running {
            "; restart the running daemon to apply it"
        } else {
            ""
        }
    ))
}

#[cfg(test)]
mod manage_tests {
    use super::*;

    #[test]
    fn manage_enable_edits_only_remote_manage_and_status_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let run = |action: &str| run_manage_command(dir.path(), &[action.to_owned()]);
        // Owner devices manage by default; nothing is locked.
        assert!(run("status").unwrap().contains("is on"));
        assert!(crate::FileConfig::load(dir.path())
            .unwrap()
            .owners_may_manage());
        std::fs::write(
            dir.path().join("daemon.json"),
            r#"{"listen":"0.0.0.0:8787","tlsSans":["nas.lan"]}"#,
        )
        .unwrap();
        assert!(run("enable").unwrap().contains("now on"));
        let config = crate::FileConfig::load(dir.path()).unwrap();
        assert!(config.remote_manage);
        assert_eq!(config.listen.as_deref(), Some("0.0.0.0:8787"));
        assert_eq!(config.tls_sans, vec!["nas.lan"]);
        assert!(run("enable").unwrap().contains("already on"));
        assert!(run("status").unwrap().contains("on"));
        assert!(run("disable").unwrap().contains("now off"));
        let locked = crate::FileConfig::load(dir.path()).unwrap();
        assert!(!locked.remote_manage && locked.only_local_changes && !locked.owners_may_manage());
        // An old file that says remoteManage:false does not lock anything.
        std::fs::write(dir.path().join("daemon.json"), r#"{"remoteManage":false}"#).unwrap();
        assert!(crate::FileConfig::load(dir.path())
            .unwrap()
            .owners_may_manage());
        assert!(run("bogus").is_err());
        assert!(run_manage_command(dir.path(), &[]).is_err());
    }
}
