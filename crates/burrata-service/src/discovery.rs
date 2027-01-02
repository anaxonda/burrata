//! Discovery files (`automation.json`, `automation-read.json`): `{url, token, pid,
//! identity}`, owner-readable only, written atomically once the listener is bound and
//! removed on a clean stop. The token is new at every start and good for that process
//! only, so a left-over file gives away nothing. Shared by the desktop app and the
//! headless daemon.
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

pub const FULL_FILE: &str = "automation.json";
pub const READ_FILE: &str = "automation-read.json";

#[derive(Serialize, Deserialize)]
pub struct DiscoveryFile {
    pub url: String,
    pub token: String,
    /// The process that wrote it.
    #[serde(default)]
    pub pid: u32,
    /// Whose library it serves: `app` or `server`.
    #[serde(default)]
    pub identity: String,
}

/// A value for one process: more than 256 random bits.
pub fn new_credential() -> String {
    (0..3)
        .map(|_| Uuid::new_v4().simple().to_string())
        .collect()
}

/// The non-empty token stored in `data_dir/name`, if any.
pub fn read_token(data_dir: &Path, name: &str) -> Option<String> {
    std::fs::read(data_dir.join(name))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DiscoveryFile>(&bytes).ok())
        .map(|file| file.token)
        .filter(|token| !token.is_empty())
}

pub fn write_file(
    data_dir: &Path,
    name: &str,
    url: &str,
    token: &str,
    identity: &str,
) -> Result<(), String> {
    let payload = serde_json::to_vec(&DiscoveryFile {
        url: url.to_owned(),
        token: token.to_owned(),
        pid: std::process::id(),
        identity: identity.to_owned(),
    })
    .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
    let target = data_dir.join(name);
    let temp = data_dir.join(format!("automation.{}.tmp", Uuid::new_v4()));
    let result = (|| {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(&payload)?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        std::fs::write(&temp, &payload)?;
        std::fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}

/// Remove the file if it is still the one with this token.
pub fn remove_own(data_dir: &Path, name: &str, token: &str) {
    if read_token(data_dir, name).is_some_and(|stored| stored == token) {
        let _ = std::fs::remove_file(data_dir.join(name));
    }
}
