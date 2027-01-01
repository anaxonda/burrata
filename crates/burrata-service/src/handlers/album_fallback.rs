//! Playlists and videos of a whole album, for songs that have no source of their own.
use crate::{args::str_arg, tracks::required_track, BoxFuture, CommandError, ServiceCtx};
use burrata_providers::album_fallback::{self, playlist_link};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &["find_album_sources", "set_album_source"];

fn check_fields(name: &str, a: &Value) -> Result<(), CommandError> {
    let allowed = match name {
        "find_album_sources" => ["trackId", "linkedOnly", "playlistUrl"].as_slice(),
        _ => ["trackId", "decision", "id", "reviewId"].as_slice(),
    };
    if !a
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
    {
        return Err(CommandError::invalid_argument("Unknown album source field"));
    }
    Ok(())
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        if !crate::dispatch::may_spend() {
            return Err(CommandError::failed(
                "Only the owner can manage album sources",
            ));
        }
        check_fields(name, &a)?;
        let track = required_track(&ctx.store, &str_arg(&a, "trackId", 512)?)?;
        if name == "set_album_source" {
            let (id, decision) = (str_arg(&a, "id", 80)?, str_arg(&a, "decision", 16)?);
            if decision == "link" {
                return playlist_link::confirm(
                    &ctx.store,
                    &track,
                    &id,
                    &str_arg(&a, "reviewId", 36)?,
                )
                .map_err(CommandError::failed);
            }
            if a.get("reviewId").is_some() {
                return Err(CommandError::invalid_argument("reviewId requires link"));
            }
            if decision == "unlink" {
                return playlist_link::unlink(&ctx.store, &track, &id)
                    .map_err(CommandError::failed);
            }
            album_fallback::decide(&ctx.store, &track, &id, &decision)
                .map_err(CommandError::failed)?;
            return Ok(json!({ "ok": true }));
        }
        if let Some(flag) = a.get("linkedOnly") {
            if flag != true || a.get("playlistUrl").is_some() {
                return Err(CommandError::invalid_argument(
                    "Use linkedOnly alone and set it to true",
                ));
            }
            return Ok(json!({"linked":playlist_link::status(&ctx.store,&track)}));
        }
        let own = ctx.clone();
        let lookup = Arc::new(crate::album_fallback::Lookup::new(move || {
            Some(own.clone())
        }));
        if a.get("playlistUrl").is_some() {
            let url = str_arg(&a, "playlistUrl", 2048)?;
            return burrata_store::storage::with_read_only_catalog_request(playlist_link::preview(
                &ctx.store,
                lookup.as_ref(),
                &track,
                &url,
            ))
            .await
            .map_err(CommandError::failed);
        }
        let album = album_fallback::look(&ctx.store, lookup, &track, true)
            .await
            .map_err(CommandError::failed)?;
        let mut result = album_fallback::sources_of(&ctx.store, &track, &album);
        result["linked"] = playlist_link::status(&ctx.store, &track);
        Ok(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_cannot_supply_approval_rows_or_inline_dry_run() {
        let command = "set_album_source";
        let mut args =
            json!({"trackId":"seed","decision":"link","id":"PL123456789","reviewId":"opaque"});
        assert!(check_fields(command, &args).is_ok());
        for key in [
            "dryRun",
            "playlistUrl",
            "review",
            "songs",
            "track",
            "url",
            "credentials",
        ] {
            args[key] = json!(true);
            assert!(check_fields(command, &args).is_err());
            args.as_object_mut().unwrap().remove(key);
        }
        assert!(check_fields("find_album_sources", &args).is_err());
    }
}
