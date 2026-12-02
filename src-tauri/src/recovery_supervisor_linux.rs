//! Held Linux entry path. The product switch is kept off.

use crate::recovery_witness_linux::{peer_matches, read_frame, write_frame, RecoveryWitness};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
        unix::net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};
use uuid::Uuid;

const BOOT_SOCKET: &str = "BURRATA_HELD_RECOVERY_SOCKET";
const BOOT_TOKEN: &str = "BURRATA_HELD_RECOVERY_TOKEN";
const BOOT_PARENT: &str = "BURRATA_HELD_RECOVERY_PARENT";
const BOOT_BUDGET: Duration = Duration::from_secs(15);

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
    session: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    session: Uuid,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

pub(crate) fn enter() -> io::Result<Entry> {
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
            // Validate the existing explicit profile override on both sides.
            // Default-profile launcher qualification is held separately.
            let Some(profile) = std::env::var_os("BURRATA_APP_DATA") else {
                return Ok(Entry::Direct);
            };
            let profile = Path::new(&profile).canonicalize()?;
            let executable = std::env::current_exe()?.canonicalize()?;
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            supervise(&executable, &args, &profile).map(Entry::Supervised)
        }
        _ => Err(invalid("incomplete Recovery bootstrap")),
    }
}

impl Bootstrap {
    /// Called after the child owns the canonical profile lock and has armed.
    pub(crate) fn attach(self, session: Uuid) -> io::Result<UnixStream> {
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
                session,
            },
            deadline,
        )?;
        let reply: Accepted = serde_json::from_slice(&read_frame(&mut stream, deadline)?)
            .map_err(io::Error::other)?;
        if reply.session != session {
            return Err(invalid("Recovery bootstrap session differs"));
        }
        Ok(stream)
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

fn supervise(executable: &Path, args: &[OsString], profile: &Path) -> io::Result<ExitStatus> {
    let private = tempfile::tempdir()?;
    fs::set_permissions(private.path(), fs::Permissions::from_mode(0o700))?;
    let path = private.path().join("ipc");
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let token = Uuid::new_v4();
    let expected_executable = inode(executable)?;
    let mut command = Command::new(executable);
    configure_child(&mut command, args, profile, path.as_os_str(), token);
    let mut child = command.spawn()?;
    let result = await_bootstrap(&listener, &mut child, expected_executable, profile, token);
    let (stream, session) = match result {
        Ok(Some(binding)) => binding,
        Ok(None) => return child.wait(), // Existing-instance forward or early exit.
        Err(error) => {
            let _ = child.wait();
            return Err(error);
        }
    };
    let mut witness = match RecoveryWitness::new(child, profile) {
        Ok(witness) => witness,
        Err((error, mut child)) => {
            drop(stream);
            let _ = child.wait();
            return Err(error);
        }
    };
    let _ = drive_exit(&mut witness, stream, session);
    // Proof, successor scheduling and restart are still held. Reap even
    // when no exit handshake arrived or an attempted handshake failed.
    witness.wait_predecessor()
}

fn await_bootstrap(
    listener: &UnixListener,
    child: &mut Child,
    expected_executable: (u64, u64),
    profile: &Path,
    token: Uuid,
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
            || hello.session.is_nil()
            || !crate::recovery_witness_linux::profile_lock_owned_by(profile, pid)?
        {
            return Err(invalid("Recovery child bootstrap or lock differs"));
        }
        write_frame(
            &mut stream,
            &Accepted {
                session: hello.session,
            },
            deadline,
        )?;
        return Ok(Some((stream, hello.session)));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Recovery bootstrap expired",
    ))
}

fn drive_exit(
    witness: &mut RecoveryWitness,
    mut stream: UnixStream,
    session: Uuid,
) -> io::Result<()> {
    // Wait without starting the exit budget while the predecessor is active.
    loop {
        if witness.predecessor_exited()? {
            return Ok(());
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
                return Ok(());
            }
            break;
        }
        if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
    if witness.begin(&mut stream, session)?
        && witness.accept_work(&mut stream)?
        && witness.release_predecessor(&mut stream)?
    {
        while witness.poll_exit()?.is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graceful_exit::{ExitFence, ExitWork},
        recovery_witness_linux::{monotonic_ns, ExitRequestFrame},
    };

    #[test]
    fn launcher_authenticates_a_direct_child_and_rejects_missing_lock() {
        let executable = std::env::current_exe().unwrap();
        let run = |role: &str| {
            let profile = tempfile::tempdir().unwrap();
            fs::write(profile.path().join("fixture-role"), role).unwrap();
            let args = [
                "--exact",
                "recovery_supervisor_linux::tests::supervised_bootstrap_child",
            ]
            .map(OsString::from);
            let result = supervise(&executable, &args, profile.path());
            assert!(!profile.path().join(".burrata-session-marker.json").exists());
            result
        };
        assert!(run("owns-lock").unwrap().success());
        assert_eq!(
            run("missing-lock").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn supervised_bootstrap_child() {
        if std::env::var_os(BOOT_SOCKET).is_none() {
            return;
        }
        let profile = PathBuf::from(std::env::var_os("BURRATA_APP_DATA").unwrap());
        let Entry::Child(bootstrap) = enter().unwrap() else {
            panic!("expected fixture child")
        };
        let session = Uuid::new_v4();
        let role = fs::read_to_string(profile.join("fixture-role")).unwrap();
        if role == "missing-lock" {
            assert!(bootstrap.attach(session).is_err());
            return;
        }
        let _lock = crate::backup_manager::acquire_profile_lock(&profile).unwrap();
        let mut stream = bootstrap.attach(session).unwrap();
        let fence = ExitFence::new(session);
        let request = ExitRequestFrame::first_at(session, monotonic_ns().unwrap());
        let mut attempt = fence.begin_current().unwrap();
        request.bind(&mut stream, &mut attempt).unwrap();
        attempt
            .coordinate(
                |drained| {
                    let digest = request.prepare(&profile, drained.deadline()).unwrap();
                    let (send, receive) = std::sync::mpsc::channel();
                    send.send(ExitWork {
                        session,
                        witness_attempt: drained.witness_attempt(),
                        checkpoint_committed: true,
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
            )
            .unwrap();
    }
}
