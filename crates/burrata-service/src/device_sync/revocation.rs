//! Revoking the access tokens of a replaced or removed device, in whichever
//! token store this device serves from: the hub's own, or the desktop's
//! embedded listener's.
use super::*;

/// Token ids still to be revoked (a JSON list in the store).
const PENDING: &str = "revoke_pending";

impl DeviceSyncService {
    fn pending_revocations(&self) -> Result<Vec<String>, CommandError> {
        match self.store.sync_meta(PENDING).map_err(fail)? {
            Some(text) => serde_json::from_str(&text).map_err(|e| fail(e.to_string())),
            None => Ok(Vec::new()),
        }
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
    /// across restarts and while the listener is off.
    pub(super) fn queue_revocation(&self, token_id: &str) -> Result<(), CommandError> {
        let _guard = self.revocations.lock().map_err(|_| fail("busy"))?;
        let mut pending = self.pending_revocations()?;
        if !pending.iter().any(|id| id == token_id) {
            pending.push(token_id.to_owned());
            self.store
                .sync_set_meta(PENDING, &json!(pending).to_string())
                .map_err(fail)?;
        }
        Ok(())
    }

    pub(super) fn flush_revocations(&self) {
        let Some(revoker) = self.revoker() else {
            return;
        };
        let Ok(_guard) = self.revocations.lock() else {
            return;
        };
        let Ok(mut pending) = self.pending_revocations() else {
            return;
        };
        let before = pending.len();
        pending.retain(|id| revoker.revoke(id).is_err());
        if pending.len() != before {
            let _ = self
                .store
                .sync_set_meta(PENDING, &json!(pending).to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoPeers;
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
    }

    #[derive(Default)]
    struct Tokens(Mutex<Vec<String>>);
    impl TokenMinter for Tokens {
        fn revoke(&self, id: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(id.to_owned());
            Ok(())
        }
        fn mint_owner(&self, _: &str) -> Result<(String, String), String> {
            Err("unused".into())
        }
    }

    #[test]
    fn replacing_an_identity_revokes_in_the_embedded_store_even_if_it_starts_later() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("library.db"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let service = DeviceSyncService::new(
            store.clone(),
            Arc::new(NoPeers),
            Arc::new(MemorySecrets::default()),
            Arc::new(connections::NoConnections),
            "Desktop",
            false,
        );
        store.sync_set_meta("link:phone", "old-link").unwrap();
        store.sync_set_meta("admit:phone", "old-grant|1").unwrap();
        // The listener is off: the replacement goes ahead and remembers.
        service.retire_identity("phone", Some("new-token")).unwrap();
        assert_eq!(
            service.pending_revocations().unwrap(),
            ["old-link", "old-grant"]
        );

        let tokens = Arc::new(Tokens::default());
        let listener: Arc<dyn TokenMinter> = tokens.clone();
        service.set_embedded_permissions(&listener);
        assert_eq!(*tokens.0.lock().unwrap(), ["old-link", "old-grant"]);
        assert!(service.pending_revocations().unwrap().is_empty());
    }
}
