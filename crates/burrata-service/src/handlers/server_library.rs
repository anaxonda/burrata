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

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let provider = provider_of(name);
        match name {
            "browse_jellyfin" | "browse_subsonic" => browse_with(host(ctx)?, provider, &a),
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
