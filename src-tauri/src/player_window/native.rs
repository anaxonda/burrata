//! Commands that need a person at this computer: dialogs, the file manager, dropped files. The
//! window asks, and the player does whatever touches the library.
use super::Player;
use serde_json::{json, Map, Value};
use std::{path::PathBuf, sync::Arc};
use tauri::Manager as _;
use tauri_plugin_dialog::DialogExt as _;

/// The commands answered here.
pub(super) const NATIVE: &[&str] = &[
    "cache_asset_artwork",
    "choose_backup_restore_root",
    "choose_music_directory",
    "consume_import_drop",
    "create_backup",
    "export_backup_settings",
    "export_current_track_lyrics_text",
    "export_playback_diagnostics",
    "inspect_backup",
    "inspect_backup_settings",
    "open_in_file_manager",
    "open_in_mpv",
    "register_browser_host",
    "remote_set_enabled",
    "seed_subsonic",
    "unregister_browser_host",
];

const BACKUP: (&str, &str) = ("Burrata backup", "burrata-backup");
const SETTINGS: (&str, &str) = ("Burrata settings", "json");
const TEXT: (&str, &str) = ("Text", "txt");

enum Pick {
    Folder(&'static str),
    File((&'static str, &'static str)),
    Save((&'static str, &'static str), &'static str),
    Strawberry,
}

/// What the owner chose, or `None` when the dialog was closed.
async fn pick(app: &tauri::AppHandle, pick: Pick) -> Result<Option<PathBuf>, String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = app.dialog().file();
        let chosen = match pick {
            Pick::Folder(title) => dialog.set_title(title).blocking_pick_folder(),
            Pick::Strawberry => dialog
                .add_filter("Strawberry database", &["db", "sqlite", "sqlite3"])
                .blocking_pick_file(),
            Pick::File((name, extension)) => {
                dialog.add_filter(name, &[extension]).blocking_pick_file()
            }
            Pick::Save((name, extension), file) => dialog
                .add_filter(name, &[extension])
                .set_file_name(file)
                .blocking_save_file(),
        };
        chosen
            .map(|path| path.into_path().map_err(|error| error.to_string()))
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

fn text(path: PathBuf) -> Result<String, String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| "Folder path is not valid UTF-8".to_owned())
}

fn string(a: &Map<String, Value>, key: &str) -> Result<String, String> {
    a.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is missing"))
}

fn encode<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

