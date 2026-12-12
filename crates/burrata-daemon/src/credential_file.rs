//! File-based credential store for hosts without a usable OS keyring (a
//! headless server whose Secret Service is locked or absent).
//!
//! Connector keys (Lidarr, Jellyfin, slskd, Discogs, ...) live in one file,
//! `DATA_DIR/secrets/credentials.enc` (0600), encrypted at rest with
//! ChaCha20-Poly1305 under a random 32-byte key kept in a separate 0600 file
//! (`credentials.key`, next to it). The encryption keeps the secrets out of
//! backups, copies and casual `cat`; it is not a defence against someone who
//! can read both files as the daemon's user. Nothing here is ever logged;
//! errors never include secret values.
use crate::secrets::write_owner_only;
use burrata_providers::connections::CredentialStore;
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const DEFAULT_FILE: &str = "credentials.enc";
const KEY_SUFFIX: &str = "key";
const MAGIC: &[u8] = b"BRCF1";

pub struct FileCredentialStore {
    path: PathBuf,
    key_path: PathBuf,
    lock: Mutex<()>,
}

/// `DATA_DIR/secrets/credentials.enc`.
pub fn default_path(data_dir: &Path) -> PathBuf {
    crate::secrets::secret_path(data_dir, DEFAULT_FILE)
}

impl FileCredentialStore {
    /// The key file is `<path>.key` (`credentials.enc.key`).
    pub fn new(path: PathBuf) -> Self {
        let mut key_name = path.file_name().unwrap_or_default().to_os_string();
        key_name.push(".");
        key_name.push(KEY_SUFFIX);
        let key_path = path.with_file_name(key_name);
        Self {
            path,
            key_path,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn split(path: &Path) -> Result<(&Path, String), String> {
        let dir = path
            .parent()
            .ok_or("the credentials path has no directory")?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("the credentials path has no file name")?
            .to_owned();
        Ok((dir, name))
    }

    fn key(&self, create: bool) -> Result<Option<LessSafeKey>, String> {
        let bytes = match std::fs::read(&self.key_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                let mut bytes = vec![0u8; 32];
                SystemRandom::new()
                    .fill(&mut bytes)
                    .map_err(|_| "cannot generate a credential key")?;
                let (dir, name) = Self::split(&self.key_path)?;
                write_owner_only(dir, &name, &bytes)?;
                // Another process could have won the rename; use what is stored.
                std::fs::read(&self.key_path)
                    .map_err(|error| format!("cannot read the credential key: {error}"))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot read the credential key: {error}")),
        };
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &bytes)
            .map_err(|_| "the credential key file is not a valid 32-byte key".to_owned())?;
        Ok(Some(LessSafeKey::new(unbound)))
    }

    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new())
            }
            Err(error) => return Err(format!("cannot read the credentials file: {error}")),
        };
        let header = MAGIC.len() + NONCE_LEN;
        if data.len() < header || &data[..MAGIC.len()] != MAGIC {
            return Err("the credentials file is not in the expected format".into());
        }
        let key = self.key(false)?.ok_or(
            "the credentials file exists but its key file is missing; the stored credentials cannot be read",
        )?;
        let nonce = Nonce::try_assume_unique_for_key(&data[MAGIC.len()..header])
            .map_err(|_| "the credentials file is damaged")?;
        let mut buffer = data[header..].to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(MAGIC), &mut buffer)
            .map_err(|_| "the credentials file cannot be decrypted (wrong key or damaged file)")?;
        serde_json::from_slice(plain).map_err(|_| "the credentials file is damaged".to_owned())
    }

    fn save(&self, map: &BTreeMap<String, String>) -> Result<(), String> {
        // Only a directory this call creates is ours to restrict: a custom
        // path may sit in a shared directory that other services use.
        let dir_existed = self.path.parent().is_none_or(|dir| dir.exists());
        let key = self.key(true)?.ok_or("no credential key")?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| "cannot generate a nonce")?;
        let mut buffer = serde_json::to_vec(map).map_err(|error| error.to_string())?;
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(MAGIC),
            &mut buffer,
        )
        .map_err(|_| "cannot encrypt the credentials")?;
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + buffer.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&buffer);
        let (dir, name) = Self::split(&self.path)?;
        write_owner_only(dir, &name, &out)?;
        #[cfg(unix)]
        if !dir_existed {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }
}

