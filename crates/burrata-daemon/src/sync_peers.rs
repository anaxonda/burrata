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

const FILE: &str = "sync-peers.json";
/// Token ids still to be revoked here. A file beside the pairings, which no
/// backup carries and no restore replaces.
const REVOCATIONS: &str = "pending-revocations.json";
/// Held across processes (desktop and daemon) while the list is rewritten.
const LOCK_FILE: &str = "sync-peers.lock";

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
    /// The last list that could be read, shown while the file is damaged.
    known: Mutex<Vec<Entry>>,
}

/// Both locks of one read, modify and replace of the list.
struct Writing<'a> {
    file: std::fs::File,
    _thread: std::sync::MutexGuard<'a, ()>,
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl StoredPeerDirectory {
    pub fn new(data_dir: &std::path::Path, creds: Arc<dyn CredentialStore>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            creds,
            write: Mutex::new(()),
            known: Mutex::new(Vec::new()),
        }
    }

    /// The list for reading: the last good one if the file cannot be read
    /// now. Changes still go through `entries`, which refuses then.
    fn view(&self) -> Vec<Entry> {
        let read = self.entries();
        let Ok(mut known) = self.known.lock() else {
            return read.unwrap_or_default();
        };
        if let Ok(entries) = read {
            *known = entries;
        }
        known.clone()
    }

    fn writing(&self) -> Result<Writing<'_>, String> {
        let thread = self.write.lock().map_err(|_| "busy".to_string())?;
        let failed =
            |e: std::io::Error| format!("Cannot lock the list of paired sync devices: {e}");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data_dir.join(LOCK_FILE))
            .map_err(failed)?;
        match file.lock() {
            Ok(()) => {}
            // No file locks on this platform: it also has only one process.
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {}
            Err(e) => return Err(failed(e)),
        }
        Ok(Writing {
            file,
            _thread: thread,
        })
    }

    /// Read from disk each time, so a pairing made by another process shows up.
    /// Only a missing file means that nothing is paired.
    fn entries(&self) -> Result<Vec<Entry>, String> {
        match std::fs::read(self.data_dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                format!("The list of paired sync devices ({FILE} in Burrata's data folder) is damaged. It was left as it is. Restore that file from a backup, or move it away and pair your devices again.")
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(format!(
                "Cannot read the list of paired sync devices ({FILE}): {error}"
            )),
        }
    }

    fn pending(&self) -> Result<Vec<String>, String> {
        match std::fs::read(self.data_dir.join(REVOCATIONS)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| format!("{REVOCATIONS} is damaged and was left as it is")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(format!("Cannot read {REVOCATIONS}: {error}")),
        }
    }

    fn save(&self, entries: &[Entry]) -> Result<(), String> {
        let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
        crate::tokens::write_atomic(&self.data_dir.join(FILE), &bytes)
    }
}

impl PeerDirectory for StoredPeerDirectory {
    fn check(&self) -> Result<(), String> {
        self.entries().map(|_| ())
    }

    fn add(
        &self,
        name: &str,
        address: &str,
        fingerprint: Option<&str>,
        token: &str,
    ) -> Result<String, String> {
        let _guard = self.writing()?;
        let mut entries = self.entries()?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let credential = format!("sync-peer:{id}");
        self.creds.set(&credential, token)?;
        entries.push(Entry {
            id: id.clone(),
            name: name.into(),
            address: address.into(),
            fingerprint: fingerprint.map(str::to_owned),
        });
        if let Err(error) = self.save(&entries) {
            let _ = self.creds.delete(&credential);
            return Err(error);
        }
        Ok(id)
    }

    /// The credential goes only after the entry is gone for good.
    fn remove(&self, id: &str) -> Result<(), String> {
        let _guard = self.writing()?;
        let mut entries = self.entries()?;
        let before = entries.len();
        entries.retain(|e| e.id != id);
        if entries.len() != before {
            self.save(&entries)?;
        }
        self.creds.delete(&format!("sync-peer:{id}"))
    }

