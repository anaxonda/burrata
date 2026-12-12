//! Paired devices this daemon can dial for device sync, and the sync private
//! key. Tokens and the key live in owner-only files under `DATA_DIR/secrets/`
//! (the headless equivalent of the desktop keyring / Android Keystore); the
//! address list holds no secret. Nothing here is printed or logged.
use burrata_remote::{Connection, Fingerprint};
use burrata_service::device_sync::{DirPeer, PeerDirectory, SecretStore};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    address: String,
    fingerprint: Option<String>,
}

pub struct FilePeerDirectory {
    data_dir: PathBuf,
    entries: Mutex<Vec<Entry>>,
}

impl FilePeerDirectory {
    pub fn open(data_dir: &std::path::Path) -> Self {
        let entries = std::fs::read(data_dir.join("sync-peers.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { data_dir: data_dir.to_path_buf(), entries: Mutex::new(entries) }
    }

    /// Remember a device paired as a client of it (an owner-tier token).
    pub fn add(&self, name: &str, address: &str, fingerprint: Option<&str>, token: &str) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        crate::secrets::write_secret(&self.data_dir, &format!("sync-peer-{id}"), token.as_bytes())?;
        let mut entries = self.entries.lock().map_err(|_| "busy".to_string())?;
        entries.push(Entry {
            id: id.clone(),
            name: name.into(),
            address: address.into(),
            fingerprint: fingerprint.map(str::to_owned),
        });
        std::fs::write(
            self.data_dir.join("sync-peers.json"),
            serde_json::to_vec(&*entries).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }
}

impl PeerDirectory for FilePeerDirectory {
    fn list(&self) -> Vec<DirPeer> {
        self.entries
            .lock()
            .map(|e| e.iter().map(|e| DirPeer { id: e.id.clone(), name: e.name.clone() }).collect())
            .unwrap_or_default()
    }

    fn connection(&self, id: &str) -> Option<Connection> {
        let entry = self.entries.lock().ok()?.iter().find(|e| e.id == id)?.clone();
        let token = String::from_utf8(crate::secrets::read_secret(&self.data_dir, &format!("sync-peer-{id}"))?).ok()?;
        Some(Connection {
            address: entry.address,
            fingerprint: entry.fingerprint.and_then(|f| Fingerprint::parse(&f).ok()),
            token: token.trim().to_owned(),
        })
    }
}

/// The sync private key as an owner-only file.
pub struct FileSecrets(pub PathBuf);

impl SecretStore for FileSecrets {
    fn get(&self, name: &str) -> Option<String> {
        String::from_utf8(crate::secrets::read_secret(&self.0, name)?).ok()
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        crate::secrets::write_secret(&self.0, name, value.as_bytes())
    }
}
