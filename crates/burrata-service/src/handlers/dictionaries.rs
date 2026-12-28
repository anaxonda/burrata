//! Looking up words of lyrics in the offline dictionaries of this host, and translating
//! words picked from a song. The files are described in `burrata_providers::dictionaries`.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    connections::{ConnectionManager, LyricsTranslationConnection, LyricsTranslationProvider},
    dictionaries::{language, Dictionaries},
    lyrics_translation, wiktionary,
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

/// The language a client found for a whole song, to tell a translation service.
pub(super) fn song_language(a: &Value, key: &str) -> Result<Option<&'static str>, CommandError> {
    optional_str_arg(a, key, 8)?
        .map(|code| {
            language(&code)
                .map(|&(code, _, _)| code)
                .ok_or_else(|| CommandError::invalid_argument(format!("{key} is not known")))
        })
        .transpose()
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
                Ok(json!({"dictionaries": list}))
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
                let found = wiktionary::lookup(code, &word, &longer, starts_line)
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
                let manager = ctx.connections.clone();
                let mut connection = on_disk(move || manager.lyrics_translation())
                    .await?
                    .ok_or_else(|| {
                        CommandError::failed("Lyrics translation is disabled in Connections")
                    })?
                    .into_language(target_language(&a)?.as_deref())
                    .map_err(CommandError::invalid_argument)?;
                // A word is also asked for without a press of a button; that must not cost anything.
                if meanings && connection.provider == LyricsTranslationProvider::Auto {
                    connection.provider = LyricsTranslationProvider::GoogleFree;
                }
                let done = lyrics_translation::translate_phrase(
                    connection, &text, &context, language, meanings,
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
                    language,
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
    manager.media_context_connection()
}
