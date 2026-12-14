//! Managed provider session, auto-tag, browser request and import playback-mode tools.
use crate::{
    args::{str_arg, string_array, usize_arg, MAX_PAGE},
    tracks::{required_track, strip_file_fields},
    AutoTagHost, BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "request_browser_import",
    "set_import_playback_mode",
    "preview_verification_playlist_intent",
    "apply_verification_playlist_intent",
    "create_verification_playlist",
    "get_managed_provider_session_status",
    "start_managed_provider_login",
    "confirm_managed_provider_account",
    "return_youtube_login_to_music",
    "start_managed_provider_background",
    "stop_managed_provider_session",
    "import_provider_session",
    "get_autotag_status",
    "retry_autotag",
    "repair_download_source_tags",
    "review_autotag_candidate",
    "apply_autotag_review",
];

fn autotag_host(ctx: &ServiceCtx) -> Result<Arc<dyn AutoTagHost>, CommandError> {
    ctx.autotag
        .clone()
        .ok_or_else(|| CommandError::failed("Autotag manager is not configured"))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "request_browser_import" => {
                let url = str_arg(&a, "url", 4096)?;
                let browser = ctx
                    .browser
                    .clone()
                    .ok_or_else(|| CommandError::failed("Browser companion unavailable"))?;
                json!({"requestId":browser.request_import(&url).map_err(CommandError::failed)?,"status":"queued","browserStatus":browser.status()})
            }
            "set_import_playback_mode" => {
                let id = str_arg(&a, "trackId", 256)?;
                let mode = str_arg(&a, "mode", 16)?;
                if !matches!(mode.as_str(), "source" | "lookup") {
                    return Err(CommandError::invalid_argument(
                        "mode must be source or lookup",
                    ));
                }
                let track = required_track(&ctx.store, &id)?;
                if track.playback_range.is_some() || track.provider == "radio" {
                    return Err(CommandError::invalid_argument(
                        "Chapters and radio sources keep their exact source",
                    ));
                }
                let track = crate::shared::with_playback_mode(track, &mode);
                ctx.store
                    .cache_track(&track)
                    .map_err(CommandError::failed)?;
                json!({"trackId":id,"mode":mode})
            }
            "preview_verification_playlist_intent" => {
                let request = parse_verification_intent_approval(&a, false)?;
                ctx.provider_session
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider session unavailable"))?
                    .preview_verification_playlist_intent(&request.provider)
                    .map_err(CommandError::failed)?
            }
            "apply_verification_playlist_intent" => {
                let request = parse_verification_intent_approval(&a, true)?;
                ctx.provider_session
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider session unavailable"))?
                    .apply_verification_playlist_intent(
                        &request.provider,
                        request.intent_id.as_deref().unwrap(),
                        request.review_token.as_deref().unwrap(),
                        request.contract_hash.as_deref().unwrap(),
                    )
                    .await
                    .map_err(CommandError::failed)?
            }
            "create_verification_playlist" => {
                let provider = a
                    .get("provider")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CommandError::failed("Choose Spotify or YouTube"))?;
                let session = ctx
                    .provider_session
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider session is unavailable"))?;
                session
                    .create_verification_playlist(provider)
                    .await
                    .map_err(CommandError::failed)?
            }
            "import_provider_session" => {
                let provider = str_arg(&a, "provider", 32)?;
                if !matches!(provider.as_str(), "spotify" | "youtube") {
                    return Err(CommandError::invalid_argument(
                        "provider must be spotify or youtube",
                    ));
                }
                let cookie_header = str_arg(&a, "cookieHeader", 16 * 1024)?;
                let page_context = match a.get("pageContext") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(str_arg(&a, "pageContext", 2048)?),
                };
                ctx.provider_session
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider session is unavailable"))?
                    .import_session(&provider, &cookie_header, page_context.as_deref())
                    .await
                    .map_err(CommandError::failed)?
            }
            "get_managed_provider_session_status"
            | "start_managed_provider_login"
            | "confirm_managed_provider_account"
            | "return_youtube_login_to_music"
            | "start_managed_provider_background"
            | "stop_managed_provider_session" => {
                let session = ctx
                    .provider_session
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider session is unavailable"))?;
                let session = &session;
                let status = match name {
                    "get_managed_provider_session_status" => session.status(),
                    "start_managed_provider_background" => {
                        session.start_background().map_err(CommandError::failed)?
                    }
                    "stop_managed_provider_session" => {
                        session.stop().map_err(CommandError::failed)?
                    }
                    "return_youtube_login_to_music" => session
                        .return_youtube_login_to_music()
                        .await
                        .map_err(CommandError::failed)?,
                    _ => {
                        let provider = str_arg(&a, "provider", 32)?;
                        if !matches!(provider.as_str(), "spotify" | "youtube") {
                            return Err(CommandError::invalid_argument(
                                "provider must be spotify or youtube",
                            ));
                        }
                        if name == "start_managed_provider_login" {
                            session
                                .start_login(&provider)
                                .map_err(CommandError::failed)?
                        } else {
                            session
                                .confirm_account(&provider)
                                .await
                                .map_err(CommandError::failed)?
                        }
                    }
                };
                status
            }
            "get_autotag_status" => {
                let manager = autotag_host(ctx)?;
                let all = manager.records().map_err(CommandError::failed)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "retry_autotag" => {
                json!({"queued":autotag_host(ctx)?.retry(&str_arg(&a,"assetId",300)?).map_err(CommandError::failed)?})
            }
            "repair_download_source_tags" => autotag_host(ctx)?
                .repair_download_source_tags(&str_arg(&a, "assetId", 300)?)
                .await
                .map_err(CommandError::failed)?,
            "review_autotag_candidate" => {
                json!({"job":autotag_host(ctx)?.review(&str_arg(&a,"assetId",300)?,&str_arg(&a,"providerId",300)?).map_err(CommandError::failed)?})
            }
            "apply_autotag_review" => {
                // No field keys applies the review as it stands, as the app's own call does.
                let fields = if a.get("fieldKeys").is_some_and(|v| !v.is_null()) {
                    string_array(&a, "fieldKeys", 3)?
                } else {
                    Vec::new()
                };
                let mut value = autotag_host(ctx)?
                    .apply_review(&str_arg(&a, "assetId", 300)?, &fields)
                    .await
                    .map_err(CommandError::failed)?;
                if !ctx.caller.shows_host_paths() {
                    if let Some(obj) = value.as_object_mut() {
                        obj.remove("path");
                        if let Some(track) = obj.get_mut("track").and_then(Value::as_object_mut) {
                            track.remove("localPath");
                            strip_file_fields(&mut track["provenance"]);
                        }
                    }
                }
                value
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ))
            }
        };
        Ok(result)
    })
}

