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
    async fn withdrawal_after_selection_survives_regrant_compaction_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.db");
        let peers = Arc::new(NoPeers::default());
        let sync = service(&path, peers.clone());
        let hub = service(&dir.path().join("hub.db"), peers.clone());
        let id = hub.device_id().unwrap();
        let me = sync.device_id().unwrap();
        let categories = [CATEGORY_CONNECTIONS.to_owned()];
        hub.set_ai_key_enabled(true).unwrap();
        let relay = format!("{}/third", connections::AI);
        hub.store
            .sync_put_local(
                KIND_SEALED,
                &relay,
                &json!({"from":id,"provider":connections::AI,"sealed":"relay"}),
            )
            .unwrap();
        let keys = hub.keys().unwrap();
        sync.pin_member(&id, &keys.public_hex(), &keys.sign_public_hex(), true, 0)
            .unwrap();
        let (records, _) = hub
            .store
            .sync_ops_for(&BTreeMap::new(), &categories, BATCH)
            .unwrap();
        sync.store.sync_apply(&records, &categories).unwrap();
        sync.set_token_minter(Arc::new(Tokens::default()));
        sync.store
            .sync_peer_activate(&id, "Hub", &categories, "responder")
            .unwrap();
        sync.store
            .sync_set_meta(&format!("link:{id}"), "token")
            .unwrap();
        sync.set_ai_key_enabled(true).unwrap();
        let grant = vec![connections::AI.to_owned(), "lastfm".into()];
        sync.allow_hub(&id, grant.clone()).unwrap();
        let ai = format!("{}/{me}/{id}", connections::AI);
        let sibling = format!("lastfm/{id}");
        for (key, provider) in [(&ai, connections::AI), (&sibling, "lastfm")] {
            sync.store
                .sync_put_local(
                    KIND_SEALED,
                    key,
                    &json!({"from":me,"provider":provider,"sealed":"fixture"}),
                )
                .unwrap();
        }
        let (ops, _) = sync
            .store
            .sync_ops_for_peer(&id, &BTreeMap::new(), &categories, BATCH)
            .unwrap();
        let mut request =
            json!({"op":"exchange_v4","protocol":PROTOCOL,"from":me,"vv":{},"ops":ops});
        let carries = |page: &Value, key: &str| {
            page["ops"]
                .as_array()
                .unwrap()
                .iter()
                .any(|op| op["key"] == key && op["deleted"] == false)
        };
        let mut allowed = request.clone();
        sync.release_envelopes(&mut allowed, false).unwrap();
        assert!(carries(&allowed, &ai) && carries(&allowed, &sibling));
        // A grant withdrawn independently of this prepared page must be
        // re-read even if the slot still exists (as on older installations).
        sync.store
            .sync_set_meta(&format!("hubgrant:{id}"), r#"["lastfm"]"#)
            .unwrap();
        let mut restricted = request.clone();
        sync.release_envelopes(&mut restricted, false).unwrap();
        assert!(
            !carries(&restricted, &ai)
                && carries(&restricted, &sibling)
                && carries(&restricted, &relay)
        );
        sync.store
            .sync_set_meta(
                &format!("hubgrant:{id}"),
                &serde_json::to_string(&grant).unwrap(),
            )
            .unwrap();
        sync.before_reply
            .set(Box::new(|service, reply| {
                assert!(reply["ops"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|op| op["payload"]["provider"] == connections::AI));
                service.set_ai_key_enabled(false).unwrap();
            }))
            .ok()
            .unwrap();
        let caller = Caller {
            device_id: "token".into(),
            name: "Hub".into(),
            owner: true,
            connections_only: false,
            local: false,
        };
        let page = json!({"protocol":PROTOCOL,"from":id,"continue":true,"vv":{"@connections-enabled":"~1"},"ops":[]});
        let reply = sync.peer_exchange(&caller, &page).await.unwrap();
        assert!(!carries(&reply, &ai) && carries(&reply, &sibling));
        assert!(carries(&reply, &relay));
        sync.allow_hub(&id, vec![]).unwrap();
        sync.set_connections_enabled(false).unwrap();
        let (withdrawn, _) = sync
            .store
            .sync_ops_for(&BTreeMap::new(), &categories, BATCH)
            .unwrap();
        assert_eq!(
            withdrawn
                .iter()
                .filter(|op| op.kind == KIND_SEALED && op.deleted && op.payload.is_null())
                .count(),
            2
        );
        let mut vv = sync.store.sync_vv().unwrap();
        vv.insert("@connections-enabled".into(), "~1".into());
        sync.store
            .sync_peer_progress(&id, Some(&vv), 0, None)
            .unwrap();
        assert_eq!(sync.store.sync_compact_at(i64::MAX).unwrap(), 2);
        drop(sync);
        let sync = service(&path, peers);
        sync.set_token_minter(Arc::new(Tokens::default()));
        assert!(sync.store.sync_record(KIND_SEALED, &ai).unwrap().is_none());
        assert!(sync
            .store
            .sync_record(KIND_SEALED, &sibling)
            .unwrap()
            .is_none());
        assert!(sync
            .store
            .sync_record(KIND_SEALED, &relay)
            .unwrap()
            .is_some());
        sync.set_connections_enabled(true).unwrap();
        sync.set_ai_key_enabled(true).unwrap();
        sync.allow_hub(&id, grant).unwrap();
        sync.store
            .sync_put_local(
                KIND_SEALED,
                &ai,
                &json!({"from":me,"provider":connections::AI,"sealed":"fresh"}),
            )
            .unwrap();
        sync.release_envelopes(&mut request, false).unwrap();
        assert!(!carries(&request, &ai) && !carries(&request, &sibling));
        assert!(carries(&request, &relay));
    }

    #[tokio::test]
    async fn prepared_relay_pages_recheck_withdrawals_and_preserve_receipt_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let peers = Arc::new(NoPeers::default());
        let sender = service(&dir.path().join("sender.db"), peers.clone());
        let carrier = service(&dir.path().join("carrier.db"), peers.clone());
        let hub = service(&dir.path().join("hub.db"), peers.clone());
        let phone = service(&dir.path().join("phone.db"), peers);
        let categories = [CATEGORY_CONNECTIONS.to_owned()];
        let from = sender.device_id().unwrap();
        let to = phone.device_id().unwrap();
        let via = hub.device_id().unwrap();
        for (device, peer) in [(&hub, &to), (&phone, &via)] {
            device.set_token_minter(Arc::new(Tokens::default()));
            device
                .store
                .sync_peer_activate(peer, "Peer", &categories, "responder")
                .unwrap();
            device
                .store
                .sync_set_meta(&format!("link:{peer}"), "token")
                .unwrap();
        }
        let caller = Caller {
            device_id: "token".into(),
            name: "Peer".into(),
            owner: true,
            connections_only: false,
            local: false,
        };
        let ai = format!("{}/{from}/{to}", connections::AI);
        let sibling = format!("lastfm/{to}");
        let put = |key: &str, provider: &str, body: &str| {
            sender
                .store
                .sync_put_local(
                    KIND_SEALED,
                    key,
                    &json!({"from":from,"provider":provider,"sealed":body}),
                )
                .unwrap();
        };
        let select = |device: &DeviceSyncService| {
            device
                .store
                .sync_ops_for(&BTreeMap::new(), &categories, BATCH)
                .unwrap()
                .0
        };
        put(&ai, connections::AI, "old");
        put(&sibling, "lastfm", "unchanged");
        carrier
            .store
            .sync_apply(&select(&sender), &categories)
            .unwrap();
        hub.store
            .sync_apply(&select(&carrier), &categories)
            .unwrap();
        let mut upload = json!({"protocol":PROTOCOL,"from":via,"continue":true,
            "vv":{"@connections-enabled":"~1"},"ops":select(&hub)});
        let mut replaced = upload.clone();
        let probe = json!({"protocol":PROTOCOL,"from":to,"continue":true,
            "vv":{"@connections-enabled":"~1"},"ops":[]});
        let mut initial = probe.clone();
        initial["continue"] = json!(false);
        initial["more"] = json!(true);
        let waiting = hub.peer_exchange(&caller, &initial).await.unwrap();
        assert_eq!(waiting["more"], true);
        assert!(waiting["ops"]
            .as_array()
            .unwrap()
            .iter()
            .all(|op| op["kind"] != KIND_SEALED));
        sender.set_ai_key_enabled(false).unwrap();
        carrier
            .store
            .sync_apply(&select(&sender), &categories)
            .unwrap();
        let withdrawal = select(&carrier);
        let cats = categories.clone();
        let slot = ai.clone();
        // Inject the carrier's committed page at the selection boundary.
        // Real exchanges now hold the gate continuously through this point.
        hub.before_reply
            .set(Box::new(move |service, page| {
                assert!(page["ops"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|op| op["payload"]["sealed"] == "old"));
                service
                    .store
                    .sync_apply_with(&withdrawal, &cats, false)
                    .unwrap();
                assert!(service
                    .store
                    .sync_record(KIND_SEALED, &slot)
                    .unwrap()
                    .is_none());
            }))
            .ok()
            .unwrap();
        let reply = hub.peer_exchange(&caller, &probe).await.unwrap();
        hub.release_envelopes(&mut upload, false).unwrap();
        for page in [&reply, &upload] {
            assert!(page["ops"]
                .as_array()
                .unwrap()
                .iter()
                .all(|op| op["kind"] != KIND_SEALED));
            assert_eq!(page["more"], true);
        }
        phone.peer_exchange(&caller, &upload).await.unwrap();
        assert!(phone.store.sync_record(KIND_SEALED, &ai).unwrap().is_none());
        // A fresh selection can send the unrelated provider without a live author.
        upload["ops"] = json!(select(&hub));
        hub.release_envelopes(&mut upload, false).unwrap();
        phone.peer_exchange(&caller, &upload).await.unwrap();
        assert!(phone
            .store
            .sync_record(KIND_SEALED, &sibling)
            .unwrap()
            .is_some());
        assert!(phone.store.sync_record(KIND_SEALED, &ai).unwrap().is_none());
        sender.set_ai_key_enabled(true).unwrap();
        put(&ai, connections::AI, "new");
        hub.store.sync_apply(&select(&sender), &categories).unwrap();
        assert!(hub.store.sync_record(KIND_SEALED, &ai).unwrap().is_some());
        hub.release_envelopes(&mut replaced, false).unwrap();
        assert!(!replaced["ops"]
            .as_array()
            .unwrap()
            .iter()
            .any(|op| op["key"] == ai));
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
            .set(Box::new(|service, reply| {
                assert!(reply["ops"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|op| op["kind"] == "note" && op["key"] == "artist|name:x"));
                service.minter.get().unwrap().revoke("token").unwrap();
            }))
            .ok()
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
