//! The engine owns its durable native queue. Bind party authority to the
//! exact occurrence/track pairs. Never deserialize a native source from here.
use super::*;
use crate::tokens::write_atomic;
use burrata_engine::playback::PlaybackService;
use ring::hmac;
use serde::{Deserializer, Serializer};
use std::{fs, path::PathBuf};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

// Older checkpoints may omit aiMatching and beats. Keep rejecting
// incomplete permission records for all other fields.
pub(super) fn rules<'de, D: Deserializer<'de>>(d: D) -> Result<PartySettings, D::Error> {
    let mut value = Value::deserialize(d)?;
    if let Some(object) = value.as_object_mut() {
        object.entry("lyrics").or_insert(json!(true));
        object.entry("catalogPages").or_insert(json!(true));
        object.entry("beats").or_insert(json!(false));
        object.entry("aiMatching").or_insert(json!(true));
    }
    let mut rules = PartySettings::default();
    let patch = value
        .as_object()
        .ok_or_else(|| serde::de::Error::custom("invalid party settings"))?;
    rules.apply(patch).map_err(serde::de::Error::custom)?;
    if json!(rules) != value {
        return Err(serde::de::Error::custom("incomplete party settings"));
    }
    Ok(rules)
}

pub(super) fn history<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Logged>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum History {
        Plays(Vec<Logged>),
        Legacy {
            log: Vec<Logged>,
            index: HashMap<String, usize>,
        },
    }
    match History::deserialize(d)? {
        History::Plays(rows) => Ok(rows),
        History::Legacy { mut log, index } => {
            for (entry, at) in index {
                log.get_mut(at)
                    .ok_or_else(|| serde::de::Error::custom("invalid party history"))?
                    .entry_id = entry;
            }
            // Old guest rows were logged on addition, without evidence of a start.
            // Keep engine observations and recover future attribution from items.
            log.retain(|row| row.added_by.is_none());
            Ok(log)
        }
    }
}
pub(super) mod age {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Instant, s: S) -> Result<S::Ok, S::Error> {
        v.elapsed().serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Instant, D::Error> {
        Instant::now()
            .checked_sub(Duration::deserialize(d)?)
            .ok_or_else(|| serde::de::Error::custom("invalid age"))
    }
}
pub(super) mod optional_age {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Option<Instant>, s: S) -> Result<S::Ok, S::Error> {
        v.map(|i| i.elapsed()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Instant>, D::Error> {
        Option::<Duration>::deserialize(d)?
            .map(|age| {
                Instant::now()
                    .checked_sub(age)
                    .ok_or_else(|| serde::de::Error::custom("invalid age"))
            })
            .transpose()
    }
}

pub(super) struct Journal {
    path: PathBuf,
    key: hmac::Key,
    engine: Arc<PlaybackService>,
    store: Arc<burrata_store::storage::Store>,
}

impl Journal {
    fn open(
        web: &Web,
        engine: Arc<PlaybackService>,
        store: Arc<burrata_store::storage::Store>,
    ) -> Option<Self> {
        let path = web.data_dir.join("party-v1.bin");
        let key_path = web.data_dir.join("party-v1.key");
        let bytes = match fs::read(&key_path) {
            Ok(bytes) if bytes.len() == 32 => bytes,
            _ => {
                let mut bytes = vec![0; 32];
                ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
                    .ok()?;
                write_atomic(&key_path, &bytes).ok()?;
                bytes
            }
        };
        Some(Self {
            path,
            key: hmac::Key::new(hmac::HMAC_SHA256, &bytes),
            engine,
            store,
        })
    }

    /// Name the server output's songs, so their guest listings are kept while they are queued.
    fn pin(&self, a: Option<&Active>) -> Result<(), String> {
        let ids: Vec<&str> = a
            .and_then(|a| a.output.as_ref())
            .into_iter()
            .flat_map(|out| out.rows.iter())
            .filter_map(|row| row["track"]["id"].as_str())
            .collect();
        let value = json!(ids);
        let kept = self
            .store
            .get_json_preference(burrata_store::storage::GUEST_PARTY_SONGS)?;
        if kept.as_ref() != Some(&value) && (kept.is_some() || !ids.is_empty()) {
            self.store
                .set_json_preference(burrata_store::storage::GUEST_PARTY_SONGS, &value)?;
        }
        Ok(())
    }

