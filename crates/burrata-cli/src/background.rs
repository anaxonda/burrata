//! `burrata-cli start` and `stop`: the daemon on the existing library, left
//! running without a window (`docs/specs/profile-ownership.md`).
use super::{default_data_dir, detached, http, owned_daemon, resolve_endpoint, CliError, Globals};
use burrata_core::safe_file;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Nothing playing, downloading or asking for this long: the daemon quits.
const QUIT_WHEN_IDLE_SECONDS: &str = "1800";
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Longer than the player's own shutdown deadline.
const STOP_TIMEOUT: Duration = Duration::from_secs(90);
const CHECK_INTERVAL: Duration = Duration::from_millis(100);
const LOG_SUFFIX: &str = "-background-player.log";
const LOG_LIMIT: u64 = 1024 * 1024;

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

/// A program answers at the recorded address and takes the recorded value.
fn answers(dir: &Path) -> bool {
    resolve_endpoint(dir, false).is_ok_and(|(endpoint, token)| {
        http(&endpoint, &token, "GET", "/tools", None).is_ok_and(|(status, _)| status == 200)
    })
}

/// The app holds the library (it says so itself; nothing is sent to find out).
fn app_holds(dir: &Path) -> bool {
    safe_file::read_bounded(&dir.join(".burrata-owner.json"), 4 * 1024)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|owner| owner["owner"] == "app")
}

/// Whether a program holds the library (every daemon and app takes this lock).
fn held(dir: &Path) -> bool {
    let path = dir.join("daemon.lock");
    if !path.exists() {
        return false;
    }
    let Ok(file) = safe_file::open_lock(&path) else {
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
    let log = safe_file::open_log(&log_path)
        .map_err(|error| failed("open the background player's log", error))?;
    // The player would write into the other file too.
    if !safe_file::sole_name(&log) {
        return Err(CliError::Unreachable(format!(
            "{} has a second name; remove it and try again",
            log_path.display()
        )));
    }
    let mut from = log.metadata().map_or(0, |data| data.len());
    if from > LOG_LIMIT && !held(&dir) && log.set_len(0).is_ok() {
        from = 0;
    }
    let mut args: Vec<&OsStr> = vec!["--data-dir".as_ref(), dir.as_os_str()];
    args.extend(
        [
            "--listen",
            "127.0.0.1:0",
            "--loopback-only",
            "--quit-when-idle",
            QUIT_WHEN_IDLE_SECONDS,
        ]
        .map(OsStr::new),
    );
    if !options.audio {
        args.push("--no-speakers".as_ref());
    }
    let mut child = detached::spawn(&executable, &args, log)
        .map_err(|error| failed("start the daemon", error))?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        if answers(&dir) {
            println!("Burrata is running in the background. Stop it with: burrata-cli stop");
            return Ok(());
        }
        if child.exited() {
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

fn last_line(log: &Path, from: u64) -> String {
    let mut text = String::new();
    if let Ok(mut file) = safe_file::open_read(log) {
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
