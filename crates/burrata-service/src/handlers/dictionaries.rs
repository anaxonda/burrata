//! Looking up words of lyrics in the offline dictionaries of this host, and translating
//! words picked from a song. The files are described in `burrata_providers::dictionaries`.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    dictionaries::{language, Dictionaries},
    lyrics_translation,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_dictionaries",
    "lookup_dictionary_word",
    "download_dictionary",
    "remove_dictionary",
    "translate_lyrics_phrase",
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
                let manager = ctx.connections.clone();
                let connection = on_disk(move || manager.lyrics_translation())
                    .await?
                    .ok_or_else(|| {
                        CommandError::failed("Lyrics translation is disabled in Connections")
                    })?;
                let done = lyrics_translation::translate_phrase(connection, &text, &context)
                    .await
                    .map_err(|e| CommandError::failed(super::library_files::safe_message(&e)))?;
                Ok(json!({
                    "text": done.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n"),
                    "targetLanguage": done.target_language,
                    "provider": done.provider,
                }))
            }
            _ => unreachable!("dictionaries::call only gets its own names"),
        }
    })
}
