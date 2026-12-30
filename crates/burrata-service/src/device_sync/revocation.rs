//! Revoking the access tokens of a replaced or removed device, in whichever
//! token store this device serves from: the hub's own, or the desktop's
//! embedded listener's.
use super::*;

/// The token id of a `link:` or `admit:` note (`token` or `token|expires`).
pub(super) fn token_of(note: &str) -> &str {
    note.split('|').next().unwrap_or_default()
}

fn unrevocable(error: &str) -> String {
    format!("Sign-ins of removed or replaced devices may still work: {error}")
}

impl DeviceSyncService {
    /// The token ids noted for device `id` that no device outside `removed`
    /// uses too, and how many are left out because one does. An error means
    /// unknown: nothing may be forgotten on it.
    pub(super) fn sign_ins_of(
        &self,
        removed: &[String],
        id: &str,
    ) -> Result<(Vec<String>, usize), String> {
        let mut in_use = Vec::new();
        for prefix in ["link:", "admit:"] {
            for key in self.store.sync_meta_keys(prefix)? {
                let other = key.trim_start_matches(prefix).to_owned();
                if removed.contains(&other) || self.store.sync_device_removed(&other)? {
                    continue;
                }
                in_use.extend(self.store.sync_meta(&key)?.map(|n| token_of(&n).to_owned()));
            }
        }
        let mut own = Vec::new();
        for key in [format!("link:{id}"), format!("admit:{id}")] {
            own.extend(
                self.store
                    .sync_meta(&key)?
                    .map(|n| token_of(&n).to_owned())
                    .filter(|token| !token.is_empty()),
            );
        }
        own.dedup();
        let all = own.len();
        own.retain(|token| !in_use.contains(token));
        let shared = all - own.len();
        Ok((own, shared))
    }

    /// How many of `sign_ins` of the removed device `id` still work here.
    pub(super) fn unrevoked(&self, id: &str, sign_ins: &[String]) -> usize {
        let queued = self.peers.revocations().unwrap_or_default();
        let noted: Vec<String> = [format!("link:{id}"), format!("admit:{id}")]
            .iter()
            .filter_map(|key| self.store.sync_meta(key).ok().flatten())
            .map(|n| token_of(&n).to_owned())
            .collect();
        sign_ins
            .iter()
            .filter(|token| queued.contains(token) || noted.contains(token))
            .count()
    }

