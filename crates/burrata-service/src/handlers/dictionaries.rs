//! Looking up words of lyrics in the offline dictionaries of this host, and translating
//! words picked from a song. The files are described in `burrata_providers::dictionaries`.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    connections::{AiTask, ConnectionManager, LyricsTranslationConnection},
    dictionaries::{language, Dictionaries},
    lyrics_translation::{self, AllowedModel},
    wiktionary,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_dictionaries",
    "lookup_dictionary_word",
    "lookup_word_online",
    "download_dictionary",
    "remove_dictionary",
    "translate_lyrics_phrase",
    "explain_lyrics_word",
];

fn dictionaries(ctx: &ServiceCtx) -> Result<Dictionaries, CommandError> {
    ctx.store
        .data_directory()
        .map(Dictionaries::new)
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::Unsupported,
                "Dictionaries need a data folder, which this host does not have",
            )
        })
}

fn language_arg(a: &Value) -> Result<&'static (&'static str, &'static str, u64), CommandError> {
    language(&str_arg(a, "language", 8)?)
        .ok_or_else(|| CommandError::invalid_argument("There is no dictionary for this language"))
}

/// The language a client found for a whole song, to tell a translation service. There need not
/// be a dictionary for it.
pub(super) fn song_language(a: &Value, key: &str) -> Result<Option<String>, CommandError> {
    let Some(code) = optional_str_arg(a, key, 35)? else {
        return Ok(None);
    };
    let main = code.split('-').next().unwrap_or_default();
    if !(2..=3).contains(&main.len()) || !main.bytes().all(|c| c.is_ascii_alphabetic()) {
        return Err(CommandError::invalid_argument(format!(
            "{key} must be a language code such as fr"
        )));
    }
    Ok(Some(main.to_ascii_lowercase()))
}

/// The language to translate into, when it is not the one in the settings.
pub(super) fn target_language(a: &Value) -> Result<Option<String>, CommandError> {
    optional_str_arg(a, "targetLanguage", 35)
}

async fn on_disk<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(run)
        .await
        .map_err(|_| CommandError::failed("The operation did not finish"))?
        .map_err(CommandError::failed)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_dictionaries" => {
                require_no_arguments(&a, name)?;
                let host = dictionaries(ctx)?;
                let list = on_disk(move || Ok(host.list())).await?;
                Ok(json!({"total": list.len(), "hasMore": false, "items": list}))
            }
            "lookup_dictionary_word" => {
                let &(code, name, bytes) = language_arg(&a)?;
                let word = str_arg(&a, "word", 200)?;
                let longer = match a.get("longer").filter(|v| !v.is_null()) {
                    Some(_) => string_array(&a, "longer", 8)?,
                    None => Vec::new(),
                };
                let starts_line = a
                    .get("startsLine")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let host = dictionaries(ctx)?;
                if !host.installed(code) {
                    return Ok(
                        json!({"language": code, "name": name, "installed": false, "bytes": bytes, "found": null}),
                    );
                }
                let found = on_disk(move || host.lookup(code, &word, &longer, starts_line)).await?;
                Ok(json!({"language": code, "name": name, "installed": true, "found": found}))
            }
            "lookup_word_online" => {
                let &(code, name, _) = language_arg(&a)?;
                let word = str_arg(&a, "word", 200)?;
                let longer = match a.get("longer").filter(|v| !v.is_null()) {
                    Some(_) => string_array(&a, "longer", 8)?,
                    None => Vec::new(),
                };
                let starts_line = a
                    .get("startsLine")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let guest = burrata_store::storage::is_guest_call().then(|| {
                    crate::device_sync::CALLER
                        .try_with(|caller| caller.device_id.clone())
                        .unwrap_or_default()
                });
                let found = wiktionary::lookup(code, &word, &longer, starts_line, guest)
                    .await
                    .map_err(CommandError::failed)?;
                Ok(json!({"language": code, "name": name, "found": found}))
            }
            "download_dictionary" => {
                let &(code, name, bytes) = language_arg(&a)?;
                let host = dictionaries(ctx)?;
                if dry_run_requested(&a)? {
                    let installed = host.installed(code);
                    return Ok(planned_change(
                        "download_dictionary",
                        json!({"language": code, "name": name, "bytes": bytes, "installed": installed}),
                    ));
                }
                let started = host.start_download(code).map_err(CommandError::failed)?;
                Ok(json!({"language": code, "started": started}))
            }
            "remove_dictionary" => {
                let &(code, name, _) = language_arg(&a)?;
                let host = dictionaries(ctx)?;
                if dry_run_requested(&a)? {
                    let installed = host.installed(code);
                    return Ok(planned_change(
                        "remove_dictionary",
                        json!({"language": code, "name": name, "installed": installed}),
                    ));
                }
                let removed = on_disk(move || host.remove(code)).await?;
                Ok(json!({"language": code, "removed": removed}))
            }
            "translate_lyrics_phrase" => {
                let text = str_arg(&a, "text", 500)?;
                let context = optional_str_arg(&a, "context", 2000)?.unwrap_or_default();
                let language = song_language(&a, "language")?;
                let meanings = a.get("meanings").and_then(Value::as_bool).unwrap_or(false);
                // Words are also translated without a press of a button; that must not cost anything.
                let allowed = allowed_model(&a)?;
                let manager = ctx.connections.clone();
                let connection = on_disk(move || manager.lyrics_translation())
                    .await?
                    .ok_or_else(|| {
                        CommandError::failed("Lyrics translation is disabled in Connections")
                    })?
                    .into_language(target_language(&a)?.as_deref())
                    .map_err(CommandError::invalid_argument)?;
                let done = lyrics_translation::translate_phrase(
                    connection,
                    &text,
                    &context,
                    language.as_deref(),
                    meanings,
                    allowed.as_ref(),
                )
                .await
                .map_err(|e| CommandError::failed(super::library_files::safe_message(&e)))?;
                let mut answer = json!({
                    "text": done.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n"),
                    "targetLanguage": done.target_language,
                    "provider": done.provider,
                });
                if let Some(model) = done.model {
                    answer["model"] = json!(model);
                }
                if meanings {
                    answer["meanings"] = json!(done.meanings);
                }
                Ok(answer)
            }
            "explain_lyrics_word" => {
                let word = str_arg(&a, "word", 200)?;
                let line = str_arg(&a, "line", 1000)?;
                let language = song_language(&a, "language")?;
                let near = |key: &str| match a.get(key).filter(|v| !v.is_null()) {
                    Some(_) => string_array(&a, key, 4),
                    None => Ok(Vec::new()),
                };
                let (before, after) = (near("before")?, near("after")?);
                let manager = ctx.connections.clone();
                let connection = on_disk(move || word_explanation_connection(&manager))
                    .await?
                    .into_language(target_language(&a)?.as_deref())
                    .map_err(CommandError::invalid_argument)?;
                let told = lyrics_translation::explain_word(
                    &connection,
                    &word,
                    &line,
                    &before,
                    &after,
                    language.as_deref(),
                )
                .await
                .map_err(|e| CommandError::failed(super::library_files::safe_message(&e)))?;
                Ok(json!(told))
            }
            _ => unreachable!("dictionaries::call only gets its own names"),
        }
    })
}

