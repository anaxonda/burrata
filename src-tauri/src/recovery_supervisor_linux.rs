//! Held Linux entry path. The product switch is kept off.

use crate::recovery_witness_linux::{
    peer_matches, read_frame, write_frame, RecoveryWitness, RestartIntent,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        unix::net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};
use uuid::Uuid;

const QUALIFY: &str = "BURRATA_RECOVERY_QUALIFY";
const REOPEN: &str = "BURRATA_RECOVERY_QUALIFY_REOPEN";
const FAULT: &str = "BURRATA_RECOVERY_QUALIFY_FAULT";
const BOOT_SOCKET: &str = "BURRATA_HELD_RECOVERY_SOCKET";
const BOOT_TOKEN: &str = "BURRATA_HELD_RECOVERY_TOKEN";
const BOOT_PARENT: &str = "BURRATA_HELD_RECOVERY_PARENT";
const BOOT_BUDGET: Duration = Duration::from_secs(15);
const FAILED_CHILD_REAP_BUDGET: Duration = Duration::from_secs(2);

pub(crate) enum Entry {
    Direct,
    Child(Bootstrap),
    Supervised(ExitStatus),
}

pub(crate) struct Bootstrap {
    path: PathBuf,
    token: Uuid,
    parent: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    token: Uuid,
    previous: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Accepted {
    pub(crate) clean_previous: bool,
    pub(crate) restart: Option<RestartIntent>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Armed {
    session: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    session: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<super::recovery_witness_linux::RestoreProof>,
}

/// Moves from authenticated Ready to qualified first apply once.
pub(crate) struct RestoreAuthorization {
    proof: super::recovery_witness_linux::RestoreProof,
    successor_session: Uuid,
}

impl RestoreAuthorization {
    #[cfg(test)]
    pub(crate) fn fixture(
        proof: super::recovery_witness_linux::RestoreProof,
        successor_session: Uuid,
    ) -> Self {
        Self {
            proof,
            successor_session,
        }
    }

    pub(crate) fn into_proof(
        self,
        session: Uuid,
    ) -> Option<super::recovery_witness_linux::RestoreProof> {
        (self.successor_session == session).then_some(self.proof)
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

fn qualified_profile(profile: &Path, nonce: Uuid) -> io::Result<PathBuf> {
    let canonical = profile.canonicalize()?;
    if canonical != profile
        || canonical.parent() != Some(Path::new("/tmp"))
        || !canonical
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("burrata-recovery-qualification-"))
    {
        return Err(invalid("Recovery requires a dedicated synthetic profile"));
    }
    // SAFETY: geteuid has no memory arguments.
    let uid = unsafe { libc::geteuid() };
    let metadata = fs::symlink_metadata(&canonical)?;
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o7777 != 0o700 {
        return Err(invalid("Recovery synthetic profile permissions differ"));
    }
    let marker = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(canonical.join(".burrata-recovery-qualification"))?;
    let metadata = marker.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.nlink() != 1
        || metadata.mode() & 0o7777 != 0o600
    {
        return Err(invalid("Recovery admission sentinel permissions differ"));
    }
    let mut value = String::new();
    marker.take(64).read_to_string(&mut value)?;
    if value != nonce.to_string() {
        return Err(invalid("Recovery admission sentinel differs"));
    }
    Ok(canonical)
}

#[derive(Clone, Copy)]
pub(crate) enum ExitFault {
    None,
    FinalWrite,
    WithholdWork,
}

pub(crate) fn exit_fault() -> io::Result<ExitFault> {
    match std::env::var_os(FAULT).as_deref().and_then(OsStr::to_str) {
        None if std::env::var_os(FAULT).is_none() => Ok(ExitFault::None),
        Some("final-write") => Ok(ExitFault::FinalWrite),
        Some("withhold-work") => Ok(ExitFault::WithholdWork),
        _ => Err(invalid("invalid Recovery qualification fault")),
    }
}

pub(crate) fn enter() -> io::Result<Entry> {
    let Some(nonce) = std::env::var_os(QUALIFY) else {
        return Ok(Entry::Direct);
    };
    let nonce = nonce
        .to_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|nonce| !nonce.is_nil())
        .ok_or_else(|| invalid("invalid Recovery qualification nonce"))?;
    if std::env::var_os("BURRATA_MULTI_INSTANCE").as_deref() != Some(OsStr::new("1")) {
        return Err(invalid(
            "Recovery qualification requires isolated instance routing",
        ));
    }
    exit_fault()?;
    let profile = std::env::var_os("BURRATA_APP_DATA")
        .ok_or_else(|| invalid("missing Recovery synthetic profile"))?;
    let profile = qualified_profile(Path::new(&profile), nonce)?;
    enter_qualified(&profile)
}

fn enter_qualified(profile: &Path) -> io::Result<Entry> {
    let fields = (
        std::env::var_os(BOOT_SOCKET),
        std::env::var_os(BOOT_TOKEN),
        std::env::var_os(BOOT_PARENT),
    );
    match fields {
        (Some(path), Some(token), Some(parent)) => {
            let token = token
                .to_str()
                .and_then(|value| Uuid::parse_str(value).ok())
                .filter(|value| !value.is_nil())
                .ok_or_else(|| invalid("invalid Recovery bootstrap token"))?;
            let parent = parent
                .to_str()
                .and_then(|value| value.parse().ok())
                .filter(|pid| *pid > 1)
                .ok_or_else(|| invalid("invalid Recovery supervisor identity"))?;
            Ok(Entry::Child(Bootstrap {
                path: path.into(),
                token,
                parent,
            }))
        }
        (None, None, None) => {
            let executable = std::env::current_exe()?.canonicalize()?;
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            let reopen = match std::env::var_os(REOPEN) {
                None => false,
                Some(value) if value == OsStr::new("1") => true,
                _ => return Err(invalid("invalid Recovery qualification reopen control")),
            };
            supervise(&executable, &args, &[], profile, reopen).map(Entry::Supervised)
        }
        _ => Err(invalid("incomplete Recovery bootstrap")),
    }
}

impl Bootstrap {
    /// Called after the child owns the canonical profile lock but before it arms.
    pub(crate) fn attach(self, previous: Option<Uuid>) -> io::Result<(UnixStream, Accepted)> {
        let deadline = Instant::now() + BOOT_BUDGET;
        // SAFETY: getppid has no memory arguments.
        if u32::try_from(unsafe { libc::getppid() }) != Ok(self.parent) {
            return Err(invalid("Recovery bootstrap is not from the direct parent"));
        }
        let mut stream = UnixStream::connect(self.path)?;
        if !peer_matches(&stream, self.parent)? || !same_time_namespace(self.parent)? {
            return Err(invalid("Recovery supervisor peer or clock differs"));
        }
        write_frame(
            &mut stream,
            &Hello {
                token: self.token,
                previous,
            },
            deadline,
        )?;
        let reply: Accepted = serde_json::from_slice(&read_frame(&mut stream, deadline)?)
            .map_err(io::Error::other)?;
        Ok((stream, reply))
    }

    pub(crate) fn report_armed(
        stream: &mut UnixStream,
        session: Option<Uuid>,
    ) -> io::Result<Option<RestoreAuthorization>> {
        let deadline = Instant::now() + BOOT_BUDGET;
        write_frame(stream, &Armed { session }, deadline)?;
        let ready: Ready =
            serde_json::from_slice(&read_frame(stream, deadline)?).map_err(io::Error::other)?;
        if ready.session != session {
            return Err(invalid("Recovery armed session differs"));
        }
        match ready.restore {
            Some(proof) => {
                let successor_session = session
                    .filter(|session| !session.is_nil())
                    .ok_or_else(|| invalid("Restore claim lacks a successor session"))?;
                Ok(Some(RestoreAuthorization {
                    proof,
                    successor_session,
                }))
            }
            None => Ok(None),
        }
    }
}

fn inode(path: impl AsRef<Path>) -> io::Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

fn same_time_namespace(pid: u32) -> io::Result<bool> {
    Ok(inode("/proc/self/ns/time")? == inode(format!("/proc/{pid}/ns/time"))?)
}

fn configure_child(
    command: &mut Command,
    args: &[OsString],
    profile: &Path,
    path: &OsStr,
    token: Uuid,
) {
    command
        .args(args)
        .env("BURRATA_APP_DATA", profile)
        .env(BOOT_SOCKET, path)
        .env(BOOT_TOKEN, token.to_string())
        .env(BOOT_PARENT, std::process::id().to_string());
}

fn reap_failed_child(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    // Child is still owned and unreaped, so its PID cannot be reassigned.
    if let Err(error) = child.kill() {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        return Err(error);
    }
    let deadline = Instant::now() + FAILED_CHILD_REAP_BUDGET;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Recovery failed child was not reaped before cutoff",
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn failed_child_error(child: &mut Child, startup: io::Error) -> io::Error {
    match reap_failed_child(child) {
        Ok(()) => startup,
        Err(teardown) => io::Error::new(
            teardown.kind(),
            format!(
                "Recovery startup failed ({startup}); owned-child teardown failed ({teardown})"
            ),
        ),
    }
}

fn supervise(
    executable: &Path,
    args: &[OsString],
    successor_args: &[OsString],
    profile: &Path,
    reopen: bool,
) -> io::Result<ExitStatus> {
    #[cfg(feature = "recovery-package-qualification")]
    crate::recovery_package_trace::start(profile, false)?;
    let private = tempfile::tempdir()?;
    fs::set_permissions(private.path(), fs::Permissions::from_mode(0o700))?;
    let path = private.path().join("ipc");
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let expected_executable = inode(executable)?;
    let mut predecessor: Option<(RecoveryWitness, Option<RestartIntent>)> = None;
    loop {
        let token = Uuid::new_v4();
        let mut command = Command::new(executable);
        let child_args = if predecessor.is_none() {
            args
        } else {
            successor_args
        };
        configure_child(&mut command, child_args, profile, path.as_os_str(), token);
        let mut child = command.spawn()?;
        let result = await_bootstrap(
            &listener,
            &mut child,
            expected_executable,
            profile,
            token,
            predecessor.as_mut(),
        );
        let (stream, session) = match result {
            Ok(Some(binding)) => binding,
            Ok(None) => return child.wait(),
            Err(error) => return Err(failed_child_error(&mut child, error)),
        };
        let mut witness = match RecoveryWitness::new(child, profile) {
            Ok(witness) => witness,
            Err((error, mut child)) => {
                drop(stream);
                return Err(failed_child_error(&mut child, error));
            }
        };
        let mut phase = ExitPhase::RequestPollFailed;
        let certified = drive_exit(&mut witness, stream, session, &mut phase).unwrap_or(false);
        #[cfg(feature = "recovery-package-qualification")]
        let pid = witness.predecessor_pid();
        let disposition = witness.wait_predecessor();
        #[cfg(feature = "recovery-package-qualification")]
        {
            if let Ok(status) = &disposition {
                crate::recovery_package_trace::record(
                    "child_exit",
                    serde_json::json!({
                        "child": pid, "session": session, "certified": certified, "success": status.success(),
                        "code": status.code(), "signal": std::os::unix::process::ExitStatusExt::signal(status),
                    }),
                );
            }
            crate::recovery_package_trace::record(
                "exit_certification",
                serde_json::json!({
                    "child": pid, "phase": phase.label(), "osExit": os_exit_class(&disposition),
                }),
            );
        }
        let status = disposition?;
        if predecessor.is_some() || !status.success() || !certified {
            return Ok(status);
        }
        let restart = witness.take_certified_restart();
        if restart.is_none() && !reopen {
            return Ok(status);
        }
        predecessor = Some((witness, restart));
    }
}

fn await_bootstrap(
    listener: &UnixListener,
    child: &mut Child,
    expected_executable: (u64, u64),
    profile: &Path,
    token: Uuid,
    mut predecessor: Option<&mut (RecoveryWitness, Option<RestartIntent>)>,
) -> io::Result<Option<(UnixStream, Uuid)>> {
    let deadline = Instant::now() + BOOT_BUDGET;
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(None);
        }
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(error) => return Err(error),
        };
        let pid = child.id();
        if !peer_matches(&stream, pid)? {
            continue;
        }
        if inode(format!("/proc/{pid}/exe"))? != expected_executable || !same_time_namespace(pid)? {
            return Err(invalid("Recovery child executable or clock differs"));
        }
        let hello: Hello = serde_json::from_slice(&read_frame(&mut stream, deadline)?)
            .map_err(io::Error::other)?;
        if child.try_wait()?.is_some()
            || hello.token != token
            || !crate::recovery_witness_linux::profile_lock_owned_by(profile, pid)?
        {
            return Err(invalid("Recovery child bootstrap or lock differs"));
        }
        #[cfg(feature = "recovery-package-qualification")]
        crate::recovery_package_trace::record(
            "child_lock",
            serde_json::json!({
                "child": pid, "previous": hello.previous,
            }),
        );
        let (clean_previous, restart, restore) = match predecessor.as_mut() {
            Some((witness, restart)) => {
                let (clean, restore) = witness.claim_bootstrap(&stream, child, hello.previous)?;
                (clean, if clean { *restart } else { None }, restore)
            }
            _ => (false, None, None),
        };
        #[cfg(feature = "recovery-package-qualification")]
        crate::recovery_package_trace::record(
            "child_claim",
            serde_json::json!({
                "child": pid, "previous": hello.previous, "claimed": clean_previous, "intent": restart,
            }),
        );
        write_frame(
            &mut stream,
            &Accepted {
                clean_previous,
                restart,
            },
            deadline,
        )?;
        let armed: Armed = serde_json::from_slice(&read_frame(&mut stream, deadline)?)
            .map_err(io::Error::other)?;
        if child.try_wait()?.is_some()
            || !crate::recovery_witness_linux::profile_lock_owned_by(profile, pid)?
        {
            return Err(invalid("Recovery child lost its profile lock"));
        }
        #[cfg(feature = "recovery-package-qualification")]
        crate::recovery_package_trace::record(
            "child_arm",
            serde_json::json!({
                "child": pid, "session": armed.session,
            }),
        );
        write_frame(
            &mut stream,
            &Ready {
                session: armed.session,
                restore: restore.filter(|_| armed.session.is_some_and(|session| !session.is_nil())),
            },
            deadline,
        )?;
        let Some(session) = armed.session.filter(|session| !session.is_nil()) else {
            return Ok(None);
        };
        return Ok(Some((stream, session)));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Recovery bootstrap expired",
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitPhase {
    RequestPollFailed,
    PreRequestExit,
    NoReadableRequest,
    RequestProcessingFailed,
    RequestRefused,
    GrantWriteFailed,
    WorkProcessingFailed,
    WorkRefused,
    ReleaseProcessingFailed,
    ReleaseRefused,
    ExitObservationFailed,
    ExitUncertified,
    Certified,
}

#[cfg(feature = "recovery-package-qualification")]
impl ExitPhase {
    fn label(self) -> &'static str {
        match self {
            Self::RequestPollFailed => "request_poll_failed",
            Self::PreRequestExit => "pre_request_exit",
            Self::NoReadableRequest => "no_readable_request",
            Self::RequestProcessingFailed => "request_processing_failed",
            Self::RequestRefused => "request_refused",
            Self::GrantWriteFailed => "grant_write_failed",
            Self::WorkProcessingFailed => "work_processing_failed",
            Self::WorkRefused => "work_refused",
            Self::ReleaseProcessingFailed => "release_processing_failed",
            Self::ReleaseRefused => "release_refused",
            Self::ExitObservationFailed => "exit_observation_failed",
            Self::ExitUncertified => "exit_uncertified",
            Self::Certified => "certified",
        }
    }
}

#[cfg(feature = "recovery-package-qualification")]
fn os_exit_class(disposition: &io::Result<ExitStatus>) -> &'static str {
    use std::os::unix::process::ExitStatusExt;
    match disposition {
        Ok(status) if status.success() => "success",
        Ok(status) if status.signal().is_some() => "signaled",
        Ok(status) if status.code().is_some() => "nonzero",
        _ => "unavailable",
    }
}