    fn set_address(&self, id: &str, address: &str) -> Result<(), String> {
        let _guard = self.writing()?;
        let mut entries = self.entries()?;
        // Only an existing entry changes: an unlinked device is not brought back.
        let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
            return Err("that device is not paired with this one".into());
        };
        entry.address = address.into();
        self.save(&entries)
    }

    fn revocations(&self) -> Result<Vec<String>, String> {
        self.pending()
    }

    fn update_revocations(&self, change: &dyn Fn(&mut Vec<String>)) -> Result<(), String> {
        let _guard = self.writing()?;
        let mut pending = self.pending()?;
        let before = pending.clone();
        change(&mut pending);
        if pending == before {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&pending).map_err(|e| e.to_string())?;
        crate::tokens::write_atomic(&self.data_dir.join(REVOCATIONS), &bytes)
    }

    fn list(&self) -> Vec<DirPeer> {
        self.view()
            .iter()
            .map(|e| DirPeer {
                id: e.id.clone(),
                name: e.name.clone(),
            })
            .collect()
    }

    fn connection(&self, id: &str) -> Option<Connection> {
        let entry = self.view().into_iter().find(|e| e.id == id)?;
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
        self.0.revoke_id(token_id)
    }

    fn mint_owner(&self, name: &str) -> Result<(String, String), String> {
        let (info, token) = self.0.create(name, crate::tokens::Tier::Manage)?;
        Ok((info.id, token))
    }

    fn wait_permissions(&self, token_id: &str) -> Option<(u8, SyncPermissions)> {
        use crate::tokens::{can_hold_sync, Tier};
        let token = self.0.list().ok()?.into_iter().find(|t| t.id == token_id)?;
        if !can_hold_sync(token.tier, &token.name)
            || (token.tier < Tier::Manage && !token.sync_allowed)
            || token.expires_at.is_some_and(|at| at <= chrono::Utc::now())
        {
            return None;
        }
        Some((
            token.tier as u8,
            SyncPermissions {
                library: token.permissions.sync_library,
                connections: token.permissions.sync_connections,
            },
        ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Creds(Mutex<HashMap<String, String>>);
    impl CredentialStore for Creds {
        fn get(&self, p: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(p).cloned())
        }
        fn set(&self, p: &str, s: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(p.into(), s.into());
            Ok(())
        }
        fn delete(&self, p: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(p);
            Ok(())
        }
    }

    /// Audit 14: a damaged list is reported and left alone, never replaced.
    #[test]
    fn a_damaged_peer_list_is_never_treated_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(Creds::default());
        let peers = StoredPeerDirectory::new(dir.path(), creds.clone());
        let first = peers.add("A", "https://192.168.1.2:1", None, "a").unwrap();
        peers.add("B", "https://192.168.1.3:1", None, "b").unwrap();
        let file = dir.path().join("sync-peers.json");
        let whole = std::fs::read(&file).unwrap();
        for damaged in [&whole[..whole.len() / 2], b"".as_slice()] {
            std::fs::write(&file, damaged).unwrap();
            assert!(peers.add("C", "https://192.168.1.4:1", None, "c").is_err());
            assert!(peers.set_address(&first, "https://192.168.1.9:1").is_err());
            assert!(peers.remove(&first).is_err());
            assert!(peers.check().unwrap_err().contains("damaged"));
            assert_eq!(std::fs::read(&file).unwrap(), damaged, "left as it was");
            assert_eq!(
                creds.0.lock().unwrap().len(),
                2,
                "no token lost or orphaned"
            );
        }
        std::fs::write(&file, &whole).unwrap();
        assert_eq!(peers.list().len(), 2);
    }

    #[test]
    fn a_list_damaged_while_running_stays_readable() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(Creds::default());
        let peers = StoredPeerDirectory::new(dir.path(), creds);
        let id = peers.add("A", "https://192.168.1.2:1", None, "a").unwrap();
        assert_eq!(peers.list().len(), 1);
        std::fs::write(dir.path().join(FILE), b"[{").unwrap();
        assert!(peers.check().is_err());
        assert_eq!(peers.list().len(), 1);
        assert!(peers.connection(&id).is_some());
        assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), b"[{");
    }

    /// The desktop and the daemon each hold their own directory on one file.
    #[test]
    fn two_directories_on_one_file_lose_no_update() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(Creds::default());
        let open = || StoredPeerDirectory::new(dir.path(), creds.clone());
        let start = std::sync::Barrier::new(2);
        let kept: Vec<String> = std::thread::scope(|scope| {
            let writers: Vec<_> = ["a", "b"]
                .map(|name| {
                    let (peers, start) = (open(), &start);
                    scope.spawn(move || {
                        start.wait();
                        let mut kept = Vec::new();
                        for i in 0..20 {
                            let id = peers
                                .add(name, "https://192.168.1.2:1", None, name)
                                .unwrap();
                            if i % 2 == 0 {
                                peers.set_address(&id, "https://192.168.1.9:1").unwrap();
                                kept.push(id);
                            } else {
                                peers.remove(&id).unwrap();
                            }
                        }
                        kept
                    })
                })
                .into();
            writers
                .into_iter()
                .flat_map(|writer| writer.join().unwrap())
                .collect()
        });
        let listed = open().list();
        assert_eq!(listed.len(), kept.len());
        for id in kept {
            assert_eq!(
                open().connection(&id).unwrap().address,
                "https://192.168.1.9:1"
            );
        }
    }

    /// A write that fails part way (here: the folder takes no new file) keeps the
    /// complete old list and reports the failure.
    #[cfg(unix)]
    #[test]
    fn a_failed_write_keeps_every_peer_and_its_token() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(Creds::default());
        let peers = StoredPeerDirectory::new(dir.path(), creds.clone());
        let ids: Vec<String> = ["A", "B", "C"]
            .iter()
            .map(|n| peers.add(n, "https://192.168.1.2:1", None, n).unwrap())
            .collect();
        let mode = |mode| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(0o500);
        // Root ignores the mode; there is nothing to observe then.
        if std::fs::write(dir.path().join("probe"), b"").is_err() {
            assert!(peers.set_address(&ids[1], "https://192.168.1.9:1").is_err());
            assert!(peers.add("D", "https://192.168.1.5:1", None, "d").is_err());
            assert!(peers.remove(&ids[0]).is_err());
        }
        mode(0o700);
        assert_eq!(peers.list().len(), 3);
        assert_eq!(creds.0.lock().unwrap().len(), 3);
        assert_eq!(
            peers.connection(&ids[1]).unwrap().address,
            "https://192.168.1.2:1"
        );
        peers.set_address(&ids[1], "https://192.168.1.9:1").unwrap();
        peers.remove(&ids[0]).unwrap();
        assert_eq!(peers.list().len(), 2);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.len() <= 2, "no temporary files stay behind");
    }

    /// A revocation whose write failed is not done until the file says so,
    /// and it never reaches a device by its name.
    #[cfg(unix)]
    #[test]
    fn a_revoke_succeeds_only_once_the_token_is_off_the_disk() {
        use crate::tokens::{Tier, TokenStore};
        use burrata_service::device_sync::TokenMinter;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |mode| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let store = Arc::new(TokenStore::open(dir.path()).unwrap());
        let (info, token) = store.create("phone", Tier::Manage).unwrap();
        let (_, namesake) = store.create(&info.id, Tier::Read).unwrap();
        let minter = OwnerMinter(store);
        mode(0o500);
        // Root ignores the mode; there is nothing to observe then.
        if std::fs::write(dir.path().join("probe"), b"").is_ok() {
            mode(0o700);
            return;
        }
        for _ in 0..3 {
            assert!(minter.revoke(&info.id).is_err());
        }
        drop(minter);
        // Stopped before any write worked: the old file still knows the token.
        let store = Arc::new(TokenStore::open(dir.path()).unwrap());
        assert!(store.authenticate(&token).is_some());
        mode(0o700);
        let minter = OwnerMinter(store);
        minter.revoke(&info.id).unwrap();
        minter.revoke(&info.id).unwrap();
        let reopened = TokenStore::open(dir.path()).unwrap();
        assert!(reopened.authenticate(&token).is_none());
        assert!(reopened.authenticate(&namesake).is_some());
    }
}
