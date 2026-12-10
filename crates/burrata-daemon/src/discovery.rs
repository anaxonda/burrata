//! Discovery files, written like the desktop app's: `automation.json`
//! (full token) and `automation-read.json` (read-only token), each
//! `{"url": ".../automation", "token": "..."}`, owner-readable only. The full
//! token persists across restarts; the read-only token is new on every start.
use crate::http::Tokens;
use std::{net::SocketAddr, path::Path};
use uuid::Uuid;

use burrata_service::discovery::{read_token, write_file};
pub use burrata_service::discovery::{FULL_FILE, READ_FILE};

pub fn load_or_create_tokens(data_dir: &Path) -> Tokens {
    let full = read_token(data_dir, FULL_FILE).unwrap_or_else(|| Uuid::new_v4().to_string());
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
        let ours = read_token(data_dir, name).is_some_and(|stored| &stored == token);
        if ours {
            let _ = std::fs::remove_file(data_dir.join(name));
        }
    }
}