fn drive_exit(
    witness: &mut RecoveryWitness,
    mut stream: UnixStream,
    session: Uuid,
    phase: &mut ExitPhase,
) -> io::Result<bool> {
    // Wait without starting the exit budget while the predecessor is active.
    *phase = ExitPhase::RequestPollFailed;
    loop {
        if witness.predecessor_exited()? {
            *phase = ExitPhase::PreRequestExit;
            return Ok(false);
        }
        let mut fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll receives one valid pollfd for this call.
        let ready = unsafe { libc::poll(&mut fd, 1, 100) };
        if ready > 0 {
            if fd.revents & libc::POLLIN == 0 {
                *phase = ExitPhase::NoReadableRequest;
                return Ok(false);
            }
            break;
        }
        if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
    *phase = ExitPhase::RequestProcessingFailed;
    if !witness.begin(&mut stream, session, || {
        *phase = ExitPhase::GrantWriteFailed
    })? {
        *phase = ExitPhase::RequestRefused;
        return Ok(false);
    }
    *phase = ExitPhase::WorkProcessingFailed;
    if !witness.accept_work(&mut stream)? {
        *phase = ExitPhase::WorkRefused;
        return Ok(false);
    }
    *phase = ExitPhase::ReleaseProcessingFailed;
    if !witness.release_predecessor(&mut stream)? {
        *phase = ExitPhase::ReleaseRefused;
        return Ok(false);
    }
    *phase = ExitPhase::ExitObservationFailed;
    loop {
        if let Some(certified) = witness.poll_exit()? {
            *phase = if certified {
                ExitPhase::Certified
            } else {
                ExitPhase::ExitUncertified
            };
            return Ok(certified);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graceful_exit::{ExitFence, ExitWork},
        recovery_witness_linux::{monotonic_ns, ExitRequestFrame},
    };

    const STAGED_PROGRESS: &str = "fixture-staged-progress";

    fn staged_progress(profile: &Path, stage: u8) {
        // Best effort: diagnostic I/O never decides whether a child can proceed.
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(profile.join(STAGED_PROGRESS))
        {
            let _ = std::io::Write::write_all(&mut file, &[stage]);
        }
    }

    fn staged_failure(profile: &Path) -> String {
        use std::io::Read as _;

        let Ok(file) = fs::File::open(profile.join(STAGED_PROGRESS)) else {
            return "unavailable".into();
        };
        let mut bytes = Vec::new();
        if file.take(17).read_to_end(&mut bytes).is_err() || bytes.len() > 16 {
            return "unavailable".into();
        }
        bytes
            .into_iter()
            .map(|stage| match stage {
                b'S' => "entered",
                b'L' => "lock-acquired",
                b'0' => "accepted(clean=false,restore=false)",
                b'1' => "accepted(clean=false,restore=true)",
                b'2' => "accepted(clean=true,restore=false)",
                b'3' => "accepted(clean=true,restore=true)",
                b'R' => "armed-ready",
                _ => "unknown",
            })
            .collect::<Vec<_>>()
            .join(" -> ")
    }

    #[test]
    fn launcher_authenticates_a_direct_child_and_rejects_missing_lock() {
        let executable = std::env::current_exe().unwrap();
        let run = |role: &str, reopen: bool| {
            let profile = tempfile::tempdir().unwrap();
            fs::write(profile.path().join("fixture-role"), role).unwrap();
            let args = [
                "--exact",
                "recovery_supervisor_linux::tests::supervised_bootstrap_child",
            ]
            .map(OsString::from);
            let result = supervise(&executable, &args, &args, profile.path(), reopen);
            let successor = profile.path().join("fresh-successor").exists();
            let expected = matches!(role, "staged") || (role == "owns-lock" && reopen);
            if successor != expected
                || (role == "staged" && !matches!(&result, Ok(status) if status.success()))
            {
                let outcome = match &result {
                    Ok(status) if status.success() => "child-success".into(),
                    Ok(_) => "child-unsuccessful".into(),
                    Err(error) => format!("io-{:?}", error.kind()),
                };
                let progress = staged_failure(profile.path());
                panic!(
                    "role={role} reopen={reopen} successor={successor} expected={expected} outcome={outcome} staged_progress={progress}"
                );
            }
            result
        };
        assert!(run("owns-lock", false).unwrap().success());
        assert!(run("owns-lock", true).unwrap().success());
        assert!(run("staged", false).unwrap().success());
        assert!(!run("failed", true).unwrap().success());
        assert_eq!(
            run("missing-lock", false).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn bootstrap_rejection_reaps_a_child_that_does_not_exit_on_disconnect() {
        let profile = tempfile::tempdir().unwrap();
        fs::write(
            profile.path().join("fixture-role"),
            "missing-lock-stays-alive",
        )
        .unwrap();
        let args = [
            "--exact",
            "recovery_supervisor_linux::tests::supervised_bootstrap_child",
        ]
        .map(OsString::from);
        let started = Instant::now();
        let error = supervise(
            &std::env::current_exe().unwrap(),
            &args,
            &[],
            profile.path(),
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid = fs::read_to_string(profile.path().join("fixture-child-pid"))
            .unwrap()
            .parse::<libc::pid_t>()
            .unwrap();
        let mut status = 0;
        // SAFETY: pid was written by the disposable direct test child.
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        let error = io::Error::last_os_error();
        assert_eq!(waited, -1, "supervisor returned before reaping its child");
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
        assert!(!profile.path().join("fixture-survived-teardown").exists());
    }

    #[test]
    fn supervised_bootstrap_child() {
        if std::env::var_os(BOOT_SOCKET).is_none() {
            return;
        }
        let profile = PathBuf::from(std::env::var_os("BURRATA_APP_DATA").unwrap());
        let Entry::Child(bootstrap) = enter_qualified(&profile).unwrap() else {
            panic!("expected fixture child")
        };
        let role = fs::read_to_string(profile.join("fixture-role")).unwrap();
        if matches!(role.as_str(), "missing-lock" | "missing-lock-stays-alive") {
            if role == "missing-lock-stays-alive" {
                fs::write(
                    profile.join("fixture-child-pid"),
                    std::process::id().to_string(),
                )
                .unwrap();
            }
            assert!(bootstrap.attach(None).is_err());
            if role == "missing-lock-stays-alive" {
                std::thread::sleep(Duration::from_secs(12));
                fs::write(profile.join("fixture-survived-teardown"), b"alive").unwrap();
            }
            return;
        }
        let staged = role == "staged";
        if staged {
            staged_progress(&profile, b'S');
        }
        let lock = crate::backup_manager::acquire_profile_lock(&profile).unwrap();
        if staged {
            staged_progress(&profile, b'L');
        }
        let previous = lock.previous_armed_session().unwrap();
        let (mut stream, accepted) = bootstrap.attach(previous).unwrap();
        if staged {
            staged_progress(
                &profile,
                b'0' + 2 * u8::from(accepted.clean_previous)
                    + u8::from(accepted.restart == Some(RestartIntent::Restore)),
            );
        }
        assert_eq!(accepted.clean_previous, previous.is_some());
        assert_eq!(
            accepted.restart,
            (previous.is_some() && role == "staged").then_some(RestartIntent::Restore)
        );
        let marker = lock.arm_session_marker().unwrap();
        let session = marker.id();
        Bootstrap::report_armed(&mut stream, Some(session)).unwrap();
        if staged {
            staged_progress(&profile, b'R');
        }
        if let Some(previous) = previous {
            assert_ne!(session, previous);
            fs::write(profile.join("fresh-successor"), b"claimed").unwrap();
            return;
        }
        let fence = ExitFence::new(session);
        let request = ExitRequestFrame::first_at(session, monotonic_ns().unwrap()).with_restart(
            (role == "staged").then_some(crate::recovery_witness_linux::RestartIntent::Restore),
        );
        let mut attempt = fence.begin_current().unwrap();
        request.bind(&mut stream, &mut attempt).unwrap();
        let result = attempt.coordinate(
            |drained| {
                let digest = request.prepare(&profile, drained.deadline()).unwrap();
                let (send, receive) = std::sync::mpsc::channel();
                send.send(ExitWork {
                    session,
                    witness_attempt: drained.witness_attempt(),
                    checkpoint_committed: role != "failed",
                    shutdown_complete: true,
                    prepared_digest: Some(digest),
                })
                .unwrap();
                Ok(receive)
            },
            |_, deadline, digest| {
                request
                    .report_completed_work(&mut stream, digest.unwrap(), deadline)
                    .unwrap();
                Ok(())
            },
        );
        // A failing fixture exits via the test harness with nonzero status.
        result.unwrap();
    }
}