    /// The store that holds this device's tokens, when one is reachable.
    pub(super) fn revoker(&self) -> Option<Arc<dyn TokenMinter>> {
        self.minter.get().cloned().or_else(|| {
            self.embedded_permissions
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().and_then(std::sync::Weak::upgrade))
        })
    }

    /// Note that a token must go. It stays noted until a revoke worked, also
    /// across restarts, restores and while the listener is off.
    pub(super) fn queue_revocation(&self, token_id: &str) -> Result<(), CommandError> {
        self.peers
            .update_revocations(&|pending| {
                if !pending.iter().any(|id| id == token_id) {
                    pending.push(token_id.to_owned());
                }
            })
            .map_err(|error| {
                eprintln!("burrata: {}", unrevocable(&error));
                fail(error)
            })
    }

    /// Why sign-ins that had to be revoked cannot be read, if they cannot.
    pub fn revocation_problem(&self) -> Option<String> {
        self.peers.revocations().err().map(|e| unrevocable(&e))
    }

    pub(super) fn flush_revocations(&self) {
        let Some(revoker) = self.revoker() else {
            return;
        };
        // Left as it is when unreadable; every later flush tries again.
        let mut done = match self.peers.revocations() {
            Ok(pending) => pending,
            Err(error) => {
                eprintln!("burrata: {}", unrevocable(&error));
                return;
            }
        };
        done.retain(|id| revoker.revoke(id).is_ok());
        if !done.is_empty() {
            let _ = self
                .peers
                .update_revocations(&|pending| pending.retain(|id| !done.contains(id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct NoPeers(Mutex<Vec<String>>);
    impl PeerDirectory for NoPeers {
        fn list(&self) -> Vec<DirPeer> {
            Vec::new()
        }
        fn connection(&self, _: &str) -> Option<Connection> {
            None
        }
        fn add(&self, _: &str, _: &str, _: Option<&str>, _: &str) -> Result<String, String> {
            Err("unused".into())
        }
        fn set_address(&self, _: &str, _: &str) -> Result<(), String> {
            Err("unused".into())
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn revocations(&self) -> Result<Vec<String>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn update_revocations(&self, change: &dyn Fn(&mut Vec<String>)) -> Result<(), String> {
            change(&mut self.0.lock().unwrap());
            Ok(())
        }
    }

    #[derive(Default)]
    struct Tokens(Mutex<Vec<String>>);
    impl TokenMinter for Tokens {
        fn sync_permissions(&self, id: &str) -> SyncPermissions {
            SyncPermissions {
                library: !self.0.lock().unwrap().iter().any(|token| token == id),
                connections: true,
            }
        }
        fn revoke(&self, id: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(id.to_owned());
            Ok(())
        }
        fn mint_owner(&self, _: &str) -> Result<(String, String), String> {
            Err("unused".into())
        }
    }

    fn service(library: &std::path::Path, peers: Arc<NoPeers>) -> Arc<DeviceSyncService> {
        let store =
            Arc::new(Store::open(library, Arc::new(burrata_store::hooks::NoopStoreHooks)).unwrap());
        DeviceSyncService::new(
            store,
            peers,
            Arc::new(MemorySecrets::default()),
            Arc::new(connections::NoConnections),
            "Desktop",
            false,
        )
    }

    #[tokio::test]
    async fn withdrawing_library_after_selection_blocks_the_responder_reply() {
        let dir = tempfile::tempdir().unwrap();
        let sync = service(&dir.path().join("library.db"), Arc::new(NoPeers::default()));
        sync.set_token_minter(Arc::new(Tokens::default()));
        sync.store
            .sync_peer_activate("phone", "Phone", &["library".into()], "responder")
            .unwrap();
        sync.store.sync_set_meta("link:phone", "token").unwrap();
        sync.store
            .set_note("artist", "name:x", "X", "private", None)
            .unwrap();
        sync.store.sync_collect().unwrap();
        sync.before_reply
            .set(|service, reply| {
                assert!(reply["ops"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|op| op["kind"] == "note" && op["key"] == "artist|name:x"));
                service.minter.get().unwrap().revoke("token").unwrap();
            })
            .unwrap();
        let caller = Caller {
            device_id: "token".into(),
            name: "Phone".into(),
            owner: true,
            connections_only: false,
            local: false,
        };
        let page = json!({"protocol":PROTOCOL,"from":"phone","continue":true,
            "vv":{"@library-enabled":"~1"},"ops":[]});
        assert_eq!(
            sync.peer_exchange(&caller, &page)
                .await
                .unwrap_err()
                .message,
            "Sync permissions changed."
        );
    }

    #[test]
    fn a_queued_revocation_outlives_the_library_and_waits_for_the_listener() {
        let dir = tempfile::tempdir().unwrap();
        let peers = Arc::new(NoPeers::default());
        let before = service(&dir.path().join("library.db"), peers.clone());
        before
            .store
            .sync_set_meta("link:phone", "old-link")
            .unwrap();
        before
            .store
            .sync_set_meta("admit:phone", "old-grant|1")
            .unwrap();
        // The listener is off: the replacement goes ahead and remembers.
        before.retire_identity("phone", Some("new-token")).unwrap();
        drop(before);

        // As after a Replace restore: another library, the same device files.
        let after = service(&dir.path().join("restored.db"), peers.clone());
        assert_eq!(peers.revocations().unwrap(), ["old-link", "old-grant"]);
        let tokens = Arc::new(Tokens::default());
        let listener: Arc<dyn TokenMinter> = tokens.clone();
        after.set_embedded_permissions(&listener);
        assert_eq!(*tokens.0.lock().unwrap(), ["old-link", "old-grant"]);
        assert!(peers.revocations().unwrap().is_empty());
    }
    #[tokio::test]
    async fn a_stop_is_only_confirmed_once_the_running_step_has_ended() {
        let dir = tempfile::tempdir().unwrap();
        let sync = service(&dir.path().join("library.db"), Arc::new(NoPeers::default()));
        sync.store
            .sync_peer_activate("phone", "Phone", &["library".into()], "initiator")
            .unwrap();
        let running = sync.stops.admit("phone");
        let step = Arc::clone(&sync.gate).lock_owned().await;
        assert!(sync.stop("phone").await.is_err());
        // Not confirmed, but the exchange already knows and starts no other step.
        assert!(running.step(&sync.store).is_err());
        assert_eq!(
            sync.store.sync_peer("phone").unwrap().unwrap().state,
            "stopped"
        );
        drop(step);
        assert_eq!(sync.stop("phone").await.unwrap()["state"], "stopped");
        // An exchange admitted while the link was stopped ends with the next stop.
        let resuming = sync.stops.admit("phone");
        assert!(resuming.step(&sync.store).is_ok());
        sync.stop("phone").await.unwrap();
        assert!(resuming.step(&sync.store).is_err());
        assert!(sync.stops.admit("other").step(&sync.store).is_ok());
    }
    #[test]
    fn a_sign_in_two_devices_use_is_kept_until_both_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let sync = service(&dir.path().join("library.db"), Arc::new(NoPeers::default()));
        sync.store.sync_set_meta("link:phone", "both").unwrap();
        sync.store.sync_set_meta("link:tablet", "both|1").unwrap();
        let phone = vec!["phone".to_owned()];
        assert_eq!(sync.sign_ins_of(&phone, "phone").unwrap(), (vec![], 1));
        let two = vec!["phone".to_owned(), "tablet".to_owned()];
        assert_eq!(
            sync.sign_ins_of(&two, "phone").unwrap(),
            (vec!["both".to_owned()], 0)
        );
    }
}
