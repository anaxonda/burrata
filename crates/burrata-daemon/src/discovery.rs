//! The daemon's discovery files (see `burrata_service::discovery`), one for the full and
//! one for the read-only access of this process.
use crate::http::Tokens;
use std::{net::SocketAddr, path::Path};

pub use burrata_service::discovery::{FULL_FILE, READ_FILE};
use burrata_service::{
    discovery::{new_credential, remove_own, write_file, write_file_for},
    local_credential::LocalCredential,
};

pub fn new_tokens() -> Tokens {
    Tokens {
        full: new_credential(),
        read_only: new_credential(),
    }
}

/// The address of the listener on this machine.
fn url(addr: SocketAddr) -> String {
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
    format!("http://{host}:{}/automation", addr.port())
}

pub fn write(
    data_dir: &Path,
    addr: SocketAddr,
    tokens: &Tokens,
    identity: &str,
    window: Option<&LocalCredential>,
) -> Result<(), String> {
    let url = url(addr);
    write_file_for(data_dir, FULL_FILE, &url, &tokens.full, identity, window)?;
    write_file(data_dir, READ_FILE, &url, &tokens.read_only, identity)
}

/// Remove the files this process wrote.
pub fn remove(data_dir: &Path, tokens: &Tokens) {
    remove_own(data_dir, FULL_FILE, &tokens.full);
    remove_own(data_dir, READ_FILE, &tokens.read_only);
}
