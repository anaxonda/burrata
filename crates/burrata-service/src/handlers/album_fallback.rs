//! Playlists and videos of a whole album, for songs that have no source of their own.
use crate::{args::str_arg, tracks::required_track, BoxFuture, CommandError, ServiceCtx};
use burrata_providers::album_fallback;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &["find_album_sources", "set_album_source"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let track = required_track(&ctx.store, &str_arg(&a, "trackId", 512)?)?;
        if name == "set_album_source" {
            let (id, decision) = (str_arg(&a, "id", 80)?, str_arg(&a, "decision", 16)?);
            album_fallback::decide(&ctx.store, &track, &id, &decision)
                .map_err(CommandError::failed)?;
            return Ok(json!({ "ok": true }));
        }
        let own = ctx.clone();
        let lookup = Arc::new(crate::album_fallback::Lookup::new(move || {
            Some(own.clone())
        }));
        let album = album_fallback::look(&ctx.store, lookup, &track, true)
            .await
            .map_err(CommandError::failed)?;
        Ok(album_fallback::sources_of(&ctx.store, &track, &album))
    })
}
