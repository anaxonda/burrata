//! First delivery through a relay needs the author's consent for this page.
//! The relay can dial an author it paired to. For an inbound-only link the
//! author leaves a bounded long poll after syncing, so no reverse pairing or
//! stored authorization is needed. Only slot names and clocks go upstream.
use super::*;
use std::collections::BTreeSet;
use tokio::sync::{oneshot, Notify};

#[derive(Default)]
pub(super) struct Relay {
    challenges: Mutex<BTreeMap<String, (Instant, String)>>,
    polling: Mutex<BTreeSet<String>>,
    waiting: Mutex<BTreeSet<String>>,
    pending: Mutex<BTreeMap<String, (Value, oneshot::Sender<Value>)>>,
    changed: Notify,
}

fn proof(nonce: &str, key: &str, hlc: &str, signature: &Value) -> String {
    json!(["release", nonce, key, hlc, signature]).to_string()
}

fn addressed(key: &str, peer: &str) -> bool {
    key.rsplit_once('/').is_some_and(|(_, to)| to == peer)
}

pub(super) fn needs_confirmation(page: &Value, peer: &str) -> bool {
    page["ops"].as_array().is_some_and(|ops| {
        ops.iter().any(|op| {
            op["kind"] == KIND_SEALED
                && op["deleted"] == false
                && op["origin"] != op["delivery"][0]
                && addressed(op["key"].as_str().unwrap_or_default(), peer)
        })
    })
}

struct Held<'a>(&'a Mutex<BTreeSet<String>>, String);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

impl DeviceSyncService {
    pub(super) fn next_challenge(
        &self,
        peer: &str,
    ) -> Result<(Option<String>, String), CommandError> {
        let nonce = hex(&ring_random::<24>()?);
        let previous = self
            .relay
            .challenges
            .lock()
            .unwrap()
            .insert(peer.into(), (Instant::now(), nonce.clone()))
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
            .map(|(_, nonce)| nonce);
        Ok((previous, nonce))
    }

    // A receipt covers the whole prefix for one origin and stream. Never
    // acknowledge past a deferred envelope, including on legacy relay pages.
    pub(super) fn check_delivery(
        &self,
        peer: &str,
        nonce: Option<&str>,
        page: &Value,
        ops: &mut Vec<SyncOp>,
    ) -> Result<(), CommandError> {
        if !ops.iter().any(|op| op.kind == KIND_SEALED && !op.deleted) {
            return Ok(());
        }
        let me = self.device_id()?;
        let mut blocked = BTreeSet::new();
        ops.retain(|op| {
            if op.kind != KIND_SEALED || op.deleted || !addressed(&op.key, &me) {
                return op.kind != KIND_SEALED || !blocked.contains(&op.origin);
            }
            let from = op.payload["from"].as_str().unwrap_or_default();
            let ok = from == op.origin
                && (from == peer
                    || nonce.is_some_and(|n| {
                        self.pinned_full(from)
                            .map(|(_, s, _)| s)
                            .or_else(|| self.approved(from).map(|(_, s)| s))
                            .is_some_and(|s| {
                                seal::verify(
                                    &s,
                                    &proof(n, &op.key, &op.hlc, &op.payload["sig"]),
                                    page["releases"][&op.key].as_str().unwrap_or_default(),
                                )
                            })
                    }));
            if !ok {
                blocked.insert(op.origin.clone());
            }
            !blocked.contains(&op.origin)
        });
        Ok(())
    }

    pub(super) fn relay_link(&self, id: &str) -> Result<SyncPeer, CommandError> {
        let link = self.link(id)?;
        if !link.categories.iter().any(|c| c == CATEGORY_CONNECTIONS)
            || !self.peer_connections_allowed(id)?
        {
            return Err(denied(STOPPED));
        }
        Ok(link)
    }

    fn authorize(&self, peer: &str, q: &Value) -> Result<Value, CommandError> {
        self.relay_link(peer)?;
        let nonce = q["nonce"]
            .as_str()
            .filter(|s| s.len() == 48)
            .ok_or_else(|| fail(STOPPED))?;
        let slots = q["slots"]
            .as_object()
            .filter(|s| s.len() <= BATCH)
            .ok_or_else(|| fail(STOPPED))?;
        let me = self.device_id()?;
        let keys = self.keys()?;
        let mut ops = Vec::new();
        for (key, clock) in slots {
            if let Some((hlc, payload)) = self.store.sync_record(KIND_SEALED, key).map_err(fail)? {
                if payload["from"] == me && *clock == hlc {
                    ops.push(json!({"kind":KIND_SEALED,"key":key,"hlc":hlc,"origin":me,"deleted":false,"payload":payload}));
                }
            }
        }
        let mut page = json!({"ops":ops});
        self.release_envelopes(&mut page)?;
        let mut signatures = json!({});
        for op in page["ops"].as_array().unwrap() {
            let key = op["key"].as_str().unwrap();
            signatures[key] = json!(keys.sign(&proof(
                nonce,
                key,
                op["hlc"].as_str().unwrap(),
                &op["payload"]["sig"]
            )));
        }
        Ok(signatures)
    }

