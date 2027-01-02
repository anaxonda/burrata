//! `burrata-cli start` and `stop`: the daemon on the existing library, left
//! running without a window (`docs/specs/profile-ownership.md`).
use super::{default_data_dir, http, owned_daemon, resolve_endpoint, CliError, Endpoint, Globals};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Nothing playing, downloading or asking for this long: the daemon quits.
const QUIT_WHEN_IDLE_SECONDS: &str = "1800";
const START_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_millis(100);
const LOG_SUFFIX: &str = "-background-player.log";
const LOG_LIMIT: u64 = 1024 * 1024;
const LISTENER_FILE: &str = ".burrata-listener.json";

#[derive(Debug, PartialEq)]
pub(super) struct Start {
    pub(super) executable: Option<PathBuf>,
    pub(super) audio: bool,
}

pub(super) fn parse_start(args: &[String]) -> Result<Start, String> {
    let options = super::parse_opts(args, &["--daemon"], &["--no-audio"])?;
    let executable = options.val("--daemon").map(PathBuf::from);
    if !options.pos.is_empty()
        || executable
            .as_ref()
            .is_some_and(|path| path.to_string_lossy().starts_with("--"))
    {
        return Err("use start [--daemon PATH] [--no-audio]".into());
    }
    Ok(Start {
        executable,
        audio: !options.has("--no-audio"),
    })
}

fn library(g: &Globals) -> Result<PathBuf, CliError> {
    if g.url.is_some() || g.token_file.is_some() || g.fingerprint.is_some() {
        return Err(CliError::Usage(
            "start and stop work on this computer's library, not on --url".into(),
        ));
    }
    g.data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or_else(|| CliError::Usage("cannot determine data directory; use --data-dir".into()))
}

fn log_path(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(LOG_SUFFIX);
    dir.with_file_name(name)
}

#[derive(Debug, PartialEq)]
pub(super) enum Listener {
    /// The daemon that recorded this address answered the challenge.
    Proven,
    /// A daemon recorded this address and something else is there, or nothing.
    Foreign,
    /// No record of a daemon at this address: the app's, or an older daemon's.
    Unrecorded,
}

