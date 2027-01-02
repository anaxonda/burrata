use super::{resolve_endpoint, CliError, Endpoint};
use std::fs::{self, DirBuilder};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(20);
// The daemon drains workers and checkpoints playback before clearing
// discovery. Allow the same deadline as the daemon process lifecycle test.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);
const CHECK_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, PartialEq)]
pub(super) struct Start {
    pub(super) profile: PathBuf,
    pub(super) executable: Option<PathBuf>,
    pub(super) audio: bool,
}

pub(super) struct OwnedDaemon {
    child: Child,
    pub(super) profile: PathBuf,
}

/// `--daemon PATH`, else the daemon next to this program.
pub(super) fn executable(named: Option<&Path>) -> Result<PathBuf, CliError> {
    let executable = match named {
        Some(path) => path.to_owned(),
        None => std::env::current_exe()
            .map_err(|_| {
                CliError::Usage("provide the daemon executable using --daemon PATH".into())
            })?
            .with_file_name(if cfg!(windows) {
                "burrata-daemon.exe"
            } else {
                "burrata-daemon"
            }),
    };
    fs::canonicalize(executable).map_err(|_| {
        CliError::Usage("the daemon executable could not be found; use --daemon PATH".into())
    })
}

impl OwnedDaemon {
    pub(super) fn launch(start: &Start) -> Result<Self, CliError> {
        let executable = executable(start.executable.as_deref())?;
        let profile = create_profile(&start.profile)?;
        let mut command = Command::new(executable);
        command
            .env_remove("BURRATA_DATA_DIR")
            .arg("--data-dir")
            .arg(&profile)
            .args(["--listen", "127.0.0.1:0", "--shutdown-on-stdin-eof"])
            .arg("--secrets-file")
            .arg(profile.join("credentials.enc"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !start.audio {
            command.arg("--no-speakers");
        }
        let child = command.spawn().map_err(|error| {
            let _ = fs::remove_dir(&profile);
            CliError::Unreachable(format!(
                "could not start the private daemon: {}",
                error.kind()
            ))
        })?;
        Ok(Self { child, profile })
    }

    pub(super) fn ensure_running(&mut self) -> Result<(), CliError> {
        match self.child.try_wait() {
            Ok(None) => Ok(()),
            Ok(Some(status)) => Err(CliError::Unreachable(format!(
                "the private daemon exited ({status})"
            ))),
            Err(error) => Err(CliError::Unreachable(format!(
                "could not check private daemon: {}",
                error.kind()
            ))),
        }
    }

    pub(super) fn wait_for_endpoint(
        &mut self,
        read_only: bool,
    ) -> Result<(Endpoint, String), CliError> {
        let file = self.profile.join(if read_only {
            "automation-read.json"
        } else {
            "automation.json"
        });
        let start = Instant::now();
        while start.elapsed() < START_TIMEOUT {
            self.ensure_running()?;
            // Files are published atomically. Only a missing one is pending.
            match fs::symlink_metadata(&file) {
                Ok(metadata) if metadata.is_file() => {
                    let (endpoint, token) = resolve_endpoint(&self.profile, read_only)
                        .map_err(CliError::Unreachable)?;
                    if endpoint.host != "127.0.0.1"
                        || endpoint.base_path != "/automation"
                        || endpoint.port == 0
                        || endpoint.pin.is_some()
                    {
                        return Err(CliError::Unreachable(
                            "the private daemon returned an unexpected discovery address".into(),
                        ));
                    }
                    self.ensure_running()?;
                    return Ok((endpoint, token));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::thread::sleep(CHECK_INTERVAL)
                }
                _ => {
                    return Err(CliError::Unreachable(
                        "invalid private daemon discovery file".into(),
                    ))
                }
            }
        }
        Err(CliError::Unreachable(
            "the private daemon did not publish its endpoint before the startup deadline".into(),
        ))
    }
}

impl Drop for OwnedDaemon {
    fn drop(&mut self) {
        // This stdin pipe belongs only to the child we launched. Its EOF
        // requests graceful shutdown and also works if the parent exits early.
        drop(self.child.stdin.take());
        let start = Instant::now();
        while start.elapsed() < STOP_TIMEOUT {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(CHECK_INTERVAL),
                Err(_) => break,
            }
        }
        // A forced stop may leave stale discovery files. Never erase files
        // here. A successor might already have written its own credentials.
        eprintln!("warning: private daemon did not stop cleanly. Its queue or discovery files may be stale.");
        if self.child.kill().is_ok() {
            let _ = self.child.wait();
        }
    }
}

fn create_profile(path: &Path) -> Result<PathBuf, CliError> {
    let name = path.file_name().ok_or_else(|| {
        CliError::Usage("--start-local requires a new private profile directory".into())
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let path = parent
        .canonicalize()
        .map_err(|_| {
            CliError::Usage("The private profile parent directory must already exist".into())
        })?
        .join(name);
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    // create (rather than create_dir_all) refuses profiles in use, existing
    // empty directories and symlinks, before any process can open their store.
    builder.create(&path).map_err(|error| {
        CliError::Usage(if error.kind() == std::io::ErrorKind::AlreadyExists {
            "--start-local requires a new private profile directory".into()
        } else {
            format!(
                "could not create the private profile directory: {}",
                error.kind()
            )
        })
    })?;
    // Never follow a replacement symlink to another profile.
    if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(CliError::Usage(
            "Could not verify the new private profile directory".into(),
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_profile_is_new_and_never_reuses_an_owner_directory() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("fresh");
        let created = create_profile(&path).unwrap();
        assert_eq!(created, path.canonicalize().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&created).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        assert!(create_profile(&path)
            .unwrap_err()
            .message()
            .contains("new private profile"));
        assert!(create_profile(parent.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_cannot_be_a_symlink_to_an_existing_directory() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("alias");
        std::os::unix::fs::symlink(parent.path(), &path).unwrap();
        assert!(create_profile(&path).is_err());
        assert!(path.is_symlink());
    }

    // A subprocess of this test binary emulates the child's stdin contract.
    // No network, credentials or running daemon are involved.
    #[test]
    fn stdin_child_fixture() {
        if std::env::var_os("BURRATA_CLI_STDIN_FIXTURE").is_none() {
            return;
        }
        std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink()).unwrap();
        fs::write("eof-received", b"closed").unwrap();
    }

    #[test]
    fn owned_discovery_is_local_bound_to_child_and_drop_closes_stdin() {
        let profile = tempfile::tempdir().unwrap();
        let spawn = || OwnedDaemon {
            child: Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "owned_daemon::tests::stdin_child_fixture",
                    "--nocapture",
                ])
                .current_dir(profile.path())
                .env("BURRATA_CLI_STDIN_FIXTURE", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
            profile: profile.path().to_owned(),
        };
        let mut daemon = spawn();
        let file = profile.path().join("automation-read.json");
        fs::write(&file, b"malformed").unwrap();
        assert!(daemon.wait_for_endpoint(true).is_err());
        // An older player's record holds a lasting token: refused at once, never sent.
        fs::write(
            &file,
            br#"{"url":"http://127.0.0.1:1/automation","token":"test-token"}"#,
        )
        .unwrap();
        let refused = daemon.wait_for_endpoint(true).err().unwrap();
        assert!(
            refused
                .message()
                .contains(burrata_core::safe_file::OUTDATED),
            "{refused:?}"
        );
        // The player's own writer: private files, which later writes here keep private.
        let tokens = burrata_daemon::http::Tokens {
            full: "a".repeat(64),
            read_only: "b".repeat(64),
        };
        let address = "127.0.0.1:1".parse().unwrap();
        burrata_daemon::discovery::write(profile.path(), address, &tokens, "server", None).unwrap();
        let record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        for url in ["http://127.0.0.1:1/other", "http://localhost:1/automation"] {
            let mut wrong = record.clone();
            wrong["url"] = url.into();
            fs::write(&file, wrong.to_string()).unwrap();
            assert!(daemon.wait_for_endpoint(true).is_err());
        }
        fs::write(&file, record.to_string()).unwrap();
        assert!(daemon.wait_for_endpoint(true).is_ok());
        drop(daemon);
        assert_eq!(
            fs::read(profile.path().join("eof-received")).unwrap(),
            b"closed"
        );
        let mut stopped = spawn();
        drop(stopped.child.stdin.take());
        assert!(stopped.child.wait().unwrap().success());
        assert!(stopped.wait_for_endpoint(true).is_err());
    }
}
