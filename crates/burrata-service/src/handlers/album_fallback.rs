//! Playlists and videos of a whole album, for songs that have no source of their own.
use crate::{args::str_arg, tracks::required_track, BoxFuture, CommandError, ServiceCtx};
use burrata_providers::album_fallback::{self, playlist_link};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &["find_album_sources", "set_album_source"];

fn check_request(name: &str, a: &Value) -> Result<(), CommandError> {
    if !crate::dispatch::may_spend() {
        return Err(CommandError::failed(
            "Only the owner can manage album sources",
        ));
    }

    let allowed = match name {
        "find_album_sources" => {
            ["trackId", "spotifyAlbumId", "linkedOnly", "playlistUrl"].as_slice()
        }
        _ => ["trackId", "spotifyAlbumId", "decision", "id", "reviewId"].as_slice(),
    };
    if !a
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
    {
        return Err(CommandError::invalid_argument("Unknown album source field"));
    }
    Ok(())
}

fn spotify_album_id(a: &Value) -> Result<Option<&str>, CommandError> {
    a.get("spotifyAlbumId")
        .map(|value| {
            value
                .as_str()
                .filter(|s| burrata_core::spotify_catalog_identity::valid_spotify_id(s))
                .ok_or_else(|| {
                    CommandError::invalid_argument("Use the 22-character Spotify album ID")
                })
        })
        .transpose()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        check_request(name, &a)?;
        let album_id = spotify_album_id(&a)?;
        let track_id = str_arg(&a, "trackId", 512)?;
        let track = if let Some(album) = album_id {
            ctx.store
                .get_track(&track_id)
                .map_err(CommandError::failed)?
                .filter(|row| {
                    row.id == track_id && playlist_link::matches_spotify_album(row, album)
                })
                .ok_or_else(|| CommandError::failed(playlist_link::SPOTIFY_EDITION))?
        } else {
            required_track(&ctx.store, &track_id)?
        };
        if name == "set_album_source" {
            let (id, decision) = (str_arg(&a, "id", 80)?, str_arg(&a, "decision", 16)?);
            if decision == "link" {
                return playlist_link::confirm_for(
                    &ctx.store,
                    &track,
                    &id,
                    &str_arg(&a, "reviewId", 36)?,
                    album_id,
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
            if album_id.is_some() {
                return Err(CommandError::invalid_argument(
                    "Use link or unlink for a Spotify album",
                ));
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
            return burrata_store::storage::with_read_only_catalog_request(
                playlist_link::preview_for(&ctx.store, lookup.as_ref(), &track, &url, album_id),
            )
            .await
            .map_err(CommandError::failed);
        }
        // The automatic chooser is intentionally keyed more broadly than a
        // Spotify edition. A direct scoped find can show only its own link.
        if album_id.is_some() {
            let linked = playlist_link::status(&ctx.store, &track);
            return Ok(json!({
                "title":track.album,"artist":track.album_artist.as_ref().unwrap_or(&track.artist),
                "songs":linked["total"].as_u64().unwrap_or(0),
                "sources":[],"used":null,"chosen":null,"linked":linked
            }));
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

    #[tokio::test]
    async fn scoped_album_commands_deny_guests_and_read_only_callers_before_lookup() {
        use crate::dispatch::{Principal, CALLER};
        use burrata_store::storage::GUEST_CALLER;
        let args = json!({"trackId":"seed","spotifyAlbumId":"Abcdef0123456789ABCDEF"});
        for &name in NAMES {
            let denied = || async {
                assert_eq!(
                    check_request(name, &args).unwrap_err().message,
                    "Only the owner can manage album sources"
                );
            };
            GUEST_CALLER.scope(Default::default(), denied()).await;
            CALLER.scope(Principal::ReadOnly, denied()).await;
        }
    }

    #[test]
    fn both_commands_accept_only_an_exact_spotify_id() {
        let id = "Abcdef0123456789ABCDEF";
        assert_eq!(spotify_album_id(&json!({})).unwrap(), None);
        let args = json!({"trackId":"seed","spotifyAlbumId":id});
        for &name in NAMES {
            assert!(check_request(name, &args).is_ok());
        }
        assert_eq!(spotify_album_id(&args).unwrap(), Some(id));
        for bad in [
            Value::Null,
            json!(1),
            json!(""),
            json!(format!(" {id}")),
            json!("Abcdef0123456789ABCDE_"),
        ] {
            assert!(spotify_album_id(&json!({"spotifyAlbumId":bad})).is_err());
        }
    }

    #[test]
    fn clients_cannot_supply_approval_rows_or_inline_dry_run() {
        let command = "set_album_source";
        let mut args =
            json!({"trackId":"seed","decision":"link","id":"PL123456789","reviewId":"opaque"});
        assert!(check_request(command, &args).is_ok());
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
            assert!(check_request(command, &args).is_err());
            args.as_object_mut().unwrap().remove(key);
        }
        assert!(check_request("find_album_sources", &args).is_err());
    }
}
