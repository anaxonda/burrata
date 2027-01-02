//! Source connections: save settings and credentials, and test them. Secrets
//! go in, never out: results report only whether a credential is present.
use crate::{
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::connections::{
    ArtistTexts, ConnectionSettings, ConnectionUpdate, LyricsTranslationProvider,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) const NAMES: &[&str] = &[
    "save_connections",
    "test_connections",
    "import_onetagger_discogs",
];

const CREDENTIAL_ARGS: &[(&str, &str)] = &[
    ("slskdApiKey", "slskd"),
    ("discogsToken", "discogs"),
    ("lastfmApiKey", "lastfm"),
    ("acoustidApiKey", "acoustid"),
    ("setlistfmApiKey", "setlistfm"),
    ("lyricsTranslationApiKey", "lyricsTranslation"),
];

fn fail(error: impl std::fmt::Display) -> CommandError {
    CommandError::failed(error.to_string())
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::invalid_argument(message)
}

/// Overlay `patch` on `base`, rejecting keys `base` does not have and values
/// of the wrong JSON kind. `path` names the key in errors.
pub(super) fn merge_settings(
    base: &mut Value,
    patch: &Value,
    path: &str,
) -> Result<(), CommandError> {
    let (Some(base_map), Some(patch_map)) = (base.as_object_mut(), patch.as_object()) else {
        return Err(invalid(format!("{path} must be an object")));
    };
    for (key, value) in patch_map {
        let here = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if path == "settings.lyricsTranslation"
            && matches!(key.as_str(), "secondLanguage" | "lastLanguage")
            && (value.is_string() || value.is_null())
        {
            base_map.insert(key.clone(), value.clone());
            continue;
        }
        let Some(slot) = base_map.get_mut(key) else {
            let allowed = base_map.keys().cloned().collect::<Vec<_>>().join(", ");
            return Err(invalid(format!(
                "Unknown setting {here}; allowed: {allowed}"
            )));
        };
        if slot.is_object() {
            merge_settings(slot, value, &here)?;
        } else if std::mem::discriminant(slot) != std::mem::discriminant(value) {
            return Err(invalid(format!("{here} has the wrong type")));
        } else {
            *slot = value.clone();
        }
    }
    Ok(())
}

fn flat(value: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flat(child, &path, out);
            }
        }
        other => {
            out.insert(prefix.to_owned(), other.clone());
        }
    }
}

