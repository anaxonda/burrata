//! Subsonic/Navidrome and Jellyfin catalogs: browse the cached server library and refresh it.
//! The sessions belong to the host (`ServerLibraryHost`); the tools are the same for the app,
//! the CLI, the web player and Android.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "browse_jellyfin",
    "remap_saved_server_tracks",
    "refresh_jellyfin",
    "browse_subsonic",
    "refresh_subsonic",
    "get_jellyfin_status",
    "connect_jellyfin",
    "disconnect_jellyfin",
    "set_jellyfin_preferences",
    "get_jellyfin_track_artwork",
    "get_subsonic_status",
    "connect_subsonic",
    "disconnect_subsonic",
    "set_subsonic_preferences",
    "get_subsonic_track_artwork",
];

fn provider_of(name: &str) -> &'static str {
    if name.contains("jellyfin") {
        "jellyfin"
    } else {
        "subsonic"
    }
}

fn host(ctx: &ServiceCtx) -> Result<&dyn crate::ServerLibraryHost, CommandError> {
    ctx.server_library.as_deref().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Media-server libraries are unavailable on this host",
        )
    })
}

/// The cover of a media-server track as image bytes, for a reader that may play that track.
/// The caller authorizes the track; at most a few covers are fetched from the server at once.
pub async fn track_cover(
    ctx: &ServiceCtx,
    provider: &str,
    track_id: &str,
) -> Option<(&'static str, Vec<u8>)> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    static FETCHES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
    if !matches!(provider, "jellyfin" | "subsonic") {
        return None;
    }
    let host = host(ctx).ok()?;
    let _fetch = FETCHES.acquire().await.ok()?;
    let data = host.track_artwork(provider, track_id).await.ok()??;
    let (mime, encoded) = data.strip_prefix("data:")?.split_once(";base64,")?;
    let mime = ["image/jpeg", "image/png", "image/webp"]
        .into_iter()
        .find(|known| *known == mime)?;
    Some((mime, STANDARD.decode(encoded).ok()?))
}

/// One browse page as the host reports it, for the discovery search too.
pub(crate) fn browse(
    ctx: &ServiceCtx,
    provider: &str,
    query: &str,
    offset: usize,
    limit: usize,
    scope: Option<Value>,
) -> Result<Value, CommandError> {
    host(ctx)?
        .browse(provider, query, offset, limit, scope)
        .map_err(CommandError::failed)
}

/// Parse the browse arguments and ask the host.
fn browse_with(
    host: &dyn crate::ServerLibraryHost,
    provider: &str,
    a: &Value,
) -> Result<Value, CommandError> {
    let query = match a.get("query") {
        None | Some(Value::Null) => "",
        Some(Value::String(q)) if q.chars().count() <= 500 => q.as_str(),
        Some(_) => {
            return Err(CommandError::invalid_argument(
                "query must be text of at most 500 characters",
            ))
        }
    };
    let offset = usize_arg(a, "offset", 1_000_000)?.unwrap_or(0);
    let limit = usize_arg(a, "limit", 200)?.unwrap_or(50).max(1);
    let scope = a.get("scope").filter(|s| !s.is_null()).cloned();
    host.browse(provider, query, offset, limit, scope)
        .map_err(CommandError::failed)
}

