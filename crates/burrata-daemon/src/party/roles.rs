use super::output::{other_queue, Output};
use super::*;

const SERVER: &str = "server";
const ABSENT: Duration = Duration::from_secs(60);

fn denied() -> CommandError {
    err(
        ErrorCode::PermissionDenied,
        "This party action isn't available",
    )
}

impl Active {
    pub(super) fn present(&self, id: &str) -> bool {
        id == SERVER
            || self
                .guests
                .get(id)
                .is_some_and(|g| g.last_seen.elapsed() < ABSENT)
    }

    // Called before refreshing a heartbeat, so a late poll cannot restore authority.
    fn departures(&mut self) -> bool {
        let mut changed = false;
        if self.request.as_deref().is_some_and(|id| !self.present(id)) {
            self.request = None;
            changed = true;
        }
        if self.speaker.as_deref().is_some_and(|id| !self.present(id)) {
            self.speaker = None;
            changed = true;
        }
        if self.host.as_deref().is_some_and(|id| !self.present(id)) {
            self.request = None;
            self.host = match self.rules.host_leaves {
                HostLeaves::End => return true,
                HostLeaves::Anyone => None,
                HostLeaves::Longest => self
                    .guests
                    .iter()
                    .filter(|(id, _)| self.present(id))
                    .min_by_key(|(_, g)| g.joined)
                    .map(|(id, _)| id.clone()),
            };
            changed = true;
        }
        self.expire_output();
        if changed {
            self.revision += 1;
        }
        false
    }

    pub(super) fn remove_member(
        &mut self,
        bound: &Bound,
        id: &str,
        block: bool,
    ) -> Result<GuestRec, CommandError> {
        let devices = &bound.devices;
        let guest = self
            .guests
            .remove(id)
            .ok_or_else(|| err(ErrorCode::NotFound, "No such guest in this party"))?;
        if block {
            if let Some(client) = &guest.client {
                self.blocked_clients.insert(client.clone());
            }
            self.blocked += 1;
        }
        self.votes.remove(id);
        if self.starter.as_deref() == Some(id) {
            if block {
                // They know the link. Invalidate it, including joins between
                // redemption and registration.
                bound.web.invites.revoke_role(Role::Party);
                let left = self.code_expires_at.saturating_sub(now_unix());
                self.code = bound
                    .web
                    .invites
                    .issue(Role::Party, Duration::from_secs(left), true)
                    .0;
                self.qr_cache = None;
            }
            self.starter = None;
            devices.set_party_starter(id, false);
            devices.end_party_streams(id);
        } else {
            devices.revoke_id(id).map_err(CommandError::failed)?;
        }
        Ok(guest)
    }

    fn change(&mut self, actor: &str, args: &Value, bound: &Bound) -> Result<bool, CommandError> {
        self.check_revision(args)?;
        let host = self.host.as_deref() == Some(actor);
        let target = args["target"].as_str().unwrap_or("");
        let action = args["action"].as_str().unwrap_or("");
        let mut next = None;
        match action {
            "reclaim" if actor == SERVER => {
                self.rules.host_control = PauseControl::Host;
                next = Some(SERVER.to_string());
            }
            "give" if host && self.present(target) => next = Some(target.to_owned()),
            "request"
                if !host
                    && (self.host.is_none()
                        || self.rules.host_control == PauseControl::Everyone) =>
            {
                if self.host.is_none() || self.rules.takeover == Takeover::Immediate {
                    next = Some(actor.to_owned())
                } else if self.request.is_none() {
                    self.request = Some(actor.to_owned())
                } else {
                    return Err(denied());
                }
            }
            "approve"
                if host && self.request.as_deref() == Some(target) && self.present(target) =>
            {
                next = Some(target.to_owned())
            }
            "refuse" if host => self.request = None,
            "end" if host => return Ok(true),
            "settings" if host => {
                let patch = object(&args["settings"], SETTING_KEYS)?;
                if patch.contains_key("lyrics")
                    || patch.contains_key("catalogPages")
                    || patch.contains_key("beats")
                    || patch.contains_key("aiMatching")
                    || patch.contains_key("libraryAccess")
                    || patch.contains_key("shareLibrary")
                {
                    return Err(denied());
                }
                let mut rules = self.rules.clone();
                rules.apply(&patch)?;
                self.rules = rules;
                self.request = None;
            }
            "block" | "remove" if host && target != actor => {
                self.remove_member(bound, target, action == "block")?;
                self.departures();
            }
            _ => return Err(denied()),
        }
        if let Some(id) = next {
            self.host = Some(id);
            self.request = None;
        }
        self.revision += 1;
        Ok(false)
    }
}

