//! Destructive, local-only tools: `reset_application_settings`,
//! `clear_playback_history` and `factory_reset`. They are on the daemon's
//! catastrophic list (never offered to network clients) and are two-step:
//! `dryRun` says exactly what would be lost and returns a single-use
//! `confirmationToken` (valid two minutes, tied to the tool and this
//! process); the real call must send it back. `factory_reset` additionally
//! needs the typed word `RESET`, stages the reset and restarts the process
//! (the desktop restarts itself, a daemon exits so its supervisor restarts it).
use crate::{
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

pub(super) const NAMES: &[&str] = &[
    "reset_application_settings",
    "clear_playback_history",
    "factory_reset",
];

const TOKEN_TTL: Duration = Duration::from_secs(120);
const MAX_TOKENS: usize = 16;

static TOKENS: Mutex<Vec<(String, String, Instant)>> = Mutex::new(Vec::new());

pub(super) fn issue(tool: &str) -> String {
    let token = uuid::Uuid::new_v4().simple().to_string();
    if let Ok(mut tokens) = TOKENS.lock() {
        tokens.retain(|(_, _, at)| at.elapsed() < TOKEN_TTL);
        if tokens.len() >= MAX_TOKENS {
            tokens.remove(0);
        }
        tokens.push((token.clone(), tool.to_owned(), Instant::now()));
    }
    token
}

/// A token good only for what its preview showed: `binding` describes it.
pub(super) fn issue_for(tool: &str, binding: &str) -> String {
    issue(&format!("{tool}\n{binding}"))
}

/// Spends the token (it works once, for the tool that issued it).
pub(super) fn consume(tool: &str, a: &Value) -> Result<(), CommandError> {
    spend(tool, tool, a)
}

/// Spends a token of [`issue_for`]. If what it was issued for has changed or
/// is something else, the token is gone and nothing is confirmed.
pub(super) fn consume_for(tool: &str, binding: &str, a: &Value) -> Result<(), CommandError> {
    spend(tool, &format!("{tool}\n{binding}"), a)
}

fn spend(tool: &str, expected: &str, a: &Value) -> Result<(), CommandError> {
    let given = a.get("confirmationToken").and_then(Value::as_str);
    let valid = given.is_some_and(|given| {
        TOKENS.lock().is_ok_and(|mut tokens| {
            tokens.retain(|(_, _, at)| at.elapsed() < TOKEN_TTL);
            match tokens.iter().position(|(token, owner, _)| {
                token == given && owner.split('\n').next() == Some(tool)
            }) {
                Some(index) => tokens.remove(index).1 == expected,
                None => false,
            }
        })
    });
    if valid {
        Ok(())
    } else {
        Err(CommandError::new(
            ErrorCode::ConfirmationRequired,
            format!(
                "Run {tool} with dryRun first and repeat it with the confirmationToken it returns (valid for two minutes, once)"
            ),
        ))
    }
}

fn changed_settings(
    previous: &burrata_core::models::Settings,
    next: &burrata_core::models::Settings,
) -> Vec<String> {
    let (Ok(Value::Object(before)), Ok(Value::Object(after))) =
        (serde_json::to_value(previous), serde_json::to_value(next))
    else {
        return Vec::new();
    };
    let mut keys: Vec<String> = after
        .iter()
        .filter(|(key, value)| before.get(*key) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "reset_application_settings" => {
                let previous = ctx.store.settings().map_err(CommandError::failed)?;
                let next =
                    burrata_engine::backup_state::reset_application_preferences(previous.clone());
                let keys = changed_settings(&previous, &next);
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({
                            "resets": keys,
                            "keeps": "music and playlist folders and the yt-dlp, ffmpeg, ffprobe and JavaScript runtime locations",
                            "confirmationToken": issue(name),
                        }),
                    ));
                }
                consume(name, &a)?;
                let _guard = ctx.mutations.lock().await;
                let _lease = ctx
                    .store
                    .try_library_write()
                    .map_err(CommandError::failed)?;
                if !next.background_source_preparation {
                    burrata_providers::source_preparation::yield_to_playback();
                }
                ctx.store
                    .save_settings(&next)
                    .map_err(CommandError::failed)?;
                if let Some(playback) = ctx.playback.as_deref() {
                    playback.crossfade_settings_changed();
                }
                burrata_providers::playback_diagnostics::set_enabled(
                    next.playback_diagnostics_enabled,
                );
                let _ = ctx.emit_event("settings-changed", json!({"keys": keys}));
                Ok(json!({"reset": true, "keys": keys}))
            }
            "clear_playback_history" => {
                let entries = ctx.history.count().map_err(CommandError::failed)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"entries": entries, "confirmationToken": issue(name)}),
                    ));
                }
                consume(name, &a)?;
                let _guard = ctx.mutations.lock().await;
                ctx.history.clear().map_err(CommandError::failed)?;
                let _ = ctx.emit_event("playback-history-changed", json!({}));
                Ok(json!({"cleared": entries}))
            }
            "factory_reset" => {
                let backups = ctx.backups.clone().ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::Unsupported,
                        "Factory reset is not available on this host",
                    )
                })?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let protected: Vec<PathBuf> = std::iter::once(settings.music_directory.clone())
                    .chain(settings.playlist_directories.clone())
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
                    .chain(
                        backups
                            .manager
                            .get_schedule()
                            .map_err(CommandError::failed)?
                            .destination,
                    )
                    .collect();
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({
                            "erases": "the library, playlists, history, notes, bookmarks, settings and connections of this profile",
                            "keepsFolders": protected.len(),
                            "keeps": "your music, playlist and backup folders",
                            "restartRequired": true,
                            "confirmation": "send confirmation RESET",
                            "confirmationToken": issue(name),
                        }),
                    ));
                }
                // Read raw: the typed word must match exactly (no trimming).
                let typed = a
                    .get("confirmation")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                burrata_engine::factory_reset::validate_confirmation(&typed)
                    .map_err(CommandError::invalid_argument)?;
                consume(name, &a)?;
                let _guard = ctx.mutations.lock().await;
                let manager = backups.manager.clone();
                let store = ctx.store.clone();
                let permit = tokio::task::spawn_blocking(move || {
                    // A short library write, such as an automatic playlist check, ends in moments.
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    let permit =
                        loop {
                            match store.try_restore_permit() {
                                Ok(permit) => break permit,
                                Err(_) if std::time::Instant::now() >= deadline => return Err(
                                    "Wait for library tasks to finish before resetting Burrata."
                                        .to_owned(),
                                ),
                                Err(_) => {
                                    std::thread::sleep(std::time::Duration::from_millis(100));
                                }
                            }
                        };
                    manager.stage_factory_reset(&protected)?;
                    Ok::<_, String>(permit)
                })
                .await
                .map_err(|_| CommandError::failed("The operation did not finish"))?
                .map_err(CommandError::failed)?;
                // The profile is frozen until the process restarts.
                std::mem::forget(permit);
                backups.host.restart();
                Ok(json!({"staged": true, "restartRequired": true}))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
