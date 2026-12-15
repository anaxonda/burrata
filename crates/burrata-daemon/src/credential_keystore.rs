//! Fail-closed connector credential store for hosts that inject their own key (the Android app).
//!
//! The encrypted file store is keyed by the Keystore-unwrapped key the activity passes in
//! (`BURRATA_CREDENTIAL_KEY`). If that key is missing nothing is stored: reads report an error
//! and writes are refused, never a silent fall-back to a key file next to the data. Credentials
//! from the first Android builds (a plaintext `credentials.json`) are imported once, read back
//! through the new store, and only then overwritten and deleted.
//!
//! The encrypted file lives in the app's no-backup directory. An older store that sits in the
//! data directory is moved there under a small journal (`credentials.migration`): copy to a
//! temporary name, rename into place, verify it reads with the key, delete the old file, drop
//! the journal. Every step is repeatable, so a crash at any point resumes on the next start.
use crate::credential_file::{default_path, parse_hex_key, FileCredentialStore};
use burrata_providers::connections::CredentialStore;
use std::{collections::BTreeMap, path::Path, sync::Arc};

const DEFAULT_NAME: &str = "credentials.enc";
const JOURNAL: &str = "credentials.migration";
const UNAVAILABLE: &str =
    "The Android Keystore key is unavailable, so connector credentials cannot be stored or read";

pub struct ExternalKeyCredentialStore {
    inner: Option<FileCredentialStore>,
}

impl ExternalKeyCredentialStore {
    pub fn new(
        files_dir: &Path,
        data_dir: &Path,
        secrets_dir: &Path,
        key_hex: Option<&str>,
    ) -> Arc<Self> {
        let _ = std::fs::create_dir_all(secrets_dir);
        let target = secrets_dir.join(DEFAULT_NAME);
        let inner = key_hex
            .and_then(parse_hex_key)
            .map(|key| FileCredentialStore::new(target.clone()).with_external_key(key));
        let store = Arc::new(Self { inner });
        if store.inner.is_some() {
            let _ = store.migrate_store(&default_path(data_dir), &target, secrets_dir);
            let _ = store.import_plaintext(&files_dir.join("credentials.json"));
        }
        store
    }

    /// Move the encrypted store from `old` to `target` (see the module notes), resuming a
    /// journal left by a crash.
    fn migrate_store(&self, old: &Path, target: &Path, secrets_dir: &Path) -> Result<(), String> {
        let journal = secrets_dir.join(JOURNAL);
        let phase = std::fs::read_to_string(&journal).ok();
        if phase.is_none() && (!old.is_file() || target.is_file()) {
            return Ok(());
        }
        let write_journal =
            |phase: &str| std::fs::write(&journal, phase).map_err(|e| e.to_string());
        if phase.as_deref() != Some("delete") {
            if !old.is_file() && !target.is_file() {
                let _ = std::fs::remove_file(&journal);
                return Ok(());
            }
            if old.is_file() && !target.is_file() {
                write_journal("copy")?;
                let tmp = target.with_extension("enc.tmp");
                std::fs::copy(old, &tmp).map_err(|e| e.to_string())?;
                // Windows requires a write-capable handle to flush the copied file.
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&tmp)
                    .and_then(|file| file.sync_all())
                    .map_err(|e| e.to_string())?;
                std::fs::rename(&tmp, target).map_err(|e| e.to_string())?;
            }
            // The moved store must open with the key before the old copy is touched.
            self.store()?.get("migration-check")?;
            write_journal("delete")?;
        }
        if old.is_file() {
            std::fs::remove_file(old).map_err(|e| e.to_string())?;
        }
        std::fs::remove_file(&journal).map_err(|e| e.to_string())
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

    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let files = root.path().to_path_buf();
        let data = files.join("data");
        let secrets = files.join("no_backup");
        std::fs::create_dir_all(&data).unwrap();
        (root, files, data, secrets)
    }

    #[test]
    fn without_a_key_it_fails_closed_and_writes_no_key_file() {
        let (_root, files, data, secrets) = dirs();
        let store = ExternalKeyCredentialStore::new(&files, &data, &secrets, None);
        assert!(store.set("discogs", "x").is_err());
        assert!(store.get("discogs").is_err());
        assert!(
            !data.join("secrets").exists(),
            "no fallback key or secrets file is created"
        );
    }

    #[test]
    fn plaintext_credentials_are_imported_verified_and_removed() {
        let (_root, files, data, secrets) = dirs();
        let legacy = files.join("credentials.json");
        std::fs::write(&legacy, r#"{"discogs":"old-secret"}"#).unwrap();
        let key = "ab".repeat(32);
        let store = ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("old-secret"));
        assert!(!legacy.exists(), "the plaintext file is gone");
        let again = ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key));
        assert_eq!(again.get("discogs").unwrap().as_deref(), Some("old-secret"));
        // A different key cannot read it.
        let wrong =
            ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&"cd".repeat(32)));
        assert!(wrong.get("discogs").is_err());
    }

    #[test]
    fn an_existing_encrypted_entry_beats_the_plaintext_one() {
        let (_root, files, data, secrets) = dirs();
        let key = "ab".repeat(32);
        ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key))
            .set("discogs", "new")
            .unwrap();
        std::fs::write(files.join("credentials.json"), r#"{"discogs":"old"}"#).unwrap();
        let store = ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("new"));
    }

    #[test]
    fn an_older_store_in_the_data_directory_moves_to_the_no_backup_directory() {
        let (_root, files, data, secrets) = dirs();
        let key = "ab".repeat(32);
        // The old location: a store written under the data directory's default path.
        let old = default_path(&data);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        FileCredentialStore::new(old.clone())
            .with_external_key(parse_hex_key(&key).unwrap())
            .set("discogs", "kept")
            .unwrap();
        let store = ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("kept"));
        assert!(!old.exists(), "the old copy is gone");
        assert!(secrets.join(DEFAULT_NAME).is_file());
        assert!(
            !secrets.join(JOURNAL).exists(),
            "the journal is dropped when done"
        );
    }

    #[test]
    fn a_crash_between_copy_and_delete_resumes() {
        let (_root, files, data, secrets) = dirs();
        let key = "ab".repeat(32);
        let old = default_path(&data);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        FileCredentialStore::new(old.clone())
            .with_external_key(parse_hex_key(&key).unwrap())
            .set("discogs", "kept")
            .unwrap();
        // Crash after the rename: both copies exist and the journal says "delete".
        std::fs::create_dir_all(&secrets).unwrap();
        std::fs::copy(&old, secrets.join(DEFAULT_NAME)).unwrap();
        std::fs::write(secrets.join(JOURNAL), "delete").unwrap();
        let store = ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&key));
        assert_eq!(store.get("discogs").unwrap().as_deref(), Some("kept"));
        assert!(!old.exists());
        assert!(!secrets.join(JOURNAL).exists());
    }

    #[test]
    fn a_wrong_key_keeps_the_old_copy() {
        let (_root, files, data, secrets) = dirs();
        let old = default_path(&data);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        FileCredentialStore::new(old.clone())
            .with_external_key(parse_hex_key(&"ab".repeat(32)).unwrap())
            .set("discogs", "kept")
            .unwrap();
        let store =
            ExternalKeyCredentialStore::new(&files, &data, &secrets, Some(&"cd".repeat(32)));
        assert!(store.get("discogs").is_err());
        assert!(
            old.is_file(),
            "nothing is deleted when the moved store cannot be read"
        );
    }
}