fn parse_verification_intent_approval(
    a: &Value,
    apply: bool,
) -> Result<VerificationIntentApproval, CommandError> {
    let r: VerificationIntentApproval = serde_json::from_value(a.clone())
        .map_err(|_| CommandError::invalid_argument("Invalid verification intent arguments"))?;
    if !matches!(r.provider.as_str(), "spotify" | "youtube") {
        return Err(CommandError::invalid_argument("Choose Spotify or YouTube"));
    }
    let hash = |v: Option<&str>| {
        v.is_some_and(|v| {
            v.len() == 64
                && v.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    };
    if apply {
        if !r.intent_id.as_deref().is_some_and(|id| {
            uuid::Uuid::parse_str(id)
                .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
        }) || !hash(r.review_token.as_deref())
            || !hash(r.contract_hash.as_deref())
        {
            return Err(CommandError::invalid_argument(
                "Approval requires exact intent ID, token and contract hash",
            ));
        }
    } else if a.as_object().is_none_or(|o| o.len() != 1) {
        return Err(CommandError::invalid_argument(
            "Preview accepts only provider",
        ));
    }
    Ok(r)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerificationIntentApproval {
    provider: String,
    #[serde(default)]
    intent_id: Option<String>,
    #[serde(default)]
    review_token: Option<String>,
    #[serde(default)]
    contract_hash: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_requires_explicit_complete_approval() {
        assert!(parse_verification_intent_approval(&json!({"provider":"spotify"}), false).is_ok());
        assert!(parse_verification_intent_approval(&json!({"provider":"spotify"}), true).is_err());
        let good = json!({"provider":"youtube","intentId":"123e4567-e89b-42d3-a456-426614174000","reviewToken":"a".repeat(64),"contractHash":"b".repeat(64)});
        assert!(parse_verification_intent_approval(&good, true).is_ok());
        let mut bad = good;
        bad["title"] = json!("arbitrary");
        assert!(parse_verification_intent_approval(&bad, true).is_err());
    }
}