pub(super) async fn run(
    player: &Player,
    app: &tauri::AppHandle,
    command: &str,
    a: Map<String, Value>,
) -> Result<Value, String> {
    match command {
        // The picture is read from the audio file and kept where the app keeps pictures.
        "cache_asset_artwork" => {
            let asset = player
                .call(
                    "get_asset_by_id",
                    json!({"assetId": string(&a, "assetId")?}),
                )
                .await?;
            let asset: crate::models::LocalAsset =
                serde_json::from_value(asset).map_err(|_| "Registered audio asset not found")?;
            let Some(bytes) = crate::media::embedded_artwork_for_asset(&asset).await? else {
                return Ok(Value::Null);
            };
            crate::cache_artwork_bytes(
                &crate::app_context::TauriAppContext::new(app.clone()),
                &format!("asset:{}:{}", asset.id, asset.hash),
                &bytes,
            )
            .map(Value::from)
        }
        "choose_music_directory" => {
            let Some(path) = pick(app, Pick::Folder("Choose your music folder")).await? else {
                return Ok(Value::Null);
            };
            let probe = path.join(format!(".burrata-write-check-{}", uuid::Uuid::new_v4()));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
                .map_err(|error| format!("This folder is not writable: {error}"))?;
            std::fs::remove_file(&probe).map_err(|error| error.to_string())?;
            let directory = text(path)?;
            let mut settings = player.call("get_settings", json!({})).await?;
            settings["musicDirectory"] = directory.clone().into();
            player
                .call("save_settings", json!({"settings": settings}))
                .await?;
            Ok(directory.into())
        }
        "choose_backup_restore_root" => {
            let Some(path) = pick(app, Pick::Folder("Choose audio restore folder")).await? else {
                return Ok(Value::Null);
            };
            let mut arguments = a;
            arguments.insert("path".into(), text(path)?.into());
            player
                .call("register_backup_restore_root", Value::Object(arguments))
                .await
        }
        "create_backup" => {
            let file = Pick::Save(BACKUP, "Burrata-backup.burrata-backup");
            let Some(mut path) = pick(app, file).await? else {
                return Ok(json!({"jobId": null}));
            };
            if path.extension().and_then(|value| value.to_str()) != Some(BACKUP.1) {
                let mut name = path.file_name().unwrap_or_default().to_os_string();
                name.push(".burrata-backup");
                path.set_file_name(name);
            }
            let media = a
                .get("options")
                .is_some_and(|options| options["includeMedia"] == true);
            let mut result = player
                .call(
                    "create_backup",
                    json!({"includeMedia": media, "path": text(path)?}),
                )
                .await?;
            Ok(json!({"jobId": result["jobId"].take()}))
        }
        "inspect_backup" | "inspect_backup_settings" => {
            let filter = if command == "inspect_backup" {
                BACKUP
            } else {
                SETTINGS
            };
            let Some(path) = pick(app, Pick::File(filter)).await? else {
                return Ok(Value::Null);
            };
            player.call(command, json!({"path": text(path)?})).await
        }
        // The app asks for the database itself; a path is never taken from the page.
        "seed_subsonic" => {
            let discovered = a.get("discovered").is_some_and(|value| value == true);
            let mut arguments = Map::new();
            arguments.insert("discovered".into(), discovered.into());
            if !discovered {
                let Some(path) = pick(app, Pick::Strawberry).await? else {
                    return Ok(Value::Null);
                };
                arguments.insert("path".into(), text(path)?.into());
            }
            player.call("seed_subsonic", Value::Object(arguments)).await
        }
        // The player writes no file at a place of the page's choosing: the window saves it.
        "export_playback_diagnostics" => {
            let result = player
                .call("export_playback_diagnostics", Value::Object(a))
                .await?;
            let file = Pick::Save(("JSON report", "json"), "burrata-playback-diagnostics.json");
            let Some(path) = pick(app, file).await? else {
                return Ok(json!({"cancelled": true}));
            };
            let bytes = serde_json::to_vec_pretty(&result["report"])
                .map_err(|_| "Could not serialize diagnostic report")?;
            std::fs::write(&path, bytes).map_err(|_| "Could not write diagnostic report")?;
            Ok(json!({"cancelled": false, "path": text(path)?, "eventCount": result["eventCount"]}))
        }
        "export_backup_settings" => {
            let file = Pick::Save(SETTINGS, "Burrata-settings.json");
            let Some(mut path) = pick(app, file).await? else {
                return Ok(false.into());
            };
            if path.extension().and_then(|value| value.to_str()) != Some(SETTINGS.1) {
                path.set_extension(SETTINGS.1);
            }
            player
                .call("export_backup_settings", json!({"path": text(path)?}))
                .await?;
            Ok(true.into())
        }
        "export_current_track_lyrics_text" => {
            let lyrics = string(&a, "text")?;
            if lyrics.trim().is_empty() || lyrics.len() > 131072 || lyrics.contains('\0') {
                return Err("Lyrics text is empty or too large".into());
            }
            let mut arguments = Map::new();
            if let Some(track) = a.get("visibleTrack") {
                arguments.insert("visibleTrack".into(), track.clone());
            }
            let shown = player.call("get_lyrics", Value::Object(arguments)).await?;
            if shown["document"]["sourceHash"].as_str() != Some(&string(&a, "sourceHash")?) {
                return Err("Displayed lyrics changed; reload before exporting".into());
            }
            let Some(path) = pick(app, Pick::Save(TEXT, "lyrics.txt")).await? else {
                return Ok(json!({"cancelled": true}));
            };
            std::fs::write(path, lyrics).map_err(|error| error.to_string())?;
            Ok(json!({"cancelled": false}))
        }
        "open_in_file_manager" => {
            let path = string(&a, "path")?;
            let settings = player.call("get_settings", json!({})).await?;
            let music = settings["musicDirectory"].as_str().unwrap_or_default();
            let in_music = !music.is_empty() && std::path::Path::new(&path).starts_with(music);
            if !in_music {
                let assets = player
                    .call("list_assets_for_paths", json!({"paths": [path]}))
                    .await?;
                if assets.as_array().is_none_or(Vec::is_empty) {
                    return Err("This path is not in the Burrata music library".into());
                }
            }
            crate::media::open_in_file_manager(std::path::Path::new(&path)).await?;
            Ok(Value::Null)
        }
        "open_in_mpv" => {
            let source = string(&a, "source")?;
            let settings = player.call("get_settings", json!({})).await?;
            crate::external_player::open_in_mpv_with_provider_support(
                &source,
                a.get("startSeconds").and_then(Value::as_f64),
                a.get("endSeconds").and_then(Value::as_f64),
                a.get("video").is_some_and(|value| value == true),
                settings["ytDlpPath"].as_str().unwrap_or_default(),
            )
            .await?;
            Ok(Value::Null)
        }
        "consume_import_drop" => consume_drop(player, app, &string(&a, "token")?).await,
        "register_browser_host" => {
            let resources = crate::release_resource_root(app)?;
            encode(crate::install_integration::register(&resources)?)
        }
        "unregister_browser_host" => encode(crate::install_integration::unregister()?),
        "remote_set_enabled" => {
            let enabled = a.get("enabled").is_some_and(|value| value == true);
            let status = app
                .state::<crate::remote_mode::RemoteMode>()
                .set_enabled(enabled)
                .await?;
            if enabled {
                // The player must not keep playing under the remote library.
                let _ = player
                    .call("playback_command", json!({"command": {"action": "stop"}}))
                    .await;
            }
            Ok(status)
        }
        _ => Err(format!(
            "{command} is not available with the separate player yet"
        )),
    }
}

async fn consume_drop(
    player: &Player,
    app: &tauri::AppHandle,
    token: &str,
) -> Result<Value, String> {
    use crate::import_drop::{self, ImportDropClaim, ImportDropKind};
    let registry = app
        .state::<Arc<import_drop::ImportDropRegistry>>()
        .inner()
        .clone();
    match registry.consume(token)? {
        ImportDropClaim::Multiple(count) => Err(format!(
            "Drop one supported file at a time; {count} files were dropped."
        )),
        ImportDropClaim::Empty => Err("Drop one supported playlist or Burrata backup file.".into()),
        ImportDropClaim::One(path) => match import_drop::classify_path(&path)? {
            ImportDropKind::Playlist => {
                let (name, content) = tauri::async_runtime::spawn_blocking(move || {
                    import_drop::read_playlist_file(&path)
                })
                .await
                .map_err(|error| error.to_string())??;
                Ok(json!({"kind": "playlist", "name": name, "text": content}))
            }
            ImportDropKind::Backup => {
                let path = import_drop::prepare_backup_path(&path)?;
                let preview = player
                    .call("inspect_backup", json!({"path": text(path)?}))
                    .await?;
                Ok(json!({"kind": "backup", "preview": preview}))
            }
        },
    }
}