/// The Jellyfin API key this server holds for its library connector, if any.
async fn server_key(ctx: &ServiceCtx) -> Option<String> {
    let connections = ctx.connections.clone();
    tokio::task::spawn_blocking(move || {
        connections
            .credential(crate::connectors::JELLYFIN_CREDENTIAL)
            .ok()
            .flatten()
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let provider = provider_of(name);
        match name {
            "remap_saved_server_tracks" => {
                let provider = match a.get("provider").and_then(Value::as_str) {
                    Some(p @ ("jellyfin" | "subsonic")) => p,
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "provider must be jellyfin or subsonic",
                        ))
                    }
                };
                let dry_run = a.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
                host(ctx)?
                    .remap_saved(provider, dry_run)
                    .await
                    .map_err(CommandError::failed)
            }
            "browse_jellyfin" | "browse_subsonic" => browse_with(host(ctx)?, provider, &a),
            "refresh_jellyfin" | "refresh_subsonic" => host(ctx)?
                .refresh(provider)
                .await
                .map_err(CommandError::failed),
            "get_jellyfin_status" | "get_subsonic_status" => {
                let mut status = host(ctx)?
                    .status(provider)
                    .await
                    .map_err(CommandError::failed)?;
                if provider == "jellyfin" {
                    // Only whether this server holds a Jellyfin API key, never the key.
                    status["serverKeyAvailable"] = json!(server_key(ctx).await.is_some());
                }
                Ok(status)
            }
            "connect_jellyfin" | "connect_subsonic" => {
                let endpoint = str_arg(&a, "endpoint", 2000)?;
                if a.get("useConfiguredApiKey").and_then(Value::as_bool) == Some(true) {
                    if provider != "jellyfin" {
                        return Err(CommandError::invalid_argument(
                            "useConfiguredApiKey applies to Jellyfin only",
                        ));
                    }
                    if a.get("username").is_some_and(|v| !v.is_null())
                        || a.get("password").is_some_and(|v| !v.is_null())
                    {
                        return Err(CommandError::invalid_argument(
                            "Send either a username and password or useConfiguredApiKey",
                        ));
                    }
                    let user = optional_str_arg(&a, "user", 500)?;
                    let key = server_key(ctx).await.ok_or_else(|| {
                        CommandError::failed("This server has no Jellyfin API key saved")
                    })?;
                    return host(ctx)?
                        .connect_with_key(provider, &endpoint, user.as_deref(), key)
                        .await
                        .map_err(CommandError::failed);
                }
                let username = str_arg(&a, "username", 500)?;
                let password = str_arg(&a, "password", 2000)?;
                host(ctx)?
                    .connect(provider, &endpoint, &username, password)
                    .await
                    .map_err(CommandError::failed)
            }
            "disconnect_jellyfin" | "disconnect_subsonic" => host(ctx)?
                .disconnect(provider)
                .await
                .map_err(CommandError::failed),
            "set_jellyfin_preferences" | "set_subsonic_preferences" => {
                let flag = |key: &str| {
                    a.get(key).and_then(Value::as_bool).ok_or_else(|| {
                        CommandError::invalid_argument(format!("{key} must be true or false"))
                    })
                };
                let visible = flag("visible")?;
                // allowFallback is optional: left out, the current choice stays.
                let allow_fallback = match a.get("allowFallback").filter(|v| !v.is_null()) {
                    Some(_) => flag("allowFallback")?,
                    None => host(ctx)?
                        .status(provider)
                        .await
                        .map_err(CommandError::failed)?["allowFallback"]
                        .as_bool()
                        .unwrap_or(false),
                };
                host(ctx)?
                    .preferences(provider, visible, allow_fallback)
                    .await
                    .map_err(CommandError::failed)
            }
            "get_jellyfin_track_artwork" | "get_subsonic_track_artwork" => {
                let track_id = str_arg(&a, "trackId", 2000)?;
                let artwork = host(ctx)?
                    .track_artwork(provider, &track_id)
                    .await
                    .map_err(CommandError::failed)?;
                Ok(serde_json::json!({"artwork": artwork}))
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake(Mutex<Vec<(String, String, usize, usize, Option<Value>)>>);
    impl crate::ServerLibraryHost for Fake {
        fn browse(
            &self,
            provider: &str,
            query: &str,
            offset: usize,
            limit: usize,
            scope: Option<Value>,
        ) -> Result<Value, String> {
            if provider == "down" {
                return Err("not connected".into());
            }
            self.0
                .lock()
                .unwrap()
                .push((provider.into(), query.into(), offset, limit, scope));
            Ok(json!({"tracks": [], "total": 0, "snapshotId": null}))
        }
        fn refresh<'a>(&'a self, _provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn status<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn connect<'a>(
            &'a self,
            _p: &'a str,
            _e: &'a str,
            _u: &'a str,
            _pw: String,
        ) -> BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn disconnect<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn preferences<'a>(
            &'a self,
            _p: &'a str,
            _v: bool,
            _f: bool,
        ) -> BoxFuture<'a, Result<Value, String>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn track_artwork<'a>(
            &'a self,
            _p: &'a str,
            _t: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }
    }

    #[test]
    fn browse_passes_query_paging_and_scope_to_the_host() {
        let fake = Fake::default();
        browse_with(&fake, "jellyfin", &json!({})).unwrap();
        browse_with(
            &fake,
            "subsonic",
            &json!({"query":"abba","offset":100,"limit":50,"scope":{"kind":"album","trackId":"subsonic:a.b"}}),
        )
        .unwrap();
        let calls = fake.0.lock().unwrap();
        assert_eq!(calls[0], ("jellyfin".into(), "".into(), 0, 50, None));
        assert_eq!(calls[1].1, "abba");
        assert_eq!((calls[1].2, calls[1].3), (100, 50));
        assert_eq!(calls[1].4.as_ref().unwrap()["kind"], "album");
    }

    #[test]
    fn browse_rejects_bad_arguments_and_reports_host_errors() {
        let fake = Fake::default();
        assert!(browse_with(&fake, "jellyfin", &json!({"query": 5})).is_err());
        assert!(browse_with(&fake, "jellyfin", &json!({"limit": 201})).is_err());
        assert!(browse_with(&fake, "down", &json!({})).is_err());
        assert!(fake.0.lock().unwrap().is_empty());
    }
}
