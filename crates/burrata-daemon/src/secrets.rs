//! Daemon secrets kept as owner-only files under `DATA_DIR/secrets/`: the DNS
//! provider API token and the HMAC key for signed asset URLs. Nothing here is
//! ever printed or logged.
use std::path::{Path, PathBuf};

pub const SECRETS_DIR: &str = "secrets";
pub const DNS_TOKEN: &str = "dns-token";
pub const URL_HMAC_KEY: &str = "url-hmac";
/// Environment override for the DNS token (takes precedence over the file).
pub const DNS_TOKEN_ENV: &str = "BURRATA_DNS_API_TOKEN";

pub fn secret_path(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join(SECRETS_DIR).join(name)
}

/// Write `value` to `dir/name` owner-only (0600) via a temporary file and an
/// atomic rename, so a crash never leaves a half-written secret.
pub fn write_owner_only(dir: &Path, name: &str, value: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let path = dir.join(name);
    let temporary = dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        file.write_all(value)
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&temporary, value)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("cannot write {}: {error}", path.display())
    })
}

pub fn write_secret(data_dir: &Path, name: &str, value: &[u8]) -> Result<(), String> {
    let dir = data_dir.join(SECRETS_DIR);
    write_owner_only(&dir, name, value)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn read_secret(data_dir: &Path, name: &str) -> Option<Vec<u8>> {
    let path = secret_path(data_dir, name);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 64 * 1024 {
        return None;
    }
    std::fs::read(path).ok()
}

/// The DNS provider token: environment first, then the secret file.
pub fn dns_token(data_dir: &Path) -> Option<String> {
    let from_env = std::env::var(DNS_TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    from_env.or_else(|| {
        read_secret(data_dir, DNS_TOKEN)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

/// The 32-byte key that signs asset URLs; created on first use.
pub fn url_hmac_key(data_dir: &Path) -> Result<Vec<u8>, String> {
    if let Some(key) = read_secret(data_dir, URL_HMAC_KEY).filter(|key| key.len() >= 32) {
        return Ok(key);
    }
    let mut key = Vec::with_capacity(32);
    key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    write_secret(data_dir, URL_HMAC_KEY, &key)?;
    // Another process could have won the rename; read back what is stored.
    read_secret(data_dir, URL_HMAC_KEY).ok_or_else(|| "cannot read the URL signing key".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_owner_only_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        write_secret(dir.path(), DNS_TOKEN, b" tok \n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(secret_path(dir.path(), DNS_TOKEN))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        if std::env::var_os(DNS_TOKEN_ENV).is_none() {
            assert_eq!(dns_token(dir.path()).as_deref(), Some("tok"));
        }
        let first = url_hmac_key(dir.path()).unwrap();
        assert_eq!(first.len(), 32);
        assert_eq!(url_hmac_key(dir.path()).unwrap(), first);
    }
}