    fn save(&self, a: &Active) -> Result<(), String> {
        self.pin(Some(a))?;
        let queue = if a.output.is_none() {
            self.engine.flush_checkpoint_for_exit();
            self.engine.party_queue_identity()
        } else {
            Vec::new()
        };
        let mut bytes = serde_json::to_vec(&(a, queue)).map_err(|e| e.to_string())?;
        let tag = hmac::sign(&self.key, &bytes);
        bytes.extend_from_slice(tag.as_ref());
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Party is too large to save".into());
        }
        write_atomic(&self.path, &bytes)
    }

    async fn read(&self, ctx: &ServiceCtx, b: &Bound) -> Option<Active> {
        use std::io::Read;
        let mut bytes = Vec::new();
        fs::File::open(&self.path)
            .ok()?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let (body, tag) = bytes.split_at(bytes.len().checked_sub(32)?);
        hmac::verify(&self.key, body, tag).ok()?;
        let (mut a, queue): (Active, Vec<(String, String)>) = serde_json::from_slice(body).ok()?;
        let now = now_unix();
        let left = a.code_expires_at.checked_sub(now)?;
        let defaults = load_with_beats(
            ctx,
            b.devices
                .guest_policy()
                .unwrap_or_else(crate::guest_access::GuestPermissions::new_guest_default)
                .beats,
        )
        .ok()?;
        a.rules.ai_matching = defaults.ai_matching;
        a.rules.beats = defaults.beats;
        a.rules.catalog_pages = defaults.catalog_pages;
        a.rules.lyrics = defaults.lyrics;
        if a.rules.library_access != defaults.library_access
            || a.started_at > now
            || uuid::Uuid::parse_str(&a.id).is_err()
            || a.items.values().any(|i| {
                sanitize_name(&i.name).as_ref() != Some(&i.name)
                    || matches!(name_key(&i.name).as_str(), "host" | "server")
                    || a.guests.get(&i.device_id).is_some_and(|g| g.name != i.name)
            })
            || a.starter
                .as_ref()
                .is_some_and(|id| !a.guests.contains_key(id))
            || a.guests.len() > MAX_GUESTS
            || a.recent.len() > RECENT_ADDS
            || a.blocked_clients
                .iter()
                .any(|c| sanitize_client(Some(c)).as_ref() != Some(c))
            || a.votes.iter().any(|id| !a.guests.contains_key(id))
            || a.host
                .iter()
                .chain(&a.speaker)
                .any(|id| id != "server" && !a.guests.contains_key(id))
            || (a.speaker.as_deref() == Some("server")) != a.output.is_none()
            || a.revision >= 1 << 52
            || a.seq >= 1 << 52
            || a.blocked == u32::MAX
        {
            return None;
        }
        let live = b.devices.list().ok()?;
        let mut names = HashSet::new();
        for (id, g) in &a.guests {
            let token = live.iter().find(|t| t.id == *id)?;
            if token.expires_at.is_some_and(|t| t <= chrono::Utc::now())
                || g.joined_at > now
                || g.adds == u32::MAX
                || sanitize_name(&g.name).as_ref() != Some(&g.name)
                || matches!(name_key(&g.name).as_str(), "host" | "server")
                || !names.insert(name_key(&g.name))
                || sanitize_client(g.client.as_deref()) != g.client
            {
                return None;
            }
            if a.starter.as_ref() == Some(id) {
                if !token.guest_permissions.as_ref()?.can_start_party {
                    return None;
                }
            } else if !token.name.starts_with(PARTY_GUEST_PREFIX)
                || token.tier != crate::tokens::Tier::Read
            {
                return None;
            }
        }
        if a.log.len() > LOG_LIMIT {
            return None;
        }
        if let Some(out) = &mut a.output {
            if !queue.is_empty()
                || out.position < 0.
                || out.position > 86400.
                || out.rows.len() > 10000
            {
                return None;
            }
            let mut ids = HashSet::new();
            for row in &out.rows {
                let entry = row["entryId"].as_str()?;
                let id = row["track"]["id"].as_str()?;
                if entry.is_empty()
                    || entry.len() > 200
                    || !ids.insert(entry)
                    || id.is_empty()
                    || id.len() > 300
                {
                    return None;
                }
            }
            out.paused = true;
        } else {
            let generation = self.engine.generation();
            if self.engine.party_queue_identity() != queue {
                return None;
            }
            let (entries, index, status) = self.engine.queue_position();
            match status.as_str() {
                "playing" | "buffering" | "resolving" => {
                    self.engine
                        .execute(json!({
                            "action":"pause", "skipTemporary":true, "expectedEntryId":entries.get(index)?,
                            "expectedStatus":status, "unchangedSince":generation
                        }))
                        .await
                        .ok()?;
                    if self.engine.party_queue_identity() != queue
                        || self.engine.queue_position().2 != "paused"
                    {
                        return None;
                    }
                }
                "idle" | "stopped" | "paused" | "ended" => {}
                _ => return None,
            }
        }
        let (entries, index, status) = a.position(ctx).ok()?;
        let current = entries
            .get(index)
            .filter(|_| status != "idle")
            .map(String::as_str);
        Party::sync_votes(ctx, &mut a, current, &entries);
        a.revision += 1;
        if !b.web.invites.restore_party(&a.code, left) {
            return None;
        }
        if let Some(id) = a.starter.as_ref().filter(|id| a.guests.contains_key(*id)) {
            if !b.devices.set_party_starter(id, true) {
                b.web.invites.revoke_role(Role::Party);
                return None;
            }
        }
        Some(a)
    }
}

