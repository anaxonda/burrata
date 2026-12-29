//! Playlist creation, track additions and bookmarks.
use crate::{
    args::string_array,
    args::{str_arg, usize_arg},
    support::{dry_run_requested, idempotent_id, planned_change, IDEMPOTENCY_KEY},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::playlist_dry_run::playlist_dry_run_additions;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "create_playlist",
    "add_tracks_to_playlist",
    "move_playlist_entry",
    "remove_playlist_entries",
];

fn playlist_error(message: String) -> CommandError {
    if message.contains("out of range") || message.contains("holds a different track") {
        CommandError::invalid_argument(message)
    } else if message.contains("not found") {
        CommandError::new(ErrorCode::NotFound, message)
    } else {
        CommandError::failed(message)
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "create_playlist" => {
                let _guard = ctx.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                let name = str_arg(&a, "name", 120)?;
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let signature = json!({"name":name});
                let mut idempotency = None;
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(CommandError::invalid_argument("idempotencyKey too long"));
                    }
                    let mut db = ctx
                        .store
                        .get_json_preference(IDEMPOTENCY_KEY)
                        .map_err(CommandError::failed)?
                        .unwrap_or_else(|| json!({}));
                    if !db.is_object() {
                        db = json!({});
                    }
                    if let Some(id) = idempotent_id(&db, key, "create_playlist", &signature)? {
                        return Ok(if dry_run {
                            planned_change(
                                "create_playlist",
                                json!({"name":name,"playlistId":id,"reused":true}),
                            )
                        } else {
                            json!({"playlistId":id,"reused":true})
                        });
                    }
                    idempotency = Some(db);
                }
                if dry_run {
                    return Ok(planned_change(
                        "create_playlist",
                        json!({"name":name,"reused":false}),
                    ));
                }
                let playlist = ctx
                    .store
                    .create_collection(&name)
                    .map_err(CommandError::failed)?;
                if let Some(mut db) = idempotency {
                    db[key] = json!({"operation":"create_playlist","signature":signature,"id":playlist.id});
                    ctx.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(CommandError::failed)?;
                }
                ctx.notify_library();
                json!({"playlistId":playlist.id,"reused":false})
            }
            "add_tracks_to_playlist" => {
                let _guard = ctx.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                let id = str_arg(&a, "playlistId", 300)?;
                let mut ids = string_array(&a, "trackIds", 500)?;
                let mut seen = std::collections::HashSet::new();
                ids.retain(|v| seen.insert(v.clone()));
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let signature = json!({"playlistId":id,"trackIds":ids});
                let mut db = ctx
                    .store
                    .get_json_preference(IDEMPOTENCY_KEY)
                    .map_err(CommandError::failed)?
                    .unwrap_or_else(|| json!({}));
                if !db.is_object() {
                    db = json!({});
                }
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(CommandError::invalid_argument("idempotencyKey too long"));
                    }
                    if let Some(playlist_id) =
                        idempotent_id(&db, key, "add_tracks_to_playlist", &signature)?
                    {
                        return Ok(if dry_run {
                            planned_change(
                                "add_tracks_to_playlist",
                                json!({"playlistId":playlist_id,"reused":true,"trackIdsToAdd":[]}),
                            )
                        } else {
                            json!({"playlistId":playlist_id,"reused":true})
                        });
                    }
                }
                let original = ctx
                    .store
                    .list_collections()
                    .map_err(CommandError::failed)?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "Playlist was not found")
                    })?;
                let mut ts = Vec::new();
                for tid in ids {
                    ts.push(
                        ctx.store
                            .get_track(&tid)
                            .map_err(CommandError::failed)?
                            .ok_or_else(|| {
                                CommandError::new(
                                    ErrorCode::NotFound,
                                    format!("Track was not found: {tid}"),
                                )
                            })?,
                    );
                }
                let browser_snapshot = if ctx
                    .store
                    .is_browser_source_collection(&id)
                    .map_err(CommandError::failed)?
                {
                    let copy_name = format!("{} (Copy)", original.name);
                    if copy_name.chars().count() > 120 {
                        return Err(CommandError::failed(
                            "Collection name must contain 1–120 characters",
                        ));
                    }
                    let snapshot = ctx
                        .store
                        .list_browser_imports()
                        .map_err(CommandError::failed)?
                        .into_iter()
                        .find(|import| import.collection_id == id)
                        .ok_or_else(|| {
                            CommandError::new(
                                ErrorCode::NotFound,
                                "No saved browser playlist snapshot was found",
                            )
                        })?;
                    let existing = ctx
                        .store
                        .load_browser_import(&snapshot.id)
                        .map_err(CommandError::failed)?
                        .tracks;
                    Some((copy_name, existing))
                } else {
                    None
                };
                if dry_run {
                    let copy_name = browser_snapshot.as_ref().map(|(name, _)| name);
                    let snapshot = browser_snapshot
                        .as_ref()
                        .map(|(_, tracks)| tracks.as_slice());
                    let additions = playlist_dry_run_additions(&ctx.store, &id, &ts, snapshot)
                        .map_err(CommandError::failed)?;
                    return Ok(planned_change(
                        "add_tracks_to_playlist",
                        json!({
                            "playlistId":id, "copyName":copy_name, "trackIdsToAdd":additions, "reused":false
                        }),
                    ));
                }
                let target_id = if let Some((copy_name, existing)) = browser_snapshot {
                    let copied = ctx
                        .store
                        .create_collection(&copy_name)
                        .map_err(CommandError::failed)?;
                    ctx.store
                        .replace_playlist_entries(&copied.id, &existing)
                        .map_err(CommandError::failed)?;
                    copied.id
                } else {
                    id.clone()
                };
                let before = ctx
                    .store
                    .list_tracks("collection", Some(&target_id))
                    .map_err(CommandError::failed)?
                    .len();
                crate::shared::record_entry_origin(&ctx.store, &target_id, &ts)
                    .map_err(CommandError::failed)?;
                ctx.store
                    .add_to_collection(&target_id, &ts)
                    .map_err(CommandError::failed)?;
                burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
                    &ctx.store,
                    &target_id,
                )
                .map_err(CommandError::failed)?;
                let added = ctx
                    .store
                    .list_tracks("collection", Some(&target_id))
                    .map_err(CommandError::failed)?
                    .len()
                    .saturating_sub(before);
                if !key.is_empty() {
                    db[key] = json!({"operation":"add_tracks_to_playlist","signature":signature,"id":target_id});
                    ctx.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(CommandError::failed)?;
                }
                ctx.notify_library();
                json!({"added":added,"playlistId":target_id,"copied":target_id!=id,"reused":false})
            }
            "move_playlist_entry" => {
                let _guard = ctx.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                // The UI names the playlist `collectionId`.
                let id = match crate::args::optional_str_arg(&a, "collectionId", 300)? {
                    Some(id) => id,
                    None => str_arg(&a, "playlistId", 300)?,
                };
                let from = usize_arg(&a, "from", 1_000_000)?
                    .ok_or_else(|| CommandError::invalid_argument("from is required"))?;
                let to = usize_arg(&a, "to", 1_000_000)?
                    .ok_or_else(|| CommandError::invalid_argument("to is required"))?;
                let expect = a.get("trackId").and_then(Value::as_str);
                let expect_digest = a.get("expectedDigest").and_then(Value::as_str);
                let edit = ctx
                    .playlist_edit
                    .clone()
                    .ok_or_else(|| CommandError::failed("Playlist editing is unavailable"))?;
                let outcome = crate::shared::move_playlist_entry(
                    &ctx.store,
                    &id,
                    from,
                    to,
                    expect,
                    expect_digest,
                    dry_run,
                    |store, id| edit.existing_editable_collection(store, id),
                    |store, id| edit.ensure_editable_collection(store, id),
                )
                .map_err(playlist_error)?;
                let details = json!({
                    "playlistId":outcome.playlist_id,"trackId":outcome.track_id,
                    "from":from,"to":to,"changed":outcome.changed,
                    "orderDigestBefore":outcome.digest_before,"orderDigest":outcome.digest_after,
                    "copied":outcome.playlist_id != id
                });
                if dry_run {
                    planned_change("move_playlist_entry", details)
                } else {
                    ctx.notify_library();
                    details
                }
            }
            "remove_playlist_entries" => {
                let _guard = ctx.mutations.lock().await;
                if burrata_store::storage::guest_search_scope()
                    .is_some_and(|g| !g.removal_access.is_some_and(|live| live()))
                {
                    return Err(CommandError::failed(
                        "The host has not shared this with guests",
                    ));
                }
                let dry_run = dry_run_requested(&a)?;
                let id = str_arg(&a, "playlistId", 300)?;
                let edit = ctx
                    .playlist_edit
                    .clone()
                    .ok_or_else(|| CommandError::failed("Playlist editing is unavailable"))?;
                if a["undoGuestRemoval"] == true {
                    ctx.store
                        .undo_guest_removal(&id, dry_run)
                        .map_err(playlist_error)?;
                    if !dry_run {
                        burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(&ctx.store,&id).map_err(playlist_error)?;
                        ctx.notify_library();
                    }
                    return Ok(json!({"playlistId":id,"restored":!dry_run}));
                }
                if burrata_store::storage::is_guest_call()
                    && edit
                        .existing_editable_collection(&ctx.store, &id)
                        .map_err(playlist_error)?
                        .is_some()
                {
                    return Err(CommandError::failed("Choose the editable playlist."));
                }
                if let Some(entries) = a.get("entries") {
                    // Specific entries: by their id, or the ordinal-th copy of each track.
                    let entries = entries
                        .as_array()
                        .filter(|rows| !rows.is_empty() && rows.len() <= 500)
                        .ok_or_else(|| {
                            CommandError::invalid_argument("entries must hold 1-500 items")
                        })?
                        .iter()
                        .map(|row| {
                            let track = row
                                .get("trackId")
                                .and_then(Value::as_str)
                                .filter(|id| !id.is_empty() && id.len() <= 500);
                            let ordinal = row
                                .get("ordinal")
                                .and_then(Value::as_u64)
                                .filter(|ordinal| *ordinal < 100_000);
                            let entry_id = row
                                .get("entryId")
                                .and_then(Value::as_str)
                                .filter(|id| !id.is_empty() && id.len() <= 100);
                            match track {
                                Some(track) if entry_id.is_some() || ordinal.is_some() => {
                                    Ok(crate::shared::EntryToRemove {
                                        track_id: track.to_owned(),
                                        entry_id: entry_id.map(str::to_owned),
                                        ordinal: ordinal.map(|ordinal| ordinal as usize),
                                    })
                                }
                                _ => Err(CommandError::invalid_argument(
                                    "Each entry needs a trackId and an entryId or an ordinal",
                                )),
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let mut result = crate::shared::remove_playlist_occurrence_entries(
                        &ctx.store,
                        &id,
                        &entries,
                        dry_run,
                        |store, id| edit.editable_collection_entries(store, id),
                    )
                    .map_err(playlist_error)?;
                    return if dry_run {
                        Ok(planned_change("remove_playlist_entries", result))
                    } else {
                        if result["removed"].as_array().is_some_and(|v| !v.is_empty()) {
                            ctx.notify_library();
                        }
                        result["copied"] = json!(result["playlistId"] != json!(id));
                        Ok(result)
                    };
                }
                let track_ids = string_array(&a, "trackIds", 500)?;
                if track_ids.is_empty() {
                    return Err(CommandError::invalid_argument("trackIds must not be empty"));
                }
                let mut result = crate::shared::remove_playlist_entries(
                    &ctx.store,
                    &id,
                    &track_ids,
                    dry_run,
                    |store, id| edit.ensure_editable_collection(store, id),
                )
                .map_err(playlist_error)?;
                if dry_run {
                    planned_change("remove_playlist_entries", result)
                } else {
                    if result["removed"].as_array().is_some_and(|v| !v.is_empty()) {
                        ctx.notify_library();
                    }
                    result["copied"] = json!(result["playlistId"] != json!(id));
                    result
                }
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result)
    })
}
