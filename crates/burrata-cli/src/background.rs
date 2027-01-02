//! `burrata-cli start` and `stop`: the daemon on the existing library, left
//! running without a window (`docs/specs/profile-ownership.md`).
use super::{default_data_dir, http, owned_daemon, resolve_endpoint, CliError, Globals};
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

fn answers(dir: &Path) -> bool {
    resolve_endpoint(dir, false).is_ok_and(|(endpoint, token)| {
        http(&endpoint, &token, "GET", "/tools", None).is_ok_and(|(status, _)| status == 200)
    })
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
    if answers(&dir) {
        println!("Burrata is already running.");
        return Ok(());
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
        .args(["--listen", "127.0.0.1:0"])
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
    let (endpoint, token) = resolve_endpoint(&dir, false).map_err(CliError::Unreachable)?;
    let (status, _) =
        http(&endpoint, &token, "POST", "/quit", None).map_err(CliError::Unreachable)?;
    if status != 202 {
        return Err(CliError::Tool(
            "this Burrata was not started by `burrata-cli start`: quit it where it was started"
                .into(),
        ));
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