impl Party {
    // The embedded service may outlive its listeners. Serialize the final
    // save with the watcher and prevent a late start on the old service.
    pub(crate) fn retire(&self) {
        let mut state = self.lock();
        if let Some(mut active) = state.take() {
            if let Some(j) = self.recovery.get() {
                active.observe_playing(&j.engine);
            }
            let _ = self.checkpoint(&active);
        }
        let _ = self.retired.set(());
    }

    pub(crate) async fn bind_server(
        self: &Arc<Self>,
        web: Arc<Web>,
        devices: Arc<TokenStore>,
        ctx: &ServiceCtx,
    ) {
        if self.bound.set(Bound { web, devices }).is_err() {
            return;
        }
        let b = self.bound.get().unwrap();
        let journal = ctx
            .playback
            .clone()
            .and_then(|e| Journal::open(&b.web, e, ctx.store.clone()));
        let recovered = match &journal {
            Some(j) => j.read(ctx, b).await,
            None => None,
        };
        let mut state = self.lock();
        *state = recovered;
        if let Some(j) = journal {
            let _ = self.recovery.set(j);
            if let Some(a) = state.as_ref() {
                let _ = self.checkpoint(a);
            } else {
                self.clear_checkpoint();
            }
        }
        drop(state);
        self.revoke_orphans();
        let Some(engine) = ctx.playback.as_ref() else {
            return;
        };
        let mut changes = engine.subscribe();
        let engine = Arc::downgrade(engine);
        let party = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut last = None;
            while changes.changed().await.is_ok() {
                let Some(p) = party.upgrade() else { break };
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                let mut state = p.lock();
                if p.retired.get().is_some() {
                    break;
                }
                let Some(a) = state.as_mut().filter(|a| a.output.is_none()) else {
                    continue;
                };
                // Record before saving, including repeat-one with unchanged queue position.
                let started = a.observe_playing(&engine);
                if a.adding.is_some() {
                    continue;
                }
                let identity = (engine.queue_position(), a.log.len());
                if started || last.as_ref() != Some(&identity) {
                    last = Some(identity);
                    let _ = p.checkpoint(a);
                }
            }
        });
    }

    pub(super) fn revoke_orphans(&self) {
        let b = self.bound.get().unwrap();
        let state = self.lock();
        for info in b.devices.list().unwrap_or_default() {
            if info.name.starts_with(PARTY_GUEST_PREFIX)
                && !state
                    .as_ref()
                    .is_some_and(|a| a.guests.contains_key(&info.id))
            {
                let _ = b.devices.revoke(&info.id);
            }
        }
    }

    pub(super) fn clear_checkpoint(&self) {
        if let Some(j) = self.recovery.get() {
            if let Err(e) = j.pin(None) {
                eprintln!("Party songs were not released: {e}");
            }
            if let Err(e) = fs::remove_file(&j.path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    let _ = write_atomic(&j.path, &[]);
                }
            }
        }
    }

    pub(super) fn checkpoint(&self, a: &Active) -> Result<(), CommandError> {
        if let Some(j) = self.recovery.get() {
            if a.adding.is_none() && j.save(a).is_err() {
                self.clear_checkpoint();
                return Err(CommandError::failed("Could not save the party".to_string()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::party::tests::test_host;

    async fn restart(dir: &std::path::Path) -> crate::RunningDaemon {
        let mut config = crate::DaemonConfig::new(dir.to_owned());
        config.secrets_file = Some(dir.join("test-secrets"));
        crate::start(config).await.unwrap()
    }

    #[tokio::test]
    async fn same_install_recovers_queue_roles_votes_and_blocks_paused() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let ((guest, token, _), _) = p.join(Some(&id), Some("Ann"), Some("client-ann")).unwrap();
        let ((blocked, _, _), _) = p.join(Some(&id), Some("Bob"), Some("client-bob")).unwrap();
        p.tool(ctx, "party_block_guest", &json!({"guestId":blocked.id}))
            .await
            .unwrap();
        p.tool(
            ctx,
            "set_party_settings",
            &json!({"singleGuestSkip":false,"voteThreshold":null}),
        )
        .await
        .unwrap();
        let track = Track {
            id: "local:test".into(),
            title: "Test".into(),
            provider: "local".into(),
            ..Default::default()
        };
        engine(ctx)
            .unwrap()
            .execute(json!({"action":"restore","tracks":[track,track],"position":7}))
            .await
            .unwrap();
        let entries = engine(ctx).unwrap().queue_position().0;
        p.lock().as_mut().unwrap().items.insert(
            entries[1].clone(),
            Item {
                device_id: guest.id.clone(),
                name: "Ann".into(),
            },
        );
        let before = p.host_view(ctx).unwrap();
        p.tool(ctx,"party_control",&json!({"action":"give","target":guest.id,"partyId":id,"revision":before["roles"]["revision"]})).await.unwrap();
        CALLER
            .scope(guest.clone(), p.tool(ctx, "party_vote_skip", &json!({})))
            .await
            .unwrap();
        host.shutdown().await;
        let host = restart(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let after = p.host_view(ctx).unwrap();
        assert_eq!(after["partyId"], id);
        assert_eq!(after["roles"]["host"], guest.id);
        assert_eq!(after["roles"]["speaker"], "server");
        assert_eq!(after["status"], "paused");
        assert_eq!(after["nowPlaying"]["entryId"], entries[0]);
        assert_eq!(after["queue"][0]["addedBy"], "Ann");
        assert_eq!(after["skip"]["votes"], 1);
        assert!(p.bound().unwrap().devices.authenticate(&token).is_some());
        assert!(p.join(Some(&id), None, Some("client-bob")).is_err());
        assert_eq!(after["link"]["code"], before["link"]["code"]);
        p.tool(ctx, "party_end", &json!({"savePlaylist":false}))
            .await
            .unwrap();
        host.shutdown().await;
        let host = restart(dir.path()).await;
        assert!(!host.service.party.is_active());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn checkpoint_failure_keeps_committed_changes_but_rolls_back_failed_joins() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let id = p.generation().unwrap();
        let devices = &p.bound().unwrap().devices;
        let path = &p.recovery.get().unwrap().path;
        fs::remove_file(path).unwrap();
        fs::create_dir(path).unwrap();
        let before = devices.list().unwrap().len();
        assert!(p.join(Some(&id), Some("Ann"), None).is_err());
        assert!(p.lock().as_ref().unwrap().guests.is_empty());
        assert_eq!(devices.list().unwrap().len(), before);
        p.lock().as_mut().unwrap().code_expires_at = 0;
        let args = json!({"action":"settings","partyId":id,"revision":0,"settings":{"hostControl":"everyone"}});
        let view = p
            .tool(&host.service.ctx, "party_control", &args)
            .await
            .unwrap();
        assert_eq!(view["settings"]["hostControl"], "everyone");
        assert_eq!(view["revision"], 1);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn old_checkpoint_loads_without_promoting_guest_additions_to_plays() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let j = p.recovery.get().unwrap();
        let active = p.lock().take().unwrap();
        let mut saved = json!([active, []]);
        saved[0].as_object_mut().unwrap().remove("started_entries");
        saved[0]["rules"]
            .as_object_mut()
            .unwrap()
            .remove("aiMatching");
        for key in ["beats", "lyrics", "catalogPages"] {
            saved[0]["rules"].as_object_mut().unwrap().remove(key);
        }
        let mut damaged = saved[0].clone();
        damaged["rules"]
            .as_object_mut()
            .unwrap()
            .remove("libraryAccess");
        assert!(serde_json::from_value::<Active>(damaged).is_err());
        saved[0]["log"] = json!({
            "log":[{"track_id":"t","artist":"Band","title":"Waiting","added_by":"Ann"}],
            "index":{"entry":0},"earlier":[],"detached":false
        });
        let mut bytes = serde_json::to_vec(&saved).unwrap();
        let tag = hmac::sign(&j.key, &bytes);
        bytes.extend_from_slice(tag.as_ref());
        fs::write(&j.path, bytes).unwrap();
        let bound = p.bound().unwrap();
        bound.web.invites.revoke_role(Role::Party);
        let recovered = j.read(&host.service.ctx, bound).await.unwrap();
        assert_eq!(recovered.id, active.id);
        assert!(recovered.rules.ai_matching);
        assert!(recovered.rules.lyrics && recovered.rules.catalog_pages);
        assert!(recovered.history().is_empty());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn invalid_party_checkpoints_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let j = p.recovery.get().unwrap();
        let b = p.bound().unwrap();
        let ctx = &host.service.ctx;
        let read = || j.read(ctx, b);
        let mut a = p.lock().take().unwrap();
        b.web.invites.revoke_role(Role::Party);
        let mut bytes = fs::read(&j.path).unwrap();
        bytes[4] ^= 1;
        fs::write(&j.path, bytes).unwrap();
        assert!(read().await.is_none());
        let code = a.code.clone();
        a.code = "bad".into();
        j.save(&a).unwrap();
        assert!(read().await.is_none());
        a.code = code;
        a.rules.library_access.saved_library = true;
        j.save(&a).unwrap();
        assert!(read().await.is_none());
        a.rules.library_access.saved_library = false;
        a.host = Some("unknown".into());
        j.save(&a).unwrap();
        assert!(read().await.is_none());
        a.host = Some("server".into());
        a.code_expires_at = now_unix() - 1;
        j.save(&a).unwrap();
        assert!(read().await.is_none());
        host.shutdown().await;
    }
}

#[cfg(test)]
mod starter_tests {
    use super::*;

    async fn start_guest_party(host: &crate::RunningDaemon) -> (Device, String) {
        let p = &host.service.party;
        let b = p.bound().unwrap();
        let (_, token) = b
            .devices
            .create_guest(
                "guest-starter",
                crate::tokens::Tier::Read,
                None,
                Some(crate::guest_access::GuestPermissions {
                    can_start_party: true,
                    ..Default::default()
                }),
            )
            .unwrap();
        let device = b.devices.authenticate(&token).unwrap();
        let ctx = &host.service.ctx;
        CALLER
            .scope(
                device.clone(),
                p.tool(ctx, "party_start", &json!({"client":"client-starter"})),
            )
            .await
            .unwrap();
        (device, token)
    }

    #[tokio::test]
    async fn blocking_a_starter_invalidates_their_link_even_after_redemption() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            let mut config = crate::DaemonConfig::new(dir.path().to_owned());
            config.use_memory_credentials();
            crate::start(config)
        };
        burrata_engine::native_output::use_null_output_for_tests();
        let host = start().await.unwrap();
        let p = &host.service.party;
        let b = p.bound().unwrap();
        let (device, _) = start_guest_party(&host).await;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let old = p.lock().as_ref().unwrap().code.clone();
        assert_eq!(b.web.invites.redeem(&old).unwrap(), Role::Party);
        p.tool(ctx, "party_block_guest", &json!({"guestId":device.id}))
            .await
            .unwrap();
        assert!(b.web.invites.redeem(&old).is_err());
        assert!(p.join_redeemed(&old, Some(&id), None, None).is_err());
        let new = p.lock().as_ref().unwrap().code.clone();
        assert_eq!(b.web.invites.redeem(&new).unwrap(), Role::Party);
        // The same browser stays out, by the new link and by starting again.
        let join = |client: &str| p.join_redeemed(&new, Some(&id), Some("Lee"), Some(client));
        assert!(join("client-starter").is_err());
        assert!(CALLER
            .scope(
                device.clone(),
                p.tool(ctx, "party_start", &json!({"client":"client-starter"})),
            )
            .await
            .is_err());
        join("client-another").unwrap();
        assert!(p.checkpoint(p.lock().as_ref().unwrap()).is_ok());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn restarting_a_guest_party_never_reopens_listening_access() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            let mut config = crate::DaemonConfig::new(dir.path().to_owned());
            config.use_memory_credentials();
            crate::start(config)
        };
        burrata_engine::native_output::use_null_output_for_tests();
        let host = start().await.unwrap();
        let p = &host.service.party;
        let (device, token) = start_guest_party(&host).await;
        let devices = &p.bound().unwrap().devices;
        let mut grant = devices.guest_permissions(&device.id).unwrap();
        grant.ai_matching = false;
        devices
            .set_guest_permissions(&device.id, grant.clone())
            .unwrap();
        let ctx = &host.service.ctx;
        let track = Track {
            id: "deezer:123".into(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        ctx.store.cache_track(&track).unwrap();
        ctx.store.cache_guest_lookup(&track).unwrap();
        let id = p.generation().unwrap();
        CALLER
            .scope(
                device.clone(),
                p.tool(
                    ctx,
                    "party_control",
                    &json!({"action":"add","partyId":id,"revision":0,"trackId":track.id}),
                ),
            )
            .await
            .unwrap();
        host.shutdown().await;
        let host = start().await.unwrap();
        let p = &host.service.party;
        let b = p.bound().unwrap();
        let session = b.devices.authenticate(&token).unwrap();
        assert!(session.is_party_guest());
        assert!(!b.devices.closed_token(&token, false));
        assert!(b.devices.listening_guest_permissions(&device.id).is_none());
        let ctx = &host.service.ctx;
        let view = CALLER
            .scope(
                session.clone(),
                p.tool(ctx, "party_control", &json!({"action":"state"})),
            )
            .await
            .unwrap();
        assert_eq!(view["isHost"], true);
        assert_eq!(view["isSpeaker"], true);
        assert_eq!(view["playback"]["nowPlaying"]["track"]["id"], track.id);
        assert_eq!(view["playback"]["status"], "paused");
        assert!(engine(ctx).unwrap().queue_position().0.is_empty());
        let mut settings = ctx.store.settings().unwrap();
        settings.ai_matching.enabled = true;
        ctx.store.save_settings(&settings).unwrap();
        assert!(ctx.store.is_guest_song(&track.id).unwrap());
        assert!(!ctx
            .store
            .may_ask_for_playback(&track.id, Some(&device.id), false));
        let transfer = |action: &str, revision: &Value| {
            json!({
                "action":action, "target":"server", "partyId":view["partyId"],
                "revision":revision, "entryId":view["playback"]["nowPlaying"]["entryId"]
            })
        };
        let moved = p
            .tool(ctx, "party_control", &transfer("move", &view["revision"]))
            .await
            .unwrap();
        CALLER
            .scope(
                session,
                p.tool(
                    ctx,
                    "party_control",
                    &transfer("released", &moved["revision"]),
                ),
            )
            .await
            .unwrap();
        assert_eq!(p.host_view(ctx).unwrap()["roles"]["speaker"], "server");
        assert!(!ctx.store.may_ask_for_playback(&track.id, None, false));
        assert!(!ctx
            .store
            .spend_playback_match(&track.id, "test", false, None, None)
            .unwrap());
        assert!(ctx.store.spend_ai_request("guest-match", 1).unwrap());
        // The same queued song becomes eligible only when the owner restores the grant.
        grant.ai_matching = true;
        b.devices.set_guest_permissions(&device.id, grant).unwrap();
        assert!(ctx.store.may_ask_for_playback(&track.id, None, false));
        p.lock()
            .as_mut()
            .unwrap()
            .guests
            .get_mut(&device.id)
            .unwrap()
            .last_seen -= CONNECTED_WINDOW;
        assert_eq!(p.guest_count(), 0);
        assert!(p.touch(&device.id));
        assert_eq!(p.guest_count(), 1);

        p.end(None, false).unwrap();
        assert!(b.devices.authenticate(&token).is_none());
        host.shutdown().await;
    }
}