impl Party {
    pub(super) fn checked_member<'a>(
        &self,
        state: &'a mut Option<Active>,
        actor: &str,
    ) -> Result<&'a mut Active, CommandError> {
        if let Some(a) = state.as_mut() {
            self.prune(a);
        }
        self.expire_roles(state);
        let a = state.as_mut().ok_or_else(no_party)?;
        if !a.present(actor)
            || (actor != SERVER && self.bound()?.devices.transfer_revision(actor).is_none())
        {
            return Err(denied());
        }
        Ok(a)
    }

    pub(super) fn actor() -> Result<String, CommandError> {
        match CALLER.try_with(Clone::clone).ok() {
            None => Ok(SERVER.into()),
            Some(d) if d.is_guest() => Ok(d.id),
            Some(d)
                if d.is_embedded()
                    || d.tier >= crate::tokens::Tier::Manage
                    || (d.device_type == crate::device_access::DeviceType::Browser
                        && d.tier == crate::tokens::Tier::Control) =>
            {
                Ok(SERVER.into())
            }
            _ => Err(denied()),
        }
    }

    // Authorize just this occurrence while holding the same gate as start/end
    // and role changes. The engine validates the occurrence again on dispatch.
    pub(super) async fn native_control(
        &self,
        ctx: &ServiceCtx,
        actor: &str,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let entry = args["entryId"].as_str().ok_or_else(denied)?;
        let playback = engine(ctx)?;
        let command = {
            let mut state = self.lock();
            let a = self.checked_member(&mut state, actor)?;
            a.check_revision(args)?;
            let allowed = if args["action"] == "removeOwn" {
                a.owns_unplayed(actor, entry)
            } else {
                a.host.as_deref() == Some(actor)
            };
            if !allowed || a.output.is_some() {
                return Err(denied());
            }
            let (entries, index, status) = playback.queue_position();
            let at = entries
                .iter()
                .position(|id| id == entry)
                .filter(|at| *at >= index)
                .ok_or_else(denied)?;
            let command = match args["action"].as_str() {
                Some("removeOwn") if at > index || status == "idle" => {
                    json!({"action":"remove_many","indices":[at],"expectedEntryId":entry,"pendingOnly":true})
                }
                Some("drop") if at == index && status != "idle" => {
                    json!({"action":"next","expectedEntryId":entry})
                }
                Some("drop") => {
                    json!({"action":"remove_many","indices":[at],"expectedEntryId":entry})
                }
                Some("pause")
                    if at == index
                        && matches!(
                            status.as_str(),
                            "playing" | "paused" | "buffering" | "resolving"
                        ) =>
                {
                    let paused = args["paused"].as_bool().ok_or_else(denied)?;
                    json!({"action":if paused{"pause"}else{"resume"},"expectedStatus":status,"unchangedSince":playback.generation(),"expectedEntryId":entry})
                }
                _ => return Err(denied()),
            };
            a.transfer = None;
            a.revision += 1;
            command
        };
        playback.execute(command).await.map_err(|_| denied())?;
        Ok(json!({"changed":true}))
    }

    pub(super) fn expire_roles(&self, state: &mut Option<Active>) {
        let revision = state.as_ref().map(|a| a.revision);
        let previous = state.as_ref().and_then(|a| a.speaker.clone());
        if state.as_mut().is_some_and(Active::departures) {
            let _ = self.finish(state.take().unwrap(), None, false);
        } else if let (Some(id), Ok(bound)) = (previous, self.bound()) {
            if id != SERVER && state.as_ref().is_some_and(|a| a.speaker.is_none()) {
                bound.devices.end_party_streams(&id);
            }
        }
        if let Some(a) = state.as_ref().filter(|a| Some(a.revision) != revision) {
            let _ = self.checkpoint(a);
        }
    }

    pub(super) fn control(
        &self,
        ctx: Option<&ServiceCtx>,
        args: &Value,
    ) -> Result<Value, CommandError> {
        let bound = self.bound()?;
        let actor = Self::actor()?;
        let actor = actor.as_str();
        let mut state = self.lock();
        let a = self.checked_member(&mut state, actor)?;
        if args["action"] != "state" && a.change(actor, args, bound)? {
            return self.finish(state.take().unwrap(), None, false);
        }
        let mut view = a.roles(actor);
        if let Some(ctx) = ctx {
            view["playback"] = self.queue_view(ctx, a, false)?;
            if let (SERVER, Some(entry)) = (actor, a.output.as_ref().and_then(Output::entry)) {
                view["output"]["otherQueue"] = json!(other_queue(engine(ctx)?, entry));
            }
        }
        if a.host.as_deref() == Some(actor) {
            view["link"] = self.link(&bound.web, a)?;
            view["members"] = json!(a
                .guests
                .iter()
                .map(|(id, g)| json!({"id":id,"name":g.name,"connected":a.present(id)}))
                .collect::<Vec<_>>());
            let mut settings = json!(a.rules);
            settings.as_object_mut().unwrap().remove("libraryAccess");
            view["settings"] = settings;
        }
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::party::tests::fixture;

    #[tokio::test]
    async fn concurrent_takeovers_and_late_approval_after_block() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(dir.path());
        let join = || p.join(Some("first"), None, None).unwrap().0 .0;
        let (one, two) = (join(), join());
        {
            let mut lock = p.lock();
            let a = lock.as_mut().unwrap();
            a.host = Some(SERVER.into());
            a.rules.host_control = PauseControl::Everyone;
        }
        let request = json!({"action":"request","revision":0,"partyId":"first"});
        let call = |d: Device| {
            CALLER.scope(d, async {
                let _g = p.gate.lock().await;
                p.control(None, &request)
            })
        };
        let (x, y) = tokio::join!(call(one.clone()), call(two.clone()));
        assert_ne!(x.is_ok(), y.is_ok());
        let pending = p.control(None, &json!({"action":"state"})).unwrap();
        assert_eq!(pending["host"], SERVER);
        let give =
            json!({"action":"approve","target":pending["request"],"revision":1,"partyId":"first"});
        p.control(
            None,
            &json!({"action":"block","target":pending["request"],"revision":1,"partyId":"first"}),
        )
        .unwrap();
        assert!(p.control(None, &give).is_err());
        assert_eq!(p.lock().as_ref().unwrap().host.as_deref(), Some(SERVER));
    }

    #[tokio::test]
    async fn takeover_needs_explicit_approval_and_owner_can_reclaim() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(dir.path());
        let ((one, _, _), _) = p.join(Some("first"), None, None).unwrap();
        let ((two, _, _), _) = p.join(Some("first"), None, None).unwrap();
        p.lock().as_mut().unwrap().host = Some(SERVER.into());
        let request = json!({"action":"request","revision":0,"partyId":"first"});
        assert!(CALLER
            .scope(one.clone(), async { p.control(None, &request) })
            .await
            .is_err());
        p.lock().as_mut().unwrap().rules.host_control = PauseControl::Everyone;
        CALLER
            .scope(one.clone(), async { p.control(None, &request) })
            .await
            .unwrap();
        let approve = json!({"action":"approve","target":one.id,"revision":1,"partyId":"first"});
        assert!(CALLER
            .scope(one.clone(), async { p.control(None, &approve) })
            .await
            .is_err());
        assert_eq!(p.control(None, &approve).unwrap()["host"], one.id);
        assert!(p.control(None, &approve).is_err());
        let patch = json!({"action":"settings","partyId":"first","revision":2,"settings":{"takeover":"immediate"}});
        CALLER
            .scope(one, async { p.control(None, &patch) })
            .await
            .unwrap();
        let now = json!({"action":"request","revision":3,"partyId":"first"});
        assert_eq!(
            CALLER
                .scope(two.clone(), async { p.control(None, &now) })
                .await
                .unwrap()["host"],
            two.id
        );
        assert_eq!(
            p.control(
                None,
                &json!({"action":"reclaim","revision":4,"partyId":"first"})
            )
            .unwrap()["host"],
            SERVER
        );
        let retry = json!({"action":"request","revision":5,"partyId":"first"});
        assert!(CALLER
            .scope(two, async { p.control(None, &retry) })
            .await
            .is_err());
        assert_eq!(
            p.lock().as_ref().unwrap().rules.host_control,
            PauseControl::Host
        );
    }

    #[tokio::test]
    async fn guest_host_cannot_expand_grants_or_use_owner_tools() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(dir.path());
        let d = p.join(Some("first"), None, None).unwrap().0 .0;
        p.lock().as_mut().unwrap().host = Some(d.id.clone());
        let registry = burrata_service::catalog::registry();
        let policy = crate::remote::RemotePolicy {
            remote_manage: true,
        };
        for name in [
            "set_guest_access",
            "get_party",
            "set_party_settings",
            "party_end",
            "get_device_sync_status",
            "update_settings",
            "list_notes",
        ] {
            assert!(
                policy
                    .check_device(&d, registry.lookup(name).unwrap())
                    .is_err(),
                "{name}"
            );
        }
        CALLER.scope(d,async{
            for settings in [json!({"lyrics":true}),json!({"catalogPages":true}),json!({"beats":true}),json!({"aiMatching":true}),json!({"shareLibrary":true}),json!({"libraryAccess":{"savedLibrary":true}})]{
                assert!(p.control(None,&json!({"action":"settings","partyId":"first","revision":0,"settings":settings})).is_err());
            }
            assert!(p.control(None,&json!({"action":"reclaim","partyId":"first","revision":0})).is_err());
        }).await;
    }

    #[tokio::test]
    async fn blocked_host_cannot_approve_after_owner_removal() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::party::tests::test_host(dir.path()).await;
        let p = &daemon.service.party;
        let ctx = &daemon.service.ctx;
        let party = p.generation().unwrap();
        let join = || p.join(Some(&party), None, None).unwrap().0 .0;
        let (host, next) = (join(), join());
        p.control(
            None,
            &json!({"action":"give","partyId":party,"revision":0,"target":host.id}),
        )
        .unwrap();
        p.lock().as_mut().unwrap().rules.host_control = PauseControl::Everyone;
        CALLER
            .scope(
                next.clone(),
                p.tool(
                    ctx,
                    "party_control",
                    &json!({"partyId":party,"revision":1,"action":"request"}),
                ),
            )
            .await
            .unwrap();
        p.tool(ctx, "party_block_guest", &json!({"guestId":host.id}))
            .await
            .unwrap();
        assert!(!p.touch(&host.id));
        assert!(CALLER
            .scope(
                host,
                p.tool(
                    ctx,
                    "party_control",
                    &json!({"partyId":party,"revision":2,"action":"approve","target":next.id})
                )
            )
            .await
            .is_err());
        let view = p.control(None, &json!({"action":"state"})).unwrap();
        assert!(view["request"].is_null());
        assert_eq!(view["host"], next.id);
        daemon.shutdown().await;
    }

    #[test]
    fn restart_rejects_old_session_and_revision() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(dir.path());
        let ((device, token, _), _) = p.join(Some("first"), None, None).unwrap();
        drop(p);
        let fresh = fixture(dir.path());
        assert!(fresh
            .bound()
            .unwrap()
            .devices
            .authenticate(&token)
            .is_none());
        assert!(!fresh.touch(&device.id));
        fresh.lock().as_mut().unwrap().id = "second".into();
        assert!(fresh
            .control(
                None,
                &json!({"action":"reclaim","partyId":"first","revision":0})
            )
            .is_err());
    }

    #[test]
    fn sixty_seconds_loses_both_roles_and_obeys_departure_policy() {
        for policy in [HostLeaves::Longest, HostLeaves::Anyone, HostLeaves::End] {
            let dir = tempfile::tempdir().unwrap();
            let p = fixture(dir.path());
            let join = || p.join(Some("first"), None, None).unwrap().0 .0.id;
            let (first, host, _last) = (join(), join(), join());
            {
                let mut lock = p.lock();
                let a = lock.as_mut().unwrap();
                a.rules.host_leaves = policy;
                a.host = Some(host.clone());
                a.speaker = Some(host.clone());
                a.guests.get_mut(&host).unwrap().last_seen -= ABSENT;
            }
            assert_eq!(p.is_active(), policy != HostLeaves::End);
            if let Some(a) = p.lock().as_ref() {
                assert_eq!(a.host, (policy == HostLeaves::Longest).then_some(first));
                assert_eq!(a.speaker, None);
            };
        }
    }
}
