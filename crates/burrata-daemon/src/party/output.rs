use super::*;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Output {
    pub(super) rows: VecDeque<Value>,
    pub(super) position: f64,
    pub(super) paused: bool,
}

pub(super) struct Transfer {
    pub(super) target: String,
    entry: String,
    started: Instant,
    ready: bool,
}

impl Output {
    pub(super) fn entry(&self) -> Option<&str> {
        self.rows.front()?["entryId"].as_str()
    }
    fn status(&self) -> &'static str {
        if self.rows.is_empty() {
            "idle"
        } else if self.paused {
            "paused"
        } else {
            "playing"
        }
    }
    pub(super) fn view(&self, active: &Active, ctx: &ServiceCtx, host: bool) -> Value {
        let mut rows = self
            .rows
            .iter()
            .take(QUEUE_PAGE + 1)
            .cloned()
            .map(|mut row| {
                let key = row["entryId"].as_str().unwrap_or_default().to_owned();
                let id = row["track"]["id"].as_str().unwrap_or_default().to_owned();
                if !host && active.guest_entry(&key, &id) && !party_shares(ctx, &active.rules, &id)
                {
                    row["track"] = public_row(ctx, &id);
                }
                if let Some(item) = active.items.get(&key) {
                    row["addedBy"] = json!(item.name);
                    if host {
                        row["addedById"] = json!(item.device_id);
                    }
                }
                row
            });
        let mut now = rows.next().unwrap_or(Value::Null);
        if now.is_object() {
            now["position"] = json!(self.position);
            now["paused"] = json!(self.paused);
            now["duration"] = now["track"]["durationSeconds"].clone();
        }
        json!({"currentEntryId":self.entry(),"status":self.status(),"nowPlaying":now,
            "queue":rows.collect::<Vec<_>>(),
            "queueTotal":self.rows.len().saturating_sub(1)})
    }
}

impl Active {
    pub(super) fn position(
        &self,
        ctx: &ServiceCtx,
    ) -> Result<(Vec<String>, usize, String), CommandError> {
        if let Some(out) = &self.output {
            return Ok((
                out.rows
                    .iter()
                    .filter_map(|r| r["entryId"].as_str().map(str::to_owned))
                    .collect(),
                0,
                out.status().into(),
            ));
        }
        Ok(engine(ctx)?.queue_position())
    }

    pub(super) fn expire_output(&mut self) {
        if self.transfer.as_ref().is_some_and(|t| {
            t.started.elapsed() >= Duration::from_secs(20) || !self.present(&t.target)
        }) {
            self.output_error = Some("The speaker did not respond. Playback has not moved.".into());
            self.transfer = None;
            self.revision += 1;
        }
        if self.speaker.is_none() {
            if let Some(out) = self.output.as_mut() {
                out.paused = true;
            }
        }
    }

    pub(super) fn output_roles(&self, actor: &str) -> Value {
        let t = self.transfer.as_ref();
        json!({"target":t.map(|t|&t.target),"prepare":t.is_some_and(|t|t.target==actor),
            "release":t.is_some_and(|t|t.ready)&&self.speaker.as_deref()==Some(actor),
            "remote":self.output.is_some()})
    }

    fn commit_output(&mut self) {
        self.speaker = self.transfer.take().map(|t| t.target);
        if let Some(out) = self.output.as_mut() {
            out.paused = false;
        }
        self.revision += 1;
    }

    pub(super) fn remove_remote(&mut self, ctx: &ServiceCtx, id: &str) -> Result<(), CommandError> {
        let out = self.output.as_mut().ok_or_else(no_party)?;
        let i = out
            .rows
            .iter()
            .position(|r| r["entryId"] == id)
            .ok_or_else(no_party)?;
        out.rows.remove(i);
        if i == 0 {
            out.position = 0.;
            self.transfer = None;
            self.votes.clear();
            self.vote_entry = None;
        }
        self.forget_removed_item(ctx, id);
        self.revision += 1;
        Ok(())
    }