    pub(super) async fn relay_call(
        &self,
        caller: &Caller,
        a: &Value,
    ) -> Result<Value, CommandError> {
        let id = a["from"].as_str().unwrap_or_default();
        self.require_link_owner(caller, id)?;
        self.relay_link(id)?;
        match a["op"].as_str() {
            Some("sealed_check") => self.authorize(id, a),
            Some("sealed_answer") => {
                let mut pending = self.relay.pending.lock().unwrap();
                if pending
                    .get(id)
                    .is_some_and(|(q, _)| q["nonce"] == a["nonce"])
                {
                    if let Some((_, tx)) = pending.remove(id) {
                        let _ = tx.send(a["releases"].clone());
                    }
                }
                Ok(json!({}))
            }
            _ => {
                let _held = {
                    let mut waiting = self.relay.waiting.lock().unwrap();
                    if waiting.len() >= 32 || !waiting.insert(id.to_owned()) {
                        return Err(fail("busy"));
                    }
                    Held(&self.relay.waiting, id.to_owned())
                };
                let wait = async {
                    loop {
                        let changed = self.relay.changed.notified();
                        if let Some((q, _)) = self
                            .relay
                            .pending
                            .lock()
                            .unwrap()
                            .get(id)
                            .filter(|(_, tx)| !tx.is_closed())
                        {
                            break q.clone();
                        }
                        changed.await;
                    }
                };
                let q = tokio::time::timeout(Duration::from_secs(45), wait)
                    .await
                    .unwrap_or(json!({}));
                self.require_link_owner(caller, id)?;
                self.relay_link(id)?;
                Ok(q)
            }
        }
    }

    pub(super) fn listen_for_delivery(&self, peer: &str, client: RemoteClient) {
        let Ok(me) = self.device_id() else { return };
        if !self.relay.polling.lock().unwrap().insert(peer.into()) {
            return;
        }
        let weak = self.service.clone();
        let peer = peer.to_owned();
        let running = self.stops.admit(&peer);
        tokio::spawn(async move {
            let client = client.with_call_timeout(Duration::from_secs(50));
            loop {
                let Some(Ok(q)) = running
                    .call(&client, json!({"op":"sealed_wait","from":me}))
                    .await
                else {
                    break;
                };
                if q["nonce"].is_null() {
                    break;
                }
                let Some(sync) = weak.upgrade() else { return };
                let releases = sync.authorize(&peer, &q).unwrap_or(json!({}));
                drop(sync);
                let answer =
                    json!({"op":"sealed_answer","from":me,"nonce":q["nonce"],"releases":releases});
                if !matches!(running.call(&client, answer).await, Some(Ok(_))) {
                    break;
                }
            }
            if let Some(sync) = weak.upgrade() {
                sync.relay.polling.lock().unwrap().remove(&peer);
            }
        });
    }

    async fn ask_author(&self, from: &str, q: Value) -> Option<Value> {
        let link = self.relay_link(from).ok()?;
        if link.role == "initiator" {
            let dir = self.store.sync_meta(&format!("peer_ref:{from}")).ok()??;
            return self
                .dial(&dir)
                .ok()?
                .call_tool("device_sync_peer", q)
                .await
                .ok();
        }
        let (tx, rx) = oneshot::channel();
        self.relay
            .pending
            .lock()
            .unwrap()
            .insert(from.into(), (q, tx));
        self.relay.changed.notify_waiters();
        rx.await.ok()
    }

    pub(super) async fn confirm_delivery(
        &self,
        peer: &str,
        nonce: &Value,
        page: &mut Value,
    ) -> Result<(), CommandError> {
        let me = self.device_id()?;
        let mut requests = BTreeMap::new();
        for op in page["ops"].as_array().unwrap() {
            let key = op["key"].as_str().unwrap_or_default();
            if op["kind"] == KIND_SEALED
                && op["deleted"] == false
                && op["origin"] != me
                && addressed(key, peer)
            {
                let from = op["origin"].as_str().unwrap_or_default();
                requests.entry(from.to_owned()).or_insert_with(|| json!({}))[key] =
                    op["hlc"].clone();
            }
        }
        if requests.is_empty() {
            return Ok(());
        }
        let mut releases = json!({});
        if nonce.as_str().is_some_and(|n| n.len() == 48) {
            let mut replies = stream::iter(requests)
                .map(|(from, slots)| {
                    let q = json!({"op":"sealed_check","from":me,"nonce":nonce,"slots":slots});
                    async move {
                        let answer = self.ask_author(&from, q).await;
                        (from, answer)
                    }
                })
                .buffer_unordered(8);
            let collect = async {
                while let Some((from, answer)) = replies.next().await {
                    if let Some(Value::Object(map)) = answer {
                        for (key, sig) in map {
                            releases[&key] = json!([from, sig]);
                        }
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), collect).await;
        }
        let mut blocked = BTreeSet::new();
        let mut proofs = json!({});
        page["ops"].as_array_mut().unwrap().retain(|op| {
            if op["kind"] != KIND_SEALED {
                return true;
            }
            let from = op["origin"].as_str().unwrap_or_default();
            let key = op["key"].as_str().unwrap_or_default();
            if from != me && op["deleted"] == false && addressed(key, peer) {
                if releases[key][0] != from || op["payload"]["from"] != from {
                    blocked.insert(from.to_owned());
                } else {
                    proofs[key] = releases[key][1].clone();
                }
            }
            !blocked.contains(from)
        });
        page["releases"] = proofs;
        Ok(())
    }
}
