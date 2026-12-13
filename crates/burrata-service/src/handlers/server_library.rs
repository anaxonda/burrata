//! Subsonic/Navidrome and Jellyfin catalogs: browse the cached server library and refresh it.
//! The sessions belong to the host (`ServerLibraryHost`); the tools are the same for the app,
//! the CLI, the web player and Android.
use crate::{args::usize_arg, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use serde_json::Value;

pub(super) const NAMES: &[&str] = &[
    "browse_jellyfin",
    "refresh_jellyfin",
    "browse_subsonic",
    "refresh_subsonic",
];

fn provider_of(name: &str) -> &'static str {
    if name.ends_with("jellyfin") {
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

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let provider = provider_of(name);
        match name {
            "browse_jellyfin" | "browse_subsonic" => {
                let query = match a.get("query") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(q)) if q.chars().count() <= 500 => q.as_str(),
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "query must be text of at most 500 characters",
                        ))
                    }
                };
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let scope = a.get("scope").filter(|s| !s.is_null()).cloned();
                browse(ctx, provider, query, offset, limit, scope)
            }
            "refresh_jellyfin" | "refresh_subsonic" => host(ctx)?
                .refresh(provider)
                .await
                .map_err(CommandError::failed),
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