    pub(super) fn add_remote(
        &mut self,
        ctx: &ServiceCtx,
        actor: &str,
        id: &str,
        next: bool,
    ) -> Result<Value, CommandError> {
        let (row, shared) = guest_queue_row(ctx, &self.rules, id)?;
        let (entries, index, status) = self.position(ctx)?;
        let pending = Party::pending_for(self, actor, &entries, index, &status);
        let guest = self.guests.get_mut(actor).ok_or_else(no_party)?;
        check_add(
            &self.rules,
            pending,
            guest.last_add.map(|i| i.elapsed()),
            next,
            is_explicit(&row),
        )
        .map_err(Refusal::into_error)?;
        // Moving playback to the server and saving the party's history read catalog rows.
        if !shared {
            ctx.store
                .ensure_listing_row(&row, actor)
                .map_err(CommandError::failed)?;
        }
        ctx.store
            .remember_guest_songs_from([id], actor)
            .map_err(CommandError::failed)?;
        let out = self.output.as_mut().ok_or_else(no_party)?;
        let entry = uuid::Uuid::new_v4().to_string();
        let track = compact_track(&json!(row));
        let name = guest.name.clone();
        guest.last_add = Some(Instant::now());
        guest.adds += 1;
        if out.rows.is_empty() {
            out.paused = !self.rules.auto_start || self.speaker.is_none();
        }
        let at = if next {
            out.rows.len().min(1)
        } else {
            out.rows.len()
        };
        out.rows
            .insert(at, json!({"entryId":entry,"track":track,"addedBy":name}));
        self.items.insert(
            entry.clone(),
            Item {
                device_id: actor.into(),
                name: name.clone(),
            },
        );
        self.revision += 1;
        Ok(json!({"added":true,"entryId":entry,"addedBy":name,"title":track["title"]}))
    }
}

/// The row a guest may queue: the host's own only when the party shares it, else the public
/// listing, which holds nothing from the host's library. True: shared.
pub(super) fn guest_queue_row(
    ctx: &ServiceCtx,
    rules: &PartySettings,
    id: &str,
) -> Result<(Track, bool), CommandError> {
    let shared = party_shares(ctx, rules, id);
    if shared {
        ctx.store.get_track(id)
    } else {
        ctx.store.public_catalog_track(id)
    }
    .ok()
    .flatten()
    .filter(queue_song)
    .map(|row| (row, shared))
    .ok_or_else(|| err(ErrorCode::NotFound, "That track is not available"))
}

/// Whether the server's own queue is something else than this party song.
pub(super) fn other_queue(engine: &burrata_engine::playback::PlaybackService, entry: &str) -> bool {
    let (entries, index, status) = engine.queue_position();
    !entries.is_empty()
        && (status != "paused" || entries.get(index).map(String::as_str) != Some(entry))
}

fn unavailable() -> CommandError {
    err(
        ErrorCode::PermissionDenied,
        "Refresh the party and try again",
    )
}

