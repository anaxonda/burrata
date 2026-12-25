//! Paired devices this daemon can dial for device sync, and the sync private
//! key. Tokens and the key live in the daemon's credential store (the OS
//! keyring on the desktop, the Keystore-encrypted store on Android, the
//! encrypted file on a headless server); the address list holds no secret.
//! Nothing here is printed or logged, and no secret is a plaintext file.
use burrata_providers::connections::CredentialStore;
use burrata_remote::{Connection, Fingerprint};
use burrata_service::device_sync::{DirPeer, PeerDirectory, SecretStore, SyncPermissions};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    address: String,
    fingerprint: Option<String>,
}

pub struct StoredPeerDirectory {
    data_dir: PathBuf,
    creds: Arc<dyn CredentialStore>,
    write: Mutex<()>,
}

impl StoredPeerDirectory {
    pub fn new(data_dir: &std::path::Path, creds: Arc<dyn CredentialStore>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            creds,
            write: Mutex::new(()),
        }
    }

    /// Read from disk each time, so a pairing made by another process shows up.
    fn entries(&self) -> Vec<Entry> {
        std::fs::read(self.data_dir.join("sync-peers.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
}

impl PeerDirectory for StoredPeerDirectory {
    fn add(
        &self,
        name: &str,
        address: &str,
        fingerprint: Option<&str>,
        token: &str,
    ) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.creds.set(&format!("sync-peer:{id}"), token)?;
        let _guard = self.write.lock().map_err(|_| "busy".to_string())?;
        let mut entries = self.entries();
        entries.push(Entry {
            id: id.clone(),
            name: name.into(),
            address: address.into(),
            fingerprint: fingerprint.map(str::to_owned),
        });
        std::fs::write(
            self.data_dir.join("sync-peers.json"),
            serde_json::to_vec(&entries).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    fn remove(&self, id: &str) {
        let _guard = self.write.lock();
        let mut entries = self.entries();
        entries.retain(|e| e.id != id);
        if let Ok(bytes) = serde_json::to_vec(&entries) {
            let _ = std::fs::write(self.data_dir.join("sync-peers.json"), bytes);
        }
        let _ = self.creds.delete(&format!("sync-peer:{id}"));
    }

    fn set_address(&self, id: &str, address: &str) -> Result<(), String> {
        let _guard = self.write.lock().map_err(|_| "busy".to_string())?;
        let mut entries = self.entries();
        // Only an existing entry changes: an unlinked device is not brought back.
        let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
            return Err("that device is not paired with this one".into());
        };
        entry.address = address.into();
        std::fs::write(
            self.data_dir.join("sync-peers.json"),
            serde_json::to_vec(&entries).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }

    fn list(&self) -> Vec<DirPeer> {
        self.entries()
            .iter()
            .map(|e| DirPeer {
                id: e.id.clone(),
                name: e.name.clone(),
            })
            .collect()
    }

    fn connection(&self, id: &str) -> Option<Connection> {
        let entry = self.entries().into_iter().find(|e| e.id == id)?;
        let token = self.creds.get(&format!("sync-peer:{id}")).ok()??;
        Some(Connection {
            address: entry.address,
            fingerprint: entry.fingerprint.and_then(|f| Fingerprint::parse(&f).ok()),
            token: token.trim().to_owned(),
        })
    }
}

/// The sync private key in the credential store.
pub struct CredentialSecrets(pub Arc<dyn CredentialStore>);

impl SecretStore for CredentialSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        self.0.get(&format!("device-sync:{name}"))
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0.set(&format!("device-sync:{name}"), value)
    }
}

/// Lets a hub vouch a new member in: mints an owner-tier device token.
pub struct OwnerMinter(pub Arc<crate::tokens::TokenStore>);

impl burrata_service::device_sync::TokenMinter for OwnerMinter {
    fn revoke(&self, token_id: &str) -> Result<(), String> {
        match self.0.revoke(token_id) {
            Ok(_) => Ok(()),
            // Already gone is as good as revoked.
            Err(e) if e.starts_with("no token") => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn mint_owner(&self, name: &str) -> Result<(String, String), String> {
        let (info, token) = self.0.create(name, crate::tokens::Tier::Manage)?;
        Ok((info.id, token))
    }

    fn sync_permissions(&self, token_id: &str) -> SyncPermissions {
        self.0
            .list()
            .ok()
            .and_then(|tokens| tokens.into_iter().find(|t| t.id == token_id))
            .filter(|t| {
                t.expires_at
                    .map_or(true, |expires| expires > chrono::Utc::now())
            })
            .map(|t| SyncPermissions {
                library: t.permissions.sync_library,
                connections: t.permissions.sync_connections,
            })
            .unwrap_or_default()
    }

    fn token_age_seconds(&self, token_id: &str) -> Option<i64> {
        self.0
            .list()
            .ok()?
            .into_iter()
            .find(|t| t.id == token_id)
            .map(|t| (chrono::Utc::now() - t.created_at).num_seconds())
    }
}