impl CredentialStore for FileCredentialStore {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load()?.get(provider).cloned())
    }

    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        map.insert(provider.to_owned(), secret.to_owned());
        self.save(&map)
    }

    fn delete(&self, provider: &str) -> Result<(), String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        if map.remove(provider).is_some() {
            self.save(&map)?;
        }
        Ok(())
    }
}

/// Whether the OS keyring accepts a write and a read right now. A locked
/// Secret Service, a missing D-Bus session or an absent keyring all say no.
pub fn os_keyring_usable() -> bool {
    let store = burrata_providers::connections::os_credential_store();
    const PROBE: &str = "daemon-keyring-probe";
    let ok = store.set(PROBE, "probe").is_ok() && matches!(store.get(PROBE), Ok(Some(_)));
    let _ = store.delete(PROBE);
    ok
}

/// Picks its backend on first use, so a daemon that never stores a connector
/// credential never touches the OS keyring: the keyring when it accepts a
/// write and a read, otherwise the encrypted file under the data directory.
pub struct AutoCredentialStore {
    data_dir: PathBuf,
    inner: std::sync::OnceLock<std::sync::Arc<dyn CredentialStore>>,
}

impl AutoCredentialStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            inner: std::sync::OnceLock::new(),
        }
    }

    fn backend(&self) -> &dyn CredentialStore {
        self.inner
            .get_or_init(|| {
                if os_keyring_usable() {
                    return burrata_providers::connections::os_credential_store();
                }
                let path = default_path(&self.data_dir);
                eprintln!(
                    "burrata-daemon: the OS keyring is not usable; connector credentials are kept encrypted in {} (key in a separate owner-only file)",
                    path.display()
                );
                std::sync::Arc::new(FileCredentialStore::new(path))
            })
            .as_ref()
    }
}

impl CredentialStore for AutoCredentialStore {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        self.backend().get(provider)
    }
    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        self.backend().set(provider, secret)
    }
    fn delete(&self, provider: &str) -> Result<(), String> {
        self.backend().delete(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_encrypted_and_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets").join(DEFAULT_FILE);
        let store = FileCredentialStore::new(path.clone());
        assert_eq!(store.get("lidarr").unwrap(), None);
        store.set("lidarr", "super-secret-key-123").unwrap();
        store.set("jellyfin", "other").unwrap();
        assert_eq!(
            store.get("lidarr").unwrap().as_deref(),
            Some("super-secret-key-123")
        );
        // A fresh instance (daemon restart) reads the same values.
        let again = FileCredentialStore::new(path.clone());
        assert_eq!(again.get("jellyfin").unwrap().as_deref(), Some("other"));
        let raw = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("super-secret-key-123"));
        assert!(!String::from_utf8_lossy(&raw).contains("lidarr"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [&path, &store.key_path] {
                let mode = std::fs::metadata(file).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{}", file.display());
            }
        }
        store.delete("lidarr").unwrap();
        assert_eq!(again.get("lidarr").unwrap(), None);
        assert_eq!(again.get("jellyfin").unwrap().as_deref(), Some("other"));
        store.delete("missing").unwrap();
    }

    #[test]
    fn tampering_or_a_missing_key_is_an_error_not_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DEFAULT_FILE);
        let store = FileCredentialStore::new(path.clone());
        store.set("slskd", "k").unwrap();
        let mut raw = std::fs::read(&path).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &raw).unwrap();
        let error = store.get("slskd").unwrap_err();
        assert!(error.contains("cannot be decrypted"), "{error}");
        store.set("slskd", "k").unwrap_err();
        std::fs::remove_file(&path).unwrap();
        store.set("slskd", "k").unwrap();
        std::fs::remove_file(&store.key_path).unwrap();
        assert!(store
            .get("slskd")
            .unwrap_err()
            .contains("key file is missing"));
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_shared_directory_keeps_its_mode_and_a_new_one_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o750)).unwrap();
        FileCredentialStore::new(shared.join(DEFAULT_FILE))
            .set("slskd", "k")
            .unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&shared), 0o750, "an existing directory is not ours");
        assert_eq!(mode(&shared.join(DEFAULT_FILE)), 0o600);
        let fresh = root.path().join("fresh");
        FileCredentialStore::new(fresh.join(DEFAULT_FILE))
            .set("slskd", "k")
            .unwrap();
        assert_eq!(mode(&fresh), 0o700);
    }
}
