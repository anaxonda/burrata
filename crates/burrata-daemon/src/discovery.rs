//! Discovery files, written like the desktop app's: `automation.json`
//! (full token) and `automation-read.json` (read-only token), each
//! `{"url": ".../automation", "token": "..."}`, owner-readable only. The full
//! token persists across restarts; the read-only token is new on every start.
use crate::http::Tokens;
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, path::Path};
use uuid::Uuid;

pub const FULL_FILE: &str = "automation.json";
pub const READ_FILE: &str = "automation-read.json";

#[derive(Serialize, Deserialize)]
struct DiscoveryFile {
    url: String,
    token: String,
}

pub fn load_or_create_tokens(data_dir: &Path) -> Tokens {
    let full = std::fs::read(data_dir.join(FULL_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DiscoveryFile>(&bytes).ok())
        .map(|file| file.token)
        .filter(|token| !token.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    Tokens {
        full,
        read_only: Uuid::new_v4().to_string(),
    }
}

pub fn write(data_dir: &Path, addr: SocketAddr, tokens: &Tokens) -> Result<(), String> {
    // A wildcard bind is reachable locally through loopback.
    let host = if addr.ip().is_unspecified() {
        if addr.is_ipv4() {
            "127.0.0.1".to_owned()
        } else {
            "[::1]".to_owned()
        }
    } else if addr.is_ipv6() {
        format!("[{}]", addr.ip())
    } else {
        addr.ip().to_string()
    };
    let url = format!("http://{host}:{}/automation", addr.port());
    write_file(data_dir, FULL_FILE, &url, &tokens.full)?;
    write_file(data_dir, READ_FILE, &url, &tokens.read_only)
}

/// Remove the files this process wrote (only if they still hold its tokens).
pub fn remove(data_dir: &Path, tokens: &Tokens) {
    for (name, token) in [(FULL_FILE, &tokens.full), (READ_FILE, &tokens.read_only)] {
        let path = data_dir.join(name);
        let ours = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<DiscoveryFile>(&bytes).ok())
            .is_some_and(|file| &file.token == token);
        if ours {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn write_file(data_dir: &Path, name: &str, url: &str, token: &str) -> Result<(), String> {
    let payload = serde_json::to_vec(&DiscoveryFile {
        url: url.to_owned(),
        token: token.to_owned(),
    })
    .map_err(|error| error.to_string())?;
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
        #[cfg(windows)]
        if target.exists() {
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}