/// The AI model that explains a word in its line; the only place that chooses it.
fn word_explanation_connection(
    manager: &ConnectionManager,
) -> Result<LyricsTranslationConnection, String> {
    manager.ai_connection(AiTask::WordExplanations)
}

/// The AI model that the person allowed for picked words, if any.
fn allowed_model(a: &Value) -> Result<Option<AllowedModel>, CommandError> {
    let Some(value) = a.get("allowModel").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    serde_json::from_value(value.clone())
        .map(Some)
        .map_err(|_| CommandError::invalid_argument("allowModel must name use, baseUrl and model"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn word_and_phrase_models_are_independent_and_consent_follows_the_phrase_model() {
        use burrata_providers::connections::MemoryCredentialStore;
        use burrata_store::{hooks::NoopStoreHooks, storage::Store};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let store =
            Store::open(&dir.path().join("library.sqlite"), Arc::new(NoopStoreHooks)).unwrap();
        let manager = Arc::new(ConnectionManager::with_keyring(
            Arc::new(store),
            MemoryCredentialStore::new(),
        ));
        let save = |settings: Value| {
            let manager = manager.clone();
            async move {
                super::super::connections::save_connections_value(
                    &manager,
                    &json!({
                        "settings": {"lyricsTranslation": settings},
                        "lyricsTranslationApiKey": "fixture"
                    }),
                )
                .await
                .unwrap()
            }
        };
        let status = save(json!({
            "enabled": true, "provider": "openaiCompatible", "targetLanguage": "en",
            "baseUrl": "https://ai.test/v1", "model": "",
            "taskModels": {"wordExplanations": "words", "lyricsTranslation": "first"}
        }))
        .await;
        assert_eq!(status["wordExplanationAvailable"], true);
        assert_eq!(status["phraseModelAvailable"], true);
        assert_eq!(status["contextLookupAvailable"], false);
        assert_eq!(
            word_explanation_connection(&manager).unwrap().model,
            "words"
        );
        let first = manager.lyrics_translation().unwrap().unwrap();
        assert_eq!(first.model, "first");
        let allowed = allowed_model(&json!({"allowModel": {
            "use": "direct", "baseUrl": first.base_url, "model": first.model
        }}))
        .unwrap();
        save(json!({"taskModels": {"lyricsTranslation": "second"}})).await;
        let second = manager.lyrics_translation().unwrap().unwrap();
        assert_eq!(second.model, "second");
        assert_eq!(
            word_explanation_connection(&manager).unwrap().model,
            "words"
        );
        let result = lyrics_translation::translate_phrase(
            second,
            "bonjour",
            "",
            Some("fr"),
            false,
            allowed.as_ref(),
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "The AI connection was changed. Allow it again to use it"
        );
    }

    #[test]
    fn a_model_is_allowed_by_name_and_use_only() {
        let read = |value: Value| allowed_model(&json!({"allowModel": value}));
        let named = json!({"use": "fallback", "baseUrl": "https://ai.test/v1", "model": "m"});
        let allowed = read(named).unwrap().unwrap();
        assert_eq!(allowed.when, lyrics_translation::ModelUse::Fallback);
        assert_eq!(read(Value::Null).unwrap(), None);
        assert_eq!(allowed_model(&json!({})).unwrap(), None);
        for wrong in [
            json!(true),
            json!({"use": "direct"}),
            json!({"use": "always", "baseUrl": "", "model": ""}),
        ] {
            assert!(read(wrong).is_err());
        }
    }

    #[test]
    fn a_song_may_be_in_a_language_without_a_dictionary() {
        let told = |code: &str| song_language(&json!({"language": code}), "language");
        assert_eq!(told("th").unwrap().as_deref(), Some("th"));
        assert_eq!(told("pt-BR").unwrap().as_deref(), Some("pt"));
        assert_eq!(told("").unwrap(), None);
        for wrong in ["x", "Thai language", "t1", "th\nand more"] {
            assert!(told(wrong).is_err(), "{wrong}");
        }
        assert!(language_arg(&json!({"language": "th"})).is_err());
    }
}