impl Party {
    pub(super) fn output_action(
        &self,
        ctx: &ServiceCtx,
        actor: &str,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let mut state = self.lock();
        let a = self.checked_member(&mut state, actor)?;
        a.check_revision(args)?;
        let host = a.host.as_deref() == Some(actor);
        let speaker = a.speaker.as_deref() == Some(actor);
        let target = args["target"].as_str().unwrap_or(actor);
        let action = args["action"].as_str().unwrap_or("");
        let entry = args["entryId"].as_str().unwrap_or("");
        match action {
            "move"
                if (host || a.rules.speaker_control == PauseControl::Everyone)
                    && a.guests.contains_key(target)
                    && a.present(target)
                    && a.speaker.as_deref() != Some(target)
                    && a.transfer.is_none() =>
            {
                let view = self.queue_view(ctx, a, false)?;
                let current = view["currentEntryId"].as_str().ok_or_else(unavailable)?;
                if entry != current {
                    return Err(unavailable());
                }
                a.transfer = Some(Transfer {
                    target: target.into(),
                    entry: entry.into(),
                    started: Instant::now(),
                    ready: false,
                });
            }
            "cancel" if host || a.transfer.as_ref().is_some_and(|t| t.target == actor) => {
                a.transfer = None
            }
            "ready"
                if a.transfer
                    .as_ref()
                    .is_some_and(|t| t.target == actor && !t.ready && t.entry == entry) =>
            {
                if a.output.as_ref().and_then(Output::entry) != Some(entry) {
                    return Err(unavailable());
                }
                if a.speaker.is_none() {
                    a.commit_output();
                    return Ok(a.roles(actor));
                }
                a.transfer.as_mut().unwrap().ready = true;
            }
            "released"
                if speaker
                    && a.transfer
                        .as_ref()
                        .is_some_and(|t| t.ready && t.entry == entry) =>
            {
                self.bound()?.devices.end_party_streams(actor);
                a.commit_output();
                return Ok(a.roles(actor));
            }
            "report" if speaker && a.output.as_ref().and_then(Output::entry) == Some(entry) => {
                let position = args["position"]
                    .as_f64()
                    .filter(|p| p.is_finite() && *p >= 0.)
                    .ok_or_else(unavailable)?;
                let out = a.output.as_mut().unwrap();
                if position < out.position || position > 86400. {
                    return Err(unavailable());
                }
                out.position = position;
                if !out.paused || position > 0. {
                    let track = out.rows[0]["track"].clone();
                    a.reported_entry = Some(entry.to_owned());
                    a.played(entry, None, &track);
                }
                // Position samples don't invalidate a host editing settings.
                return Ok(a.roles(actor));
            }
            "ended" if speaker && a.output.as_ref().and_then(Output::entry) == Some(entry) => {
                let track = a.output.as_ref().unwrap().rows[0]["track"].clone();
                a.played(entry, None, &track);
                a.remove_remote(ctx, entry)?;
                return Ok(a.roles(actor));
            }
            "pause"
                if host
                    && a.output.as_ref().and_then(Output::entry) == Some(entry)
                    && a.speaker.is_some() =>
            {
                a.output.as_mut().unwrap().paused =
                    args["paused"].as_bool().ok_or_else(unavailable)?;
            }
            "removeOwn" | "drop" => {
                let allowed = if action == "removeOwn" {
                    a.owns_unplayed(actor, entry)
                } else {
                    host && a.output.is_some()
                };
                if !allowed {
                    return Err(unavailable());
                }
                a.remove_remote(ctx, entry)?;
                return Ok(json!({"changed":true}));
            }
            "add" if a.starter.as_deref() == Some(actor) => {
                let id = args["trackId"]
                    .as_str()
                    .filter(|s| s.len() <= 300)
                    .ok_or_else(unavailable)?;
                return a.add_remote(ctx, actor, id, args["playNext"] == true);
            }
            _ => return Err(unavailable()),
        }
        a.revision += 1;
        Ok(a.roles(actor))
    }

