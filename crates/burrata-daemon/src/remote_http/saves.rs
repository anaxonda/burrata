//! A guest save is a one-shot deposit. The reservation is private and ephemeral.
//! Saving never grants a view of the host's recording, or future edit rights.
use super::*;
use crate::guest_access::{GuestPermissions, Reach};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Saves {
    pending: Mutex<HashMap<String, (String, String, Instant, GuestPermissions)>>,
}
impl Saves {
    pub(super) fn reservation(
        &self,
        device: &str,
        perms: &GuestPermissions,
        args: &Value,
    ) -> Option<String> {
        let id = args["playlistId"].as_str()?;
        let pending = self.pending.lock().ok()?;
        let (owner, name, time, grant) = pending.get(id)?;
        (owner == device
            && grant == perms
            && perms.save_playlists_on_server
            && time.elapsed() < Duration::from_secs(300))
        .then(|| name.clone())
    }

    pub(super) fn reserve(
        &self,
        device: &str,
        perms: &GuestPermissions,
        args: &Value,
        dry: bool,
    ) -> Result<Value, CommandError> {
        let name = args["name"]
            .as_str()
            .map(str::trim)
            .filter(|n| {
                !n.is_empty() && n.chars().count() <= 120 && !n.chars().any(char::is_control)
            })
            .ok_or_else(playlist_write_denied)?;
        if dry {
            return Ok(json!({"dryRun":true,"wouldSet":{"name":name}}));
        }
        let mut pending = self.pending.lock().map_err(|_| playlist_write_denied())?;
        pending.retain(|_, (_, _, t, _)| t.elapsed() < Duration::from_secs(300));
        if pending.len() >= 128
            || pending
                .values()
                .filter(|(owner, ..)| owner == device)
                .count()
                >= 8
        {
            return Err(playlist_write_denied());
        }
        let id = uuid::Uuid::new_v4().to_string();
        pending.insert(
            id.clone(),
            (
                device.to_owned(),
                name.to_owned(),
                Instant::now(),
                perms.clone(),
            ),
        );
        Ok(json!({"playlistId":id,"reused":false,"pending":true}))
    }

    pub(super) async fn finish(
        &self,
        state: &RemoteState,
        device: &str,
        perms: &GuestPermissions,
        args: &Value,
        name: String,
        dry: bool,
    ) -> Result<Value, CommandError> {
        let id = args["playlistId"]
            .as_str()
            .ok_or_else(playlist_write_denied)?
            .to_owned();
        let ids = args["trackIds"]
            .as_array()
            .ok_or_else(playlist_write_denied)?;
        let tracks: Vec<_> = {
            ids.iter()
                .map(|v| {
                    let id = v.as_str().unwrap_or_default();
                    (
                        id.to_owned(),
                        perms.search_online && crate::guest_access::is_online_stream_id(id),
                    )
                })
                .collect()
        };
        let access = perms.playlists_access();
        let selection = match access.mode {
            Reach::All => None,
            Reach::None => Some(vec![]),
            Reach::Selected => Some(access.playlists.clone()),
        };
        let store = state.service.ctx.store.clone();
        let devices = state.devices.clone();
        let grant = perms.clone();
        let owner = device.to_owned();
        let dest = id.clone();
        tokio::task::spawn_blocking(move || {
            store.save_guest_playlist(
                &owner,
                &dest,
                &name,
                &tracks,
                grant.shares_saved_library(),
                selection.as_deref(),
                dry,
                || devices.guest_commit_guard(&owner, &grant),
            )
        })
        .await
        .map_err(|_| playlist_write_denied())?
        .map_err(|reason| {
            if reason == "Guest playlist limit" {
                CommandError::new(
                    ErrorCode::GuestPlaylistLimit,
                    "This guest has reached the limit of 20 playlists saved to the host.",
                )
            } else {
                playlist_write_denied()
            }
        })?;
        if dry {
            return Ok(json!({"dryRun":true,"wouldSet":{"playlistId":id}}));
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&id);
        }
        Ok(json!({"playlistId":id,"added":ids.len(),"reused":false}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_reservations_are_private_bounded_and_revocable() {
        let saves = Saves::default();
        let mut p = GuestPermissions {
            save_playlists_on_server: true,
            ..Default::default()
        };
        let create = || saves.reserve("guest", &p, &json!({"name":"Trip"}), false);
        let args = create().unwrap();
        assert!(saves.reservation("guest", &p, &args).is_some());
        assert!(saves.reservation("other", &p, &args).is_none());
        for _ in 1..8 {
            create().unwrap();
        }
        assert!(create().is_err());
        p.save_playlists_on_server = false;
        assert!(saves.reservation("guest", &p, &args).is_none());
    }
}