/// `save_connections` on any connection manager: merge the settings patch,
/// apply write-only credentials and answer with the credential-free status.
pub(crate) async fn save_connections_value(
    connections: &std::sync::Arc<burrata_providers::connections::ConnectionManager>,
    a: &Value,
) -> Result<Value, CommandError> {
    // The app sends its whole `ConnectionUpdate` as `{update}`; the tool also takes it flat.
    let mut flat_args = a.clone();
    if let Some(inner) = a.get("update").filter(|inner| inner.is_object()) {
        flat_args = inner.clone();
        if let (Some(map), Some(top)) = (flat_args.as_object_mut(), a.as_object()) {
            for key in ["dryRun", "idempotencyKey"] {
                if let Some(value) = top.get(key) {
                    map.insert(key.into(), value.clone());
                }
            }
        }
    }
    let a = &flat_args;
    let mut update = ConnectionUpdate::default();
    let (current, mut revision) = connections.settings_with_revision().map_err(fail)?;
    if let Some(expected) = a.get("aiRevision") {
        revision = expected
            .as_str()
            .ok_or_else(|| invalid("aiRevision must be text"))?
            .to_owned();
    }
    let before = serde_json::to_value(&current).map_err(fail)?;
    let mut after = before.clone();
    if let Some(patch) = a.get("settings") {
        merge_settings(&mut after, patch, "settings")?;
        // A client that sends a legacy provider alone must never inherit
        // a previous AI-first choice when it asks for free translation.
        if let Some(lyrics) = patch.get("lyricsTranslation") {
            if lyrics.get("provider").is_some() && lyrics.get("aiFirst").is_none() {
                after["lyricsTranslation"]["aiFirst"] = json!(false);
            }
        }
    }
    let next: ConnectionSettings =
        serde_json::from_value(after).map_err(|e| invalid(e.to_string()))?;
    // The snapshot revision protects the merge against a concurrent import,
    // but it cannot establish consent from a form opened before that import.
    let old_ai = &current.lyrics_translation;
    let ai = &next.lyrics_translation;
    if a.get("aiRevision").is_none()
        && ((!old_ai.enabled && ai.enabled)
            || (!old_ai.ai_first && ai.ai_first)
            || (ai.artist_texts != old_ai.artist_texts && ai.artist_texts == ArtistTexts::On)
            || (ai.enabled
                && old_ai.provider == LyricsTranslationProvider::GoogleFree
                && ai.provider != old_ai.provider))
        && connections.has_synced_ai_key().map_err(fail)?
    {
        return Err(fail(
            "AI settings changed. Reopen Connections and try again.",
        ));
    }
    let after = serde_json::to_value(&next).map_err(fail)?;
    if next.slskd.enabled || !next.slskd.base_url.is_empty() {
        let url = next.slskd.base_url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(invalid("slskd.baseUrl must start with http:// or https://"));
        }
    }
    next.validate_lyrics_translation().map_err(invalid)?;
    let mut credentials = Vec::new();
    for (arg, label) in CREDENTIAL_ARGS {
        let Some(value) = a.get(*arg).filter(|value| !value.is_null()) else {
            continue;
        };
        let text = value
            .as_str()
            .filter(|text| text.len() <= 4096 && !text.chars().any(char::is_control))
            .ok_or_else(|| invalid(format!("{arg} must be text without control characters")))?;
        credentials.push((*label, text.to_owned()));
        match *arg {
            "slskdApiKey" => update.slskd_api_key = Some(text.to_owned()),
            "discogsToken" => update.discogs_token = Some(text.to_owned()),
            "lastfmApiKey" => update.lastfm_api_key = Some(text.to_owned()),
            "acoustidApiKey" => update.acoustid_api_key = Some(text.to_owned()),
            "setlistfmApiKey" => update.setlistfm_api_key = Some(text.to_owned()),
            _ => update.lyrics_translation_api_key = Some(text.to_owned()),
        }
    }
    let session_only = match a.get("sessionOnly") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid("sessionOnly must be a boolean")),
    };
    update.session_only = session_only;
    update.settings = next;
    if dry_run_requested(a)? {
        let (mut old_flat, mut new_flat) = (BTreeMap::new(), BTreeMap::new());
        flat(&before, "", &mut old_flat);
        flat(&after, "", &mut new_flat);
        let changes: Vec<Value> = old_flat
            .keys()
            .chain(new_flat.keys().filter(|key| !old_flat.contains_key(*key)))
            .filter(|key| old_flat.get(*key) != new_flat.get(*key))
            .map(|key| json!({"key": key, "from": old_flat.get(key), "to": new_flat.get(key)}))
            .collect();
        // Credentials are named, never echoed.
        let credential_changes: Vec<Value> = credentials
                .iter()
                .map(|(label, text)| {
                    json!({"credential": label, "action": if text.is_empty() { "clear" } else { "set" }})
                })
                .collect();
        return Ok(planned_change(
            "save_connections",
            json!({
                "changes": changes,
                "credentials": credential_changes,
                "sessionOnly": session_only,
                "changed": !changes.is_empty() || !credentials.is_empty(),
            }),
        ));
    }
    let manager = connections.clone();
    let status =
        tokio::task::spawn_blocking(move || manager.update_checked(update, Some(&revision)))
            .await
            .map_err(fail)?
            .map_err(fail)?;
    serde_json::to_value(status).map_err(fail)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "save_connections" => {
                let _guard = ctx.mutations.lock().await;
                save_connections_value(&ctx.connections, &a).await
            }
            "test_connections" => {
                let results = burrata_providers::connections::test_connections(&ctx.connections)
                    .await
                    .map_err(fail)?;
                Ok(json!({"items": results}))
            }
            "import_onetagger_discogs" => {
                let session_only = a
                    .get("sessionOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "import_onetagger_discogs",
                        json!({"sessionOnly": session_only, "source": "OneTagger settings on this machine"}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let manager = ctx.connections.clone();
                let status = tokio::task::spawn_blocking(move || {
                    burrata_providers::connections::import_onetagger_discogs(&manager, session_only)
                })
                .await
                .map_err(fail)?
                .map_err(fail)?;
                serde_json::to_value(status).map_err(fail)
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_providers::connections::{ConnectionManager, CredentialStore};
    use burrata_store::storage::Store;
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    /// In-memory stand-in for the OS keyring: tests never touch the real one.
    #[derive(Default)]
    struct MemoryKeyring(Mutex<HashMap<String, String>>);
    impl CredentialStore for MemoryKeyring {
        fn get(&self, provider: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(provider).cloned())
        }
        fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .insert(provider.into(), secret.into());
            Ok(())
        }
        fn delete(&self, provider: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(provider);
            Ok(())
        }
    }

    fn manager() -> (
        std::path::PathBuf,
        Arc<ConnectionManager>,
        Arc<MemoryKeyring>,
    ) {
        let dir = std::env::temp_dir().join(format!("burrata-conn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(
            Store::open(
                &dir.join("library.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let keyring = Arc::new(MemoryKeyring::default());
        let manager = Arc::new(ConnectionManager::with_keyring(store, keyring.clone()));
        (dir, manager, keyring)
    }

    #[tokio::test]
    async fn saving_merges_settings_and_never_echoes_secrets() {
        let (dir, manager, keyring) = manager();
        let secret = "fake-s3cr3t-key-value";
        let args = json!({
            "settings": {"slskd": {"enabled": true, "baseUrl": "http://127.0.0.1:5030"}, "discogsEnabled": false},
            "slskdApiKey": secret,
        });
        // A dry run plans the change, names the credential and writes nothing.
        let mut dry = args.clone();
        dry["dryRun"] = json!(true);
        let planned = save_connections_value(&manager, &dry).await.unwrap();
        assert_eq!(planned["dryRun"], true);
        assert_eq!(planned["planned"]["credentials"][0]["credential"], "slskd");
        assert_eq!(planned["planned"]["credentials"][0]["action"], "set");
        assert!(!planned.to_string().contains(secret));
        assert!(!manager.settings().unwrap().slskd.enabled);
        assert!(keyring.0.lock().unwrap().is_empty());

        let saved = save_connections_value(&manager, &args).await.unwrap();
        assert!(!saved.to_string().contains(secret), "{saved}");
        assert_eq!(saved["slskdCredential"]["present"], true);
        assert_eq!(
            saved["settings"]["slskd"]["baseUrl"],
            "http://127.0.0.1:5030"
        );
        assert_eq!(saved["settings"]["discogsEnabled"], false);
        assert_eq!(keyring.0.lock().unwrap().get("slskd").unwrap(), secret);

        // A later patch leaves the credential and unrelated settings alone;
        // an empty string clears a credential.
        let patched =
            save_connections_value(&manager, &json!({"settings": {"lastfmEnabled": false}}))
                .await
                .unwrap();
        assert_eq!(patched["slskdCredential"]["present"], true);
        assert_eq!(patched["settings"]["slskd"]["enabled"], true);
        let cleared = save_connections_value(&manager, &json!({"slskdApiKey": ""}))
            .await
            .unwrap();
        assert_eq!(cleared["slskdCredential"]["present"], false);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn song_order_round_trips_and_a_legacy_free_choice_clears_paid_use() {
        let (dir, manager, _) = manager();
        for (choice, first) in [
            (json!({"provider": "googleFree", "aiFirst": true}), true),
            (json!({"targetLanguage": "fr"}), true),
            (json!({"provider": "googleFree"}), false),
        ] {
            let args = json!({"update": {"settings": {"lyricsTranslation": choice}}});
            let saved = save_connections_value(&manager, &args).await.unwrap();
            assert_eq!(
                saved["settings"]["lyricsTranslation"]["provider"],
                "googleFree"
            );
            assert_eq!(saved["settings"]["lyricsTranslation"]["aiFirst"], first);
            assert_eq!(
                manager.settings().unwrap().lyrics_translation.ai_first,
                first
            );
            assert!(manager
                .lyrics_translation()
                .unwrap()
                .unwrap()
                .api_key
                .is_empty());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bad_patches_are_rejected_before_anything_is_written() {
        let (dir, manager, keyring) = manager();
        for bad in [
            json!({"settings": {"nope": 1}}),
            json!({"settings": {"slskd": {"enabled": "yes"}}}),
            json!({"settings": {"slskd": {"enabled": true, "baseUrl": "ftp://x"}}}),
            json!({"slskdApiKey": 5}),
            json!({"slskdApiKey": "bad\nkey"}),
            json!({"sessionOnly": "yes"}),
        ] {
            let error = save_connections_value(&manager, &bad).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgument, "{bad}");
        }
        assert!(!manager.settings().unwrap().slskd.enabled);
        assert!(keyring.0.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