    // A return to the install needs an explicit owner request. No party
    // guest (including the host) may commandeer the owner's speakers.
    pub(super) async fn return_to_server(
        &self,
        ctx: &ServiceCtx,
        actor: &str,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let engine = engine(ctx)?;
        let entry = args["entryId"].as_str().ok_or_else(unavailable)?;
        // The owner agreed to lose the other queue. Every refusal comes first.
        let clear = args["clearQueue"] == true;
        if clear {
            let mut state = self.lock();
            let a = self.checked_member(&mut state, actor)?;
            a.check_revision(args)?;
            if args["action"] != "move"
                || actor != "server"
                || args["target"] != "server"
                || a.transfer.is_some()
                || a.output.as_ref().and_then(Output::entry) != Some(entry)
            {
                return Err(unavailable());
            }
        }
        if clear && other_queue(engine, entry) {
            empty_queue(engine).await?;
        }
        let (rows, position, paused) = {
            let mut state = self.lock();
            let a = self.checked_member(&mut state, actor)?;
            a.check_revision(args)?;
            let out = a
                .output
                .as_ref()
                .filter(|o| o.entry() == Some(entry))
                .ok_or_else(unavailable)?;
            if args["action"] == "move" {
                if actor != "server" || args["target"] != "server" || a.transfer.is_some() {
                    return Err(unavailable());
                }
                if other_queue(engine, entry) {
                    return Err(err(
                        ErrorCode::Busy,
                        "The server has another queue. Press Use server speakers again to clear it.",
                    ));
                }
                a.output_error = None;
                a.transfer = Some(Transfer {
                    target: "server".into(),
                    entry: entry.into(),
                    started: Instant::now(),
                    ready: true,
                });
                if a.speaker.is_some() {
                    a.revision += 1;
                    return Ok(a.roles(actor));
                }
            } else if a.speaker.as_deref() != Some(actor)
                || !a
                    .transfer
                    .as_ref()
                    .is_some_and(|t| t.ready && t.target == "server" && t.entry == entry)
            {
                return Err(unavailable());
            }
            let position = args["position"]
                .as_f64()
                .filter(|p| p.is_finite() && *p >= 0. && *p <= 86400.)
                .unwrap_or(out.position);
            (out.rows.clone(), position, out.paused)
        };
        let prepare = || {
            let mut tracks = Vec::with_capacity(rows.len());
            for row in &rows {
                let id = row["track"]["id"].as_str()?;
                let key = row["entryId"].as_str()?;
                let track = ctx.store.get_track(id).ok()??;
                tracks.push((key.to_owned(), track));
            }
            engine.prepare_party_output(tracks, position, paused).ok()
        };
        let pending = prepare();
        let ready = match &pending {
            Some(p) => p.ready().await,
            None => false,
        };
        let mut state = self.lock();
        let a = self.checked_member(&mut state, actor)?;
        let provenance: Vec<_> = a.earlier.iter().chain(a.items.keys()).collect();
        if !ready
            || a.check_revision(args).is_err()
            || !a
                .transfer
                .as_ref()
                .is_some_and(|t| t.target == "server" && t.entry == entry)
            || ctx
                .store
                .set_json_preference(PROVENANCE, &json!(provenance))
                .is_err()
        {
            drop(pending);
            a.transfer = None;
            a.revision += 1;
            a.output_error = Some(
                "Server playback failed. Check the previous speaker or press Play party there."
                    .into(),
            );
            return Err(unavailable());
        }
        pending.unwrap().commit();
        if actor != "server" {
            self.bound()?.devices.end_party_streams(actor);
        }
        a.output = None;
        a.commit_output();
        a.playing_session = None;
        a.observe_playing(engine);
        Ok(a.roles(actor))
    }

    pub(super) async fn move_from_engine(
        &self,
        ctx: &ServiceCtx,
        actor: &str,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let playback = engine(ctx)?;
        let entry = args["entryId"].as_str().ok_or_else(unavailable)?;
        let generation = playback.generation();
        let valid = |a: &Active| {
            a.check_revision(args).is_ok()
                && a.speaker.as_deref() == Some("server")
                && a.present(actor)
                && a.transfer.as_ref().is_some_and(|t| {
                    t.target == actor
                        && t.entry == entry
                        && t.started.elapsed() < Duration::from_secs(20)
                })
        };
        {
            let mut state = self.lock();
            if !valid(self.checked_member(&mut state, actor)?) {
                return Err(unavailable());
            }
        }
        let (entries, index, status) = playback.queue_position();
        if entries.get(index).map(String::as_str) != Some(entry) || status != "playing" {
            return Err(unavailable());
        }
        playback.execute(json!({"action":"pause","skipTemporary":true,"expectedStatus":status,"unchangedSince":generation,"expectedEntryId":entry})).await.map_err(CommandError::failed)?;
        {
            let mut state = self.lock();
            if let Some(a) = state.as_mut() {
                self.prune(a);
                if let Some((position, rows)) =
                    playback.paused_party_queue(entry).filter(|_| valid(a))
                {
                    let mut out = Output {
                        position,
                        ..Default::default()
                    };
                    for (key, row) in rows {
                        let track = compact_track(&json!(row));
                        let name = a.items.get(&key).map(|i| i.name.as_str()).unwrap_or(
                            if a.earlier.contains(&key) {
                                "Guest"
                            } else {
                                HOST_ADDER
                            },
                        );
                        out.rows
                            .push_back(json!({"entryId":key,"track":track,"addedBy":name}));
                    }
                    a.playing_session = None;
                    a.output = Some(out);
                    a.commit_output();
                    return Ok(a.roles(actor));
                }
            }
        }
        let _=playback.execute(json!({"action":"resume","skipTemporary":true,"expectedEntryId":entry,"expectedStatus":"paused","unchangedSince":generation})).await;
        Err(unavailable())
    }
}

