use super::{automation_endpoint, CliError, Endpoint, Globals};
use std::fs::{self, DirBuilder};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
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

impl OwnedDaemon {
    pub(super) fn launch(start: &Start) -> Result<Self, CliError> {
        let executable = match &start.executable {
            Some(path) => path.clone(),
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
        let executable = fs::canonicalize(executable).map_err(|_| {
            CliError::Usage("the daemon executable could not be found; use --daemon PATH".into())
        })?;
        let profile = create_profile(&start.profile)?;
        let mut command = Command::new(executable);
        command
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

    pub(super) fn wait_for_endpoint(
        &mut self,
        options: &Globals,
    ) -> Result<(Endpoint, String), CliError> {
        let start = Instant::now();
        while start.elapsed() < START_TIMEOUT {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    return Err(CliError::Unreachable(format!(
                        "the private daemon exited during startup ({status})"
                    )))
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(CliError::Unreachable(format!(
                        "could not check daemon startup: {}",
                        error.kind()
                    )))
                }
            }
            if let Ok((endpoint, token)) = automation_endpoint(options) {
                if endpoint.host != "127.0.0.1" || endpoint.port == 0 || endpoint.pin.is_some() {
                    return Err(CliError::Unreachable(
                        "the private daemon returned an unexpected discovery address".into(),
                    ));
                }
                return Ok((endpoint, token));
            }
            std::thread::sleep(CHECK_INTERVAL);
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
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn create_profile(path: &Path) -> Result<PathBuf, CliError> {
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
    builder.create(path).map_err(|error| {
        CliError::Usage(if error.kind() == std::io::ErrorKind::AlreadyExists {
            "--start-local requires a new private profile directory".into()
        } else {
            format!(
                "could not create the private profile directory: {}",
                error.kind()
            )
        })
    })?;
    path.canonicalize().map_err(|error| {
        let _ = fs::remove_dir(path);
        CliError::Usage(format!(
            "could not resolve the new profile directory: {}",
            error.kind()
        ))
    })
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
}