/// Asked without any credential.
pub(super) fn listener(dir: &Path, endpoint: &Endpoint) -> Listener {
    let record = fs::read(dir.join(LISTENER_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let text = |key: &str| record.as_ref()?.get(key)?.as_str();
    let (Some(url), Some(secret)) = (text("url"), text("secret")) else {
        return Listener::Unrecorded;
    };
    if !super::parse_endpoint(url)
        .is_ok_and(|recorded| recorded.host == endpoint.host && recorded.port == endpoint.port)
    {
        return Listener::Unrecorded;
    }
    let nonce = nonce();
    let proven = http(endpoint, "", "GET", &format!("/hello?nonce={nonce}"), None).is_ok_and(
        |(status, answer)| {
            status == 200
                && answer["proof"]
                    .as_str()
                    .is_some_and(|proof| proof == expected(secret, endpoint.port, &nonce))
        },
    );
    if proven {
        Listener::Proven
    } else {
        Listener::Foreign
    }
}

fn expected(secret: &str, port: u16, nonce: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(format!("{port}\n{nonce}").as_bytes());
    hex(&mac.finalize().into_bytes())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Only has to differ from call to call.
fn nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    hex(&Sha256::digest(format!(
        "{random}-{}-{}",
        std::process::id(),
        now.as_nanos()
    )))
}

/// The daemon that holds the library, answering and proven to be itself.
fn answers(dir: &Path) -> bool {
    resolve_endpoint(dir, false).is_ok_and(|(endpoint, token)| {
        listener(dir, &endpoint) == Listener::Proven
            && http(&endpoint, &token, "GET", "/tools", None).is_ok_and(|(status, _)| status == 200)
    })
}

/// The app holds the library (it says so itself; nothing is sent to find out).
fn app_holds(dir: &Path) -> bool {
    fs::read(dir.join(".burrata-owner.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|owner| owner["owner"] == "app")
}

/// Whether a program holds the library (every daemon and app takes this lock).
fn held(dir: &Path) -> bool {
    let Ok(file) = OpenOptions::new().write(true).open(dir.join("daemon.lock")) else {
        return false;
    };
    let free = file.try_lock().is_ok();
    if free {
        let _ = file.unlock();
    }
    !free
}

pub(super) fn start(options: &Start, g: &Globals) -> Result<(), CliError> {
    let dir = library(g)?;
    // Never a second, empty library beside the one the user means.
    if !dir.join("burrata.sqlite").is_file() {
        return Err(CliError::Usage(format!(
            "there is no Burrata library in {}; open the Burrata app once first",
            dir.display()
        )));
    }
    if held(&dir) {
        if app_holds(&dir) || answers(&dir) {
            println!("Burrata is already running.");
            return Ok(());
        }
        return Err(CliError::Unreachable(
            "another Burrata program holds the library and does not answer".into(),
        ));
    }
    let executable = owned_daemon::executable(options.executable.as_deref())?;
    let failed = |what: &str, error: std::io::Error| {
        CliError::Unreachable(format!("could not {what}: {}", error.kind()))
    };
    // Beside the library, not in it: a daemon that refuses must leave it unchanged.
    let log_path = log_path(&dir);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| failed("open the background player's log", error))?;
    let mut from = log.metadata().map_or(0, |data| data.len());
    if from > LOG_LIMIT && !held(&dir) && log.set_len(0).is_ok() {
        from = 0;
    }
    let mut command = Command::new(executable);
    command
        .env_remove("BURRATA_DATA_DIR")
        .arg("--data-dir")
        .arg(&dir)
        .args(["--listen", "127.0.0.1:0", "--loopback-only"])
        .args(["--quit-when-idle", QUIT_WHEN_IDLE_SECONDS])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    if !options.audio {
        command.arg("--no-speakers");
    }
    detach(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| failed("start the daemon", error))?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        if answers(&dir) {
            println!("Burrata is running in the background. Stop it with: burrata-cli stop");
            return Ok(());
        }
        if let Ok(Some(_)) = child.try_wait() {
            return Err(CliError::Unreachable(format!(
                "the daemon did not start: {}",
                last_line(&log_path, from)
            )));
        }
        std::thread::sleep(CHECK_INTERVAL);
    }
    Err(CliError::Unreachable(format!(
        "the daemon has not answered yet; see {}",
        log_path.display()
    )))
}

/// Its own group, so Ctrl-C or a closed terminal does not stop the music.
fn detach(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        keep_own_output();
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// Windows hands a child every inheritable handle, named as its output or not:
/// a daemon holding this program's pipe would keep `burrata-cli start | ...`
/// waiting until the daemon quits.
#[cfg(windows)]
fn keep_own_output() {
    const HANDLE_FLAG_INHERIT: u32 = 1;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE.
    for which in [-10i32, -11, -12] {
        // SAFETY: plain calls on this process's own handles; a handle that
        // is not there makes the second call fail and do nothing.
        unsafe { SetHandleInformation(GetStdHandle(which as u32), HANDLE_FLAG_INHERIT, 0) };
    }
}

fn last_line(log: &Path, from: u64) -> String {
    let mut text = String::new();
    if let Ok(mut file) = fs::File::open(log) {
        if file.seek(SeekFrom::Start(from)).is_ok() {
            let _ = file.take(16 * 1024).read_to_string(&mut text);
        }
    }
    let line = text.lines().rfind(|line| !line.trim().is_empty());
    super::display_text(line.unwrap_or("no message"), 512)
}

pub(super) fn stop(g: &Globals) -> Result<(), CliError> {
    let dir = library(g)?;
    if !held(&dir) {
        println!("Burrata is not running.");
        return Ok(());
    }
    let not_ours = || {
        CliError::Tool(
            "this Burrata was not started by `burrata-cli start`: quit it where it was started"
                .into(),
        )
    };
    if app_holds(&dir) {
        return Err(not_ours());
    }
    let (endpoint, token) = resolve_endpoint(&dir, false).map_err(CliError::Unreachable)?;
    if listener(&dir, &endpoint) != Listener::Proven {
        return Err(not_ours());
    }
    let (status, _) =
        http(&endpoint, &token, "POST", "/quit", None).map_err(CliError::Unreachable)?;
    if status != 202 {
        return Err(not_ours());
    }
    let asked = Instant::now();
    while held(&dir) {
        if asked.elapsed() >= STOP_TIMEOUT {
            return Err(CliError::Unreachable(
                "Burrata is still finishing; try again in a moment".into(),
            ));
        }
        std::thread::sleep(CHECK_INTERVAL);
    }
    println!("Burrata stopped.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// A program that took over a stopped daemon's port and says yes to everything.
    #[test]
    fn a_stranger_on_the_daemons_old_port_gets_no_token() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/automation", socket.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(String::new()));
        let heard = seen.clone();
        std::thread::spawn(move || {
            for stream in socket.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                heard
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&request[..read]));
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"proof\":\"no\"}",
                );
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, value: Value| {
            let path = dir.path().join(name);
            fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            }
        };
        write(
            "automation.json",
            json!({"url": url, "token": "the-full-token"}),
        );
        write(LISTENER_FILE, json!({"url": url, "secret": "s"}));
        assert!(resolve_endpoint(dir.path(), false).is_err());
        assert!(!answers(dir.path()));
        let seen = seen.lock().unwrap();
        assert!(seen.contains("/automation/hello"), "{seen}");
        assert!(!seen.contains("the-full-token"), "{seen}");
    }
}