impl Party {
    // Keep ordinary party browsing unchanged. During a handoff only the
    // outgoing speaker and the preparing session get the playback window.
    pub(crate) fn stream_allowed(&self, ctx: &ServiceCtx, d: &Device, id: &str) -> bool {
        let state = self.lock();
        let Some(a) = state.as_ref() else {
            return false;
        };
        if !a.guests.contains_key(&d.id) {
            return false;
        }
        let output = a.speaker.as_deref() == Some(&d.id)
            || a.transfer.as_ref().is_some_and(|t| t.target == d.id);
        if let Some(out) = &a.output {
            return if output {
                out.rows.iter().take(2).any(|r| r["track"]["id"] == id)
            } else {
                party_shares(ctx, &a.rules, id)
            };
        }
        if output {
            let Some(p) = &ctx.playback else { return false };
            let (_, index, _) = p.queue_position();
            let page = p.snapshot_page(index, 2);
            return page["queue"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["id"] == id));
        }
        guest_may_stream(ctx, id)
    }

    pub(crate) fn starter_stream(&self, d: &Device, id: &str) -> bool {
        let state = self.lock();
        state.as_ref().is_some_and(|a| {
            a.starter.as_deref() == Some(&d.id)
                && a.guests.contains_key(&d.id)
                && (a.speaker.as_deref() == Some(&d.id)
                    || a.transfer.as_ref().is_some_and(|t| t.target == d.id))
                && a.output
                    .as_ref()
                    .is_some_and(|o| o.rows.iter().take(2).any(|r| r["track"]["id"] == id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::party::tests::test_host;

    #[tokio::test]
    async fn a_guest_queues_the_public_row_unless_the_party_shares_the_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let ctx = &host.service.ctx;
        let public = Track {
            id: "deezer:321".into(),
            provider: "deezer".into(),
            provider_id: "321".into(),
            title: "Public title".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        ctx.store.cache_guest_lookup(&public).unwrap();
        ctx.store
            .save_track(&Track {
                title: "Private host edit".into(),
                ..public.clone()
            })
            .unwrap();
        let mut rules = PartySettings::default();
        rules.library_access.saved_library = false;
        let (row, _) = guest_queue_row(ctx, &rules, &public.id).unwrap();
        assert_eq!(row.title, "Public title");
    }

    #[tokio::test]
    async fn a_finished_partys_playlist_keeps_a_guests_song_after_maintenance() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let d = p.join(Some(&id), Some("Pat"), None).unwrap().0 .0;
        // A public song the host never saw.
        let public = Track {
            id: "deezer:654".into(),
            provider: "deezer".into(),
            provider_id: "654".into(),
            title: "Public title".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        ctx.store.cache_guest_lookup(&public).unwrap();
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            a.output = Some(Output {
                rows: VecDeque::new(),
                position: 0.,
                paused: true,
            });
            let added = a.add_remote(ctx, &d.id, &public.id, false).unwrap();
            let entry = added["entryId"].as_str().unwrap().to_owned();
            let track = a.output.as_ref().unwrap().rows[0]["track"].clone();
            a.played(&entry, None, &track);
            a.remove_remote(ctx, &entry).unwrap();
            p.checkpoint(a).unwrap();
        }
        ctx.store
            .compact_database(burrata_store::storage::maintenance::CompactOptions {
                prune_caches: true,
                vacuum: false,
                dry_run: false,
                prune_snapshot_history: false,
            })
            .unwrap();
        let end = p.end(Some(ctx), true).unwrap();
        let playlist = end["playlist"]["playlistId"].as_str().unwrap();
        let rows = ctx.store.list_playlist_occurrences(playlist).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].listing_id, public.id);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn native_return_needs_owner_and_release_and_retains_position() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let d = p.join(Some(&id), Some("Pat"), None).unwrap().0 .0;
        let track = Track {
            id: "deezer:123".into(),
            title: "Song".into(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        ctx.store.cache_track(&track).unwrap();
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            a.host = Some(d.id.clone());
            a.speaker = Some(d.id.clone());
            a.output = Some(Output {
                rows: VecDeque::from([json!({"entryId":"first","track":{"id":"missing"}})]),
                position: 24.,
                paused: false,
            });
        }
        let command = |action: &str, revision: u64| json!({"action":action,"partyId":id,"revision":revision,"target":"server","entryId":"first","position":26.5});
        assert!(CALLER
            .scope(d.clone(), p.tool(ctx, "party_control", &command("move", 0)))
            .await
            .is_err());
        p.tool(ctx, "party_control", &command("move", 0))
            .await
            .unwrap();
        assert!(engine(ctx).unwrap().queue_position().0.is_empty());
        assert!(CALLER
            .scope(
                d.clone(),
                p.tool(ctx, "party_control", &command("released", 1))
            )
            .await
            .is_err());
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            assert!(a.output_error.is_some());
            assert_eq!(a.speaker.as_ref(), Some(&d.id));
            assert!(a.transfer.is_none());
            let out = a.output.as_mut().unwrap();
            assert!(!out.paused);
            out.rows[0]["track"]["id"] = json!(track.id);
            out.paused = true;
        }
        p.tool(ctx, "party_control", &command("move", 2))
            .await
            .unwrap();
        CALLER
            .scope(
                d.clone(),
                p.tool(ctx, "party_control", &command("released", 3)),
            )
            .await
            .unwrap();
        let after = p.host_view(ctx).unwrap();
        assert_eq!(after["roles"]["speaker"], "server");
        assert_eq!(after["nowPlaying"]["entryId"], "first");
        assert_eq!(after["nowPlaying"]["position"], 26.5);
        assert_eq!(after["status"], "paused");
        assert!(CALLER
            .scope(d, p.tool(ctx, "party_control", &command("report", 4)))
            .await
            .is_err());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn moving_to_the_server_clears_its_other_queue_only_when_the_owner_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let d = p.join(Some(&id), Some("Browser"), None).unwrap().0 .0;
        let playback = engine(ctx).unwrap();
        let track = |id: &str| Track {
            id: format!("deezer:{id}"),
            provider: "deezer".into(),
            provider_id: id.into(),
            title: "Song".into(),
            duration_seconds: Some(180.),
            ..Default::default()
        };
        playback
            .prepare_party_output(
                vec![("a".into(), track("1")), ("b".into(), track("2"))],
                0.,
                true,
            )
            .unwrap()
            .commit();
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            a.speaker = Some(d.id.clone());
            a.host = Some(d.id.clone());
            a.output = Some(Output {
                rows: VecDeque::from([json!({"entryId":"first","track":{"id":"deezer:3"}})]),
                position: 1.,
                paused: true,
            });
        }
        let state = p
            .tool(ctx, "party_control", &json!({"action":"state"}))
            .await
            .unwrap();
        assert_eq!(state["output"]["otherQueue"], true);
        let member = CALLER
            .scope(
                d.clone(),
                p.tool(ctx, "party_control", &json!({"action":"state"})),
            )
            .await
            .unwrap();
        assert!(member["output"].get("otherQueue").is_none());
        let command = |clear: bool, revision: u64| json!({"action":"move","partyId":id,"revision":revision,"target":"server","entryId":"first","clearQueue":clear});
        assert!(p
            .tool(ctx, "party_control", &command(false, 0))
            .await
            .is_err());
        // Neither the guest host nor an outdated request clears anything.
        assert!(CALLER
            .scope(d.clone(), p.tool(ctx, "party_control", &command(true, 0)))
            .await
            .is_err());
        assert!(p
            .tool(ctx, "party_control", &command(true, 9))
            .await
            .is_err());
        assert_eq!(playback.queue_position().0, ["a", "b"]);
        p.tool(ctx, "party_control", &command(true, 0))
            .await
            .unwrap();
        assert!(playback.queue_position().0.is_empty());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn speaker_handoff_keeps_old_output_until_release_and_fences_reports() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let join = || p.join(Some(&id), None, None).unwrap().0 .0;
        let (old, new) = (join(), join());
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            a.rules.speaker_control = PauseControl::Everyone;
            a.speaker = Some(old.id.clone());
            a.output = Some(Output {
                rows: ["first", "second", "third"]
                    .into_iter()
                    .map(|id| json!({"entryId":id,"track":{"id":id}}))
                    .collect(),
                position: 31.,
                paused: false,
            });
        }
        let action = |actor: &Device, action: &str, revision: u64| {
            p.output_action(ctx,&actor.id,&json!({"partyId":id,"revision":revision,"action":action,"entryId":"first","position":99.}))
        };
        assert!(p.stream_allowed(ctx, &old, "first"));
        assert!(p.stream_allowed(ctx, &old, "second"));
        assert!(!p.stream_allowed(ctx, &old, "third"));
        assert!(!p.stream_allowed(ctx, &old, "unknown"));
        action(&new, "move", 0).unwrap();
        assert!(action(&new, "ready", 0).is_err());
        action(&new, "cancel", 1).unwrap();
        action(&new, "move", 2).unwrap();
        {
            let mut state = p.lock();
            let a = state.as_mut().unwrap();
            a.transfer.as_mut().unwrap().started -= Duration::from_secs(21);
            a.expire_output();
            assert!(a.transfer.is_none());
            assert_eq!(a.speaker.as_ref(), Some(&old.id));
        }
        action(&new, "move", 4).unwrap();
        action(&new, "ready", 5).unwrap();
        assert_eq!(p.lock().as_ref().unwrap().speaker.as_ref(), Some(&old.id));
        action(&old, "released", 6).unwrap();
        assert!(action(&old, "report", 6).is_err());
        assert!(action(&old, "report", 7).is_err());
        assert!(!p.stream_allowed(ctx, &old, "first"));
        assert_eq!(
            p.lock().as_ref().unwrap().output.as_ref().unwrap().position,
            31.
        );
        assert!(p.lock().as_ref().unwrap().history().is_empty());
        action(&new, "report", 7).unwrap();
        action(&new, "report", 7).unwrap();
        let history = p.lock().as_ref().unwrap().history();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["id"], "first");
        action(&old, "move", 7).unwrap();
        p.bound().unwrap().devices.revoke_id(&old.id).unwrap();
        assert!(action(&old, "ready", 8).is_err());
        assert_eq!(p.lock().as_ref().unwrap().speaker.as_ref(), Some(&new.id));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn saving_a_paused_unplayed_party_creates_no_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let before = ctx.store.user_created_playlist_ids().unwrap();
        let ((guest, _, _), _) = p
            .join(p.generation().as_deref(), Some("Ann"), None)
            .unwrap();
        let track = Track {
            id: "deezer:123".into(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            title: "Song".into(),
            ..Default::default()
        };
        ctx.store.cache_track(&track).unwrap();
        ctx.store.cache_guest_lookup(&track).unwrap();
        {
            let mut state = p.lock();
            let active = state.as_mut().unwrap();
            active.speaker = Some(guest.id.clone());
            active.output = Some(Output::default());
        }
        CALLER
            .scope(
                guest,
                p.tool(ctx, "party_add_to_queue", &json!({"trackId":track.id})),
            )
            .await
            .unwrap();
        let view = p.host_view(ctx).unwrap();
        assert_eq!(view["status"], "paused");
        assert_eq!(view["nowPlaying"]["track"]["id"], track.id);
        let result = p
            .tool(ctx, "party_end", &json!({"savePlaylist":true}))
            .await
            .unwrap();
        assert!(result["playlist"].is_null());
        assert_eq!(ctx.store.user_created_playlist_ids().unwrap(), before);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn guest_start_has_an_empty_queue_and_preserves_listening_session() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        p.end(None, false).unwrap();
        let devices = &p.bound().unwrap().devices;
        let (_, token) = devices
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
        let d = devices.authenticate(&token).unwrap();
        let before = engine(ctx).unwrap().queue_position();
        p.start_for_listening_guest(ctx, &json!({}), &d).unwrap();
        let state = CALLER
            .scope(
                d.clone(),
                p.tool(ctx, "party_control", &json!({"action":"state"})),
            )
            .await
            .unwrap();
        assert_eq!(state["isHost"], true);
        assert_eq!(state["isSpeaker"], true);
        assert_eq!(state["playback"]["queueTotal"], 0);
        let track = Track {
            id: "deezer:123".into(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            title: "Song".into(),
            ..Default::default()
        };
        ctx.store.cache_track(&track).unwrap();
        ctx.store.cache_guest_lookup(&track).unwrap();
        let ((member, _, _), _) = p
            .join(p.generation().as_deref(), Some("Ann"), None)
            .unwrap();
        let add = json!({"trackId":track.id});
        let state_args = json!({"action":"state"});
        let control = |action: &str, entry: &Value, state: &Value| {
            json!({
                "action":action,"partyId":state["partyId"],"revision":state["revision"],"entryId":entry
            })
        };
        let first = CALLER
            .scope(member.clone(), p.tool(ctx, "party_add_to_queue", &add))
            .await
            .unwrap();
        CALLER
            .scope(member.clone(), async {
                let state = p.tool(ctx, "party_control", &state_args).await.unwrap();
                assert_eq!(state["playback"]["status"], "paused");
                let view = p.guest_view(ctx).unwrap();
                assert_eq!(view["nowPlaying"]["removable"], true);
                assert_eq!(view["nowPlaying"]["started"], false);
                let remove = control("removeOwn", &first["entryId"], &state);
                let reply = p.tool(ctx, "party_control", &remove).await.unwrap();
                assert_eq!(reply, json!({"changed":true}));
                for id in [&member.id, &d.id] {
                    assert!(!reply.to_string().contains(id.as_str()));
                }
                let fresh = p.tool(ctx, "party_control", &state_args).await.unwrap();
                assert_ne!(fresh["revision"], state["revision"]);
                assert!(fresh["playback"]["nowPlaying"].is_null());
                let retry = control("removeOwn", &first["entryId"], &fresh);
                assert_eq!(
                    p.tool(ctx, "party_control", &retry).await.unwrap_err().code,
                    ErrorCode::PermissionDenied
                );
            })
            .await;
        let fresh = CALLER
            .scope(d.clone(), p.tool(ctx, "party_control", &state_args))
            .await
            .unwrap();
        let added = p
            .output_action(
                ctx,
                &d.id,
                &json!({"action":"add","trackId":track.id,
            "partyId":fresh["partyId"],"revision":fresh["revision"]}),
            )
            .unwrap();
        let entry = &added["entryId"];
        let fresh = CALLER
            .scope(member.clone(), p.tool(ctx, "party_control", &state_args))
            .await
            .unwrap();
        let remove = control("removeOwn", entry, &fresh);
        assert!(CALLER
            .scope(member.clone(), p.tool(ctx, "party_control", &remove))
            .await
            .is_err());
        let mut play = control("pause", entry, &fresh);
        play["paused"] = json!(false);
        let playing = p.output_action(ctx, &d.id, &play).unwrap();
        assert_eq!(
            CALLER
                .scope(member.clone(), async { p.guest_view(ctx).unwrap() })
                .await["nowPlaying"]["started"],
            false
        );
        let mut report = control("report", entry, &playing);
        report["position"] = json!(1.);
        p.output_action(ctx, &d.id, &report).unwrap();
        let observed = CALLER
            .scope(member, async { p.guest_view(ctx).unwrap() })
            .await;
        assert_eq!(observed["nowPlaying"]["started"], true);
        assert_eq!(observed["nowPlaying"]["removable"], false);
        let remove = control("removeOwn", entry, &playing);
        assert!(CALLER
            .scope(d.clone(), p.tool(ctx, "party_control", &remove))
            .await
            .is_err());
        assert_eq!(engine(ctx).unwrap().queue_position(), before);
        assert!(p.starter_stream(&d, &track.id));
        assert_eq!(p.lock().as_ref().unwrap().history().len(), 1);
        let drop_entry = control("drop", entry, &playing);
        assert_eq!(
            p.output_action(ctx, &d.id, &drop_entry).unwrap(),
            json!({"changed":true})
        );
        p.end(Some(ctx), false).unwrap();
        assert!(devices.authenticate(&token).is_some());
        host.shutdown().await;
    }
}
