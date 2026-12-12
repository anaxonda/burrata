//! Fail-closed connector credential store for hosts that inject their own key (the Android app).
//!
//! The encrypted file store is keyed by the Keystore-unwrapped key the activity passes in
//! (`BURRATA_CREDENTIAL_KEY`). If that key is missing nothing is stored: reads report an error
//! and writes are refused, never a silent fall-back to a key file next to the data. Credentials
//! from the first Android builds (a plaintext `credentials.json`) are imported once, read back
//! through the new store, and only then overwritten and deleted.
use crate::credential_file::{default_path, parse_hex_key, FileCredentialStore};
use burrata_providers::connections::CredentialStore;
use std::{collections::BTreeMap, path::Path, sync::Arc};

const UNAVAILABLE: &str =
    "The Android Keystore key is unavailable, so connector credentials cannot be stored or read";

pub struct ExternalKeyCredentialStore {
    inner: Option<FileCredentialStore>,
}

impl ExternalKeyCredentialStore {
    pub fn new(files_dir: &Path, data_dir: &Path, key_hex: Option<&str>) -> Arc<Self> {
        let inner = key_hex
            .and_then(parse_hex_key)
            .map(|key| FileCredentialStore::new(default_path(data_dir)).with_external_key(key));
        let store = Arc::new(Self { inner });
        if store.inner.is_some() {
            let _ = store.import_plaintext(&files_dir.join("credentials.json"));
        }
        store
    }

    /// Move secrets out of the legacy plaintext file: write, verify by reading back, then wipe.
    fn import_plaintext(&self, legacy: &Path) -> Result<(), String> {
        let text = match std::fs::read_to_string(legacy) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let map: BTreeMap<String, String> =
            serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let inner = self.inner.as_ref().ok_or(UNAVAILABLE)?;
        for (provider, secret) in &map {
            // An entry already in the encrypted store wins (it is newer than the plaintext file).
            if inner.get(provider)?.is_none() {
                inner.set(provider, secret)?;
            }
            if inner.get(provider)?.is_none() {
                return Err(
                    "credential import could not be verified; the legacy file is kept".into(),
                );
            }
        }
        // Overwrite before unlinking so the plaintext does not linger in a reused block.
        let zeros = vec![0u8; text.len()];
        let _ = std::fs::write(legacy, zeros);
        std::fs::remove_file(legacy).map_err(|e| e.to_string())
    }

    fn store(&self) -> Result<&FileCredentialStore, String> {
        self.inner.as_ref().ok_or_else(|| UNAVAILABLE.to_string())
    }
}

impl CredentialStore for ExternalKeyCredentialStore {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        self.store()?.get(provider)
    }
    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        self.store()?.set(provider, secret)
    }
    fn delete(&self, provider: &str) -> Result<(), String> {
        self.store()?.delete(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let files = root.path().to_path_buf();
        let data = files.join("data");
        std::fs::create_dir_all(&data).unwrap();
        (root, files, data)
    }

    #[test]
    fn without_a_key_it_fails_closed_and_writes_no_key_file() {
        let (_root, files, data) = dirs();
        let store = ExternalKeyCredentialStore::new(&files, &data, None);
        assert!(store.set("discogs", "x").is_err());
        assert!(store.get("discogs").is_err());
        assert!(
            !data.join("secrets").exists(),
            "no fallback key or secrets file is created"
        );
    }

    #[test]
    fn plaintext_credentials_are_imported_verified_and_removed() {
        let (_root, files, data) = dirs();
        let legacy = files.join("credentials.json");
        std::fs::write(&legacy, r#"{"discogs":"old-secret"}"#).unwrap();
        let key = "ab".repeat(32);
        let store = ExternalKeyCredentialStore::new(&files, &data, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("old-secret"));
        assert!(!legacy.exists(), "the plaintext file is gone");
        let again = ExternalKeyCredentialStore::new(&files, &data, Some(&key));
        assert_eq!(again.get("discogs").unwrap().as_deref(), Some("old-secret"));
        // A different key cannot read it.
        let wrong = ExternalKeyCredentialStore::new(&files, &data, Some(&"cd".repeat(32)));
        assert!(wrong.get("discogs").is_err());
    }

    #[test]
    fn an_existing_encrypted_entry_beats_the_plaintext_one() {
        let (_root, files, data) = dirs();
        let key = "ab".repeat(32);
        ExternalKeyCredentialStore::new(&files, &data, Some(&key))
            .set("discogs", "new")
            .unwrap();
        std::fs::write(files.join("credentials.json"), r#"{"discogs":"old"}"#).unwrap();
        let store = ExternalKeyCredentialStore::new(&files, &data, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("new"));
    }
}
