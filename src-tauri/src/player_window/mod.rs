//! The window of the separate player: it opens no library and passes the page's commands to a
//! player process over the owner window's routes. Only this native side holds the window's
//! value; the page never sees it.
//!
//! A command is passed on ([`forwarded`]), reshaped ([`adapted`]), answered at this computer
//! ([`native`]) or is one of the app's own that needs no library ([`SHARED`]). Not complete, so
//! only on request (`BURRATA_SEPARATE_PLAYER=1`).
mod adapted;
mod companion;
mod forwarded;
mod lifecycle;
pub(crate) mod media;
mod monochrome;
mod native;
mod player;
pub(crate) use companion::accept_youtube_handoff;
use player::Player;

use burrata_service::{discovery, local_credential::LocalCredential};
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{Emitter as _, Manager as _};

/// Tells the player where this build's bundled helpers are.
const RESOURCES_VARIABLE: &str = "BURRATA_PLAYER_RESOURCES";
const IMAGE_RESOURCES_VARIABLE: &str = "BURRATA_PLAYER_IMAGE_RESOURCES";

/// The argument that keeps everything in one program.
const SINGLE_PROGRAM: &str = "--single-program";

pub(crate) fn wanted() -> bool {
    std::env::var("BURRATA_SEPARATE_PLAYER").is_ok_and(|value| value == "1")
        && !std::env::args().any(|argument| argument == SINGLE_PROGRAM)
}

/// The one place that says which program the player is.
fn player_command(profile: &Path, resources: &Path) -> std::io::Result<Command> {
    let mut command = Command::new(this_program()?);
    match in_own_image(resources, image_directory().as_deref()) {
        Some(inside) => command
            .env_remove(RESOURCES_VARIABLE)
            .env(IMAGE_RESOURCES_VARIABLE, inside),
        None => command.env(RESOURCES_VARIABLE, resources),
    };
    command.args(["--player", "--data-dir"]).arg(profile).args([
        "--listen",
        "127.0.0.1:0",
        "--loopback-only",
        "--window-access",
        "--quit-when-idle",
        "1800",
    ]);
    // It outlives the window that started it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        command.creation_flags(0x0000_0200 | 0x0800_0000);
    }
    Ok(command)
}

/// Where an AppImage is mounted, when this program runs from one. Another program's AppImage
/// (a terminal, say) also sets the variable, so this program must lie inside it.
fn image_directory() -> Option<PathBuf> {
    let directory = PathBuf::from(std::env::var_os("APPDIR")?);
    std::env::current_exe()
        .ok()?
        .starts_with(&directory)
        .then_some(directory)
}

/// How to start Burrata again. An AppImage's mount ends with the program that was started, so
/// the AppImage file itself is started and each process keeps a mount of its own.
pub(super) fn this_program() -> std::io::Result<PathBuf> {
    match (image_directory(), std::env::var_os("APPIMAGE")) {
        (Some(_), Some(image)) => Ok(image.into()),
        _ => std::env::current_exe(),
    }
}

/// `resources` as a path inside the image, for a process that has another mount of it.
fn in_own_image(resources: &Path, image: Option<&Path>) -> Option<PathBuf> {
    resources.strip_prefix(image?).ok().map(Path::to_path_buf)
}

/// The resources the window that started this player named.
pub(crate) fn named_resources() -> Option<PathBuf> {
    match std::env::var_os(IMAGE_RESOURCES_VARIABLE) {
        Some(inside) => Some(PathBuf::from(std::env::var_os("APPDIR")?).join(inside)),
        None => std::env::var_os(RESOURCES_VARIABLE).map(PathBuf::from),
    }
}

/// An answer to the failure screen counts only from the window that shows it, and only while it
/// is shown: at any other time nothing on a page may restart or end Burrata.
fn accepts_choice(window: &str, failed: bool) -> bool {
    window == "main" && failed
}

/// The page's answer to the failure screen.
pub(crate) fn failure_choice(window: &tauri::WebviewWindow, choice: &str) {
    let app = window.app_handle();
    let Some(player) = app
        .try_state::<Arc<Player>>()
        .map(|state| state.inner().clone())
    else {
        return;
    };
    if !accepts_choice(window.label(), player.failure().is_some()) {
        return;
    }
    match choice {
        "retry" => {
            player.retry();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                // What the page asked at its start failed: let it ask again.
                if player.link().await.is_ok() {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.eval("location.reload()");
                    }
                }
            });
        }
        "single-program" => {
            let started = this_program().and_then(|program| {
                // Or the new program would only hand over to this one and leave.
                tauri_plugin_single_instance::destroy(app);
                Command::new(program).arg(SINGLE_PROGRAM).spawn()
            });
            match started {
                Ok(_) => app.exit(0),
                Err(error) => log::warn!("Could not open Burrata again: {error}"),
            }
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

/// An event of the player: a request of this process, or the page's.
fn deliver(app: &tauri::AppHandle, name: &str, payload: Value) {
    if name == "native-playback-state" {
        if let Some(media) = app.try_state::<Arc<media::WindowMedia>>() {
            media.changed(&payload);
        }
    }
    let companion = app.try_state::<Arc<companion::Companion>>();
    match (name, companion) {
        ("window-app-request", Some(companion)) => {
            let asked = companion.inner().clone().asked(app.clone(), payload);
            tauri::async_runtime::spawn(asked);
        }
        ("window-app-request-cancelled", Some(companion)) => companion.cancelled(&payload),
        // Quit from the media controls ends Burrata, not only the player.
        (media::QUIT_EVENT, _) => app.exit(0),
        _ => {
            let _ = app.emit(name, payload);
        }
    }
}

/// A window call's answer as the app's own command would give it.
fn outcome(mut reply: Value) -> Result<Value, String> {
    if reply["isError"] == false {
        return Ok(reply["structuredContent"]["result"].take());
    }
    Err(reply["structuredContent"]["error"]["message"]
        .as_str()
        .unwrap_or("The player refused the request")
        .to_owned())
}

/// The name and payload of one line of the event stream.
fn event(line: &[u8]) -> Option<(String, Value)> {
    let data = line.strip_prefix(b"data:")?;
    let mut message: Value = serde_json::from_slice(data).ok()?;
    let name = message["name"].as_str()?.to_owned();
    Some((name, message["payload"].take()))
}

/// An absent `Option` of a Tauri command arrives as null; a tool wants it left out.
fn without_nulls(mut arguments: Map<String, Value>) -> Map<String, Value> {
    arguments.retain(|_, value| !value.is_null());
    arguments
}

/// The tools the page calls by name, as its own transport lists them (`check_contracts.py` keeps
/// that file equal to the registry minus the app's commands).
const PAGE_TOOLS: &str = include_str!("../../../src/lib/shared-tools.ts");
/// Listed there, but they take a folder on this computer, which the page must not choose.
const FOLDER_TOOLS: &[&str] = &["add_directory_root", "register_backup_restore_root"];

/// Whether the page may call `tool` by name. The player gives the window every right of its
/// owner, and the page shows text from elsewhere: nothing of the window alone, and no tool that
/// has a command of its own (those ask with a dialog where they name a file).
fn page_may(tool: &str) -> bool {
    PAGE_TOOLS
        .lines()
        .any(|line| line.trim().trim_end_matches(',').trim_matches('"') == tool)
        && !burrata_service::handlers::window_only(tool)
        && !FOLDER_TOOLS.contains(&tool)
}

/// Only what the app's own command of this name takes. A tool can take more, such as a path the
/// app would have asked the owner for.
fn declared(command: &str, mut arguments: Map<String, Value>) -> Map<String, Value> {
    if let Ok(index) = forwarded::PARAMETERS.binary_search_by_key(&command, |&(name, _)| name) {
        let takes = forwarded::PARAMETERS[index].1;
        arguments.retain(|name, _| takes.contains(&name.as_str()));
    }
    arguments
}

/// The tool and arguments for a command of the page that is passed on.
fn route(command: &str, arguments: Map<String, Value>) -> Option<(String, Value)> {
    let mut arguments = without_nulls(arguments);
    if command == "call_shared_tool" {
        let tool = arguments.get("name")?.as_str()?.to_owned();
        if !page_may(&tool) {
            return None;
        }
        let arguments = arguments.remove("arguments").unwrap_or_else(|| json!({}));
        return Some((tool, arguments));
    }
    let index = forwarded::FORWARDED
        .binary_search_by_key(&command, |&(name, _)| name)
        .ok()?;
    Some((
        forwarded::FORWARDED[index].1.to_owned(),
        Value::Object(arguments),
    ))
}

fn answer(invoke: tauri::ipc::Invoke) -> bool {
    let tauri::ipc::Invoke {
        message, resolver, ..
    } = invoke;
    let mut command = message.command().to_owned();
    let mut arguments = match message.payload() {
        tauri::ipc::InvokeBody::Json(Value::Object(arguments)) => arguments.clone(),
        _ => Map::new(),
    };
    if command == "call_shared_tool"
        && arguments.get("name").and_then(Value::as_str) == Some(companion::SHARED_TOOL)
    {
        command = companion::SHARED_TOOL.to_owned();
        arguments = Map::new();
    }
    let player = message
        .webview()
        .try_state::<Arc<Player>>()
        .map(|state| state.inner().clone());
    let app = message.webview().app_handle().clone();
    let companion = message
        .webview()
        .try_state::<Arc<companion::Companion>>()
        .map(|state| state.inner().clone());
    resolver.respond_async(async move {
        let unavailable = || format!("{command} is not available with the separate player yet");
        arguments = declared(&command, arguments);
        let answer = match player {
            None => Err(unavailable()),
            Some(player) if adapted::ADAPTED.contains(&command.as_str()) => {
                adapted::run(&player, &app, &command, without_nulls(arguments)).await
            }
            Some(player) if native::NATIVE.contains(&command.as_str()) => {
                native::run(&player, &app, &command, without_nulls(arguments)).await
            }
            Some(_)
                if command == companion::SHARED_TOOL
                    || companion::ANSWERED.contains(&command.as_str()) =>
            {
                match companion {
                    Some(companion) => companion.run(&command, without_nulls(arguments)).await,
                    None => Err(unavailable()),
                }
            }
            Some(player) => match route(&command, arguments) {
                Some((tool, arguments)) => player.call(&tool, arguments).await,
                None => Err(unavailable()),
            },
        };
        answer.map_err(tauri::ipc::InvokeError::from)
    });
    true
}

/// The app's own commands that need neither library nor player.
const SHARED: &[&str] = &[
    "cache_artwork",
    "player_failure_choice",
    "choose_backup_schedule_destination",
    "choose_directory_browser_root",
    "discover_pairing_host",
    "get_monochrome_verification",
    "get_mpv_status",
    "open_external_url",
    "open_monochrome_verification",
    "pick_directory",
    "pick_import_audio_sources",
    "read_cached_artwork_display",
    "remote_audio_control",
    "remote_audio_load",
    "remote_audio_preload",
    "remote_download",
    "remote_events_close",
    "remote_events_open",
    "remote_forget",
    "remote_http",
    "remote_pair",
    "remote_parse_pairing",
    "remote_probe_fingerprint",
    "remote_proxy_base",
    "remote_status",
    "set_now_playing_fullscreen",
    "submit_monochrome_verification",
    "take_launch_spotify_link",
];

pub(crate) fn run(context: tauri::Context) {
    let shared: Box<dyn Fn(tauri::ipc::Invoke) -> bool + Send + Sync> =
        Box::new(tauri::generate_handler![
            crate::player_failure_choice,
            crate::cache_artwork,
            crate::choose_backup_schedule_destination,
            crate::choose_directory_browser_root,
            crate::remote_mode::discover_pairing_host,
            crate::get_mpv_status,
            crate::open_external_url,
            crate::pick_directory,
            crate::pick_import_audio_sources,
            crate::artwork_display::read_cached_artwork_display,
            crate::remote_mode::remote_audio_control,
            crate::remote_mode::remote_audio_load,
            crate::remote_mode::remote_audio_preload,
            crate::remote_mode::remote_download,
            crate::remote_mode::remote_events_close,
            crate::remote_mode::remote_events_open,
            crate::remote_mode::remote_forget,
            crate::remote_mode::remote_http,
            crate::remote_mode::remote_pair,
            crate::remote_mode::remote_parse_pairing,
            crate::remote_mode::remote_probe_fingerprint,
            crate::remote_mode::remote_proxy_base,
            crate::remote_mode::remote_status,
            crate::set_now_playing_fullscreen,
            crate::take_launch_spotify_link,
            crate::monochrome_check::get_monochrome_verification,
            crate::monochrome_check::open_monochrome_verification,
            crate::monochrome_check::submit_monochrome_verification,
        ]);
    crate::app_builder()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let profile = match std::env::var_os("BURRATA_APP_DATA") {
                Some(dir) => PathBuf::from(dir),
                None => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&profile)?;
            let player = Arc::new(Player::new(
                std::fs::canonicalize(&profile)?,
                crate::release_resource_root(app.handle()).map_err(std::io::Error::other)?,
            )?);
            app.manage(player.clone());
            media::start_window(app.handle(), player.clone());
            // The player names pictures by their file; the page may read that folder alone.
            let pictures = player.profile.join("artwork");
            std::fs::create_dir_all(&pictures)?;
            // One grant for the flat folder, and none if something else stands in its place.
            if std::fs::symlink_metadata(&pictures)?.is_dir() {
                app.asset_protocol_scope()
                    .allow_directory(&pictures, false)?;
            }
            app.manage(crate::remote_mode::RemoteMode::new(player.profile.clone()));
            let drops = Arc::new(crate::import_drop::ImportDropRegistry::default());
            app.manage(drops.clone());
            if let Some(window) = app.get_webview_window("main") {
                let shown = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        lifecycle::close_requested(&shown, api);
                    }
                    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
                        paths,
                        position,
                        ..
                    }) = event
                    {
                        crate::announce_dropped_files(&shown, &drops, paths, position);
                    }
                });
            }
            // The extension's host finds the window's bridge by this file.
            if std::env::var_os("BURRATA_APP_DATA").is_none() {
                let resources = player.resources.clone();
                std::thread::spawn(move || {
                    if let Err(error) =
                        crate::install_integration::refresh_registered_host(&resources)
                    {
                        log::warn!("Could not refresh the registered browser helper: {error}");
                    }
                });
            }
            let companion = {
                // The bridge starts its server on the window's runtime.
                let handle = app.handle().clone();
                let (player, profile) = (player.clone(), player.profile.clone());
                tauri::async_runtime::block_on(async move {
                    companion::Companion::start(&handle, player, &profile)
                })
            };
            app.manage(companion);
            app.manage(lifecycle::Lifecycle::default());
            // The person's check in its own window; the player does not play from it yet.
            let check =
                Arc::new(burrata_providers::monochrome_verification::MonochromeVerification::new());
            check.set_persisted_profile(player.profile.join("monochrome-check"));
            monochrome::start(app.handle(), check.clone());
            app.manage(check);
            let (handle, shown) = (app.handle().clone(), player.clone());
            // Said again and again: the page may not be listening yet.
            tauri::async_runtime::spawn(async move {
                let mut said = None;
                loop {
                    let failure = shown.failure();
                    if failure.is_some() || said != failure {
                        let _ = handle.emit("player-failure", &failure);
                    }
                    said = failure;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                player
                    .follow(|name, payload| deliver(&handle, name, payload))
                    .await
            });
            Ok(())
        })
        .invoke_handler(move |invoke| {
            if SHARED.contains(&invoke.message.command()) {
                shared(invoke)
            } else {
                answer(invoke)
            }
        })
        .build(context)
        .expect("Burrata could not open its window")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                lifecycle::exit(app);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_page_reaches_by_name_only_what_it_calls_by_name_today() {
        let tools = burrata_service::catalog::registry().list();
        let may: Vec<&str> = tools
            .iter()
            .map(|spec| spec.name.as_str())
            .filter(|name| page_may(name))
            .collect();
        // The list was read, and the page keeps what it needs.
        assert!(may.len() > 150, "{}", may.len());
        for name in ["library_stats", "update_settings", "download_album"] {
            assert!(may.contains(&name), "{name}");
        }
        for name in &may {
            assert!(!burrata_service::handlers::window_only(name), "{name}");
        }
        for name in [
            "export_backup_settings",
            "inspect_backup_settings",
            "create_backup",
            "inspect_backup",
            "register_backup_restore_root",
            "add_directory_root",
            "seed_subsonic",
            "import_local_file",
            "window_reply",
            "set_automation_permissions",
        ] {
            let asked = object(json!({"name": name, "arguments": {"path": "/tmp/x"}}));
            assert_eq!(route("call_shared_tool", asked), None, "{name}");
        }
    }

    #[test]
    fn the_failure_screen_alone_chooses_and_only_while_shown() {
        assert!(accepts_choice("main", true));
        assert!(!accepts_choice("main", false));
        assert!(!accepts_choice("youtube-sign-in", true));
    }

    #[test]
    fn only_what_lies_in_the_image_is_named_relative_to_it() {
        let image = Path::new("/tmp/.mount_a");
        assert_eq!(
            in_own_image(&image.join("usr/lib/burrata"), Some(image)),
            Some(PathBuf::from("usr/lib/burrata"))
        );
        assert_eq!(
            in_own_image(Path::new("/usr/lib/burrata"), Some(image)),
            None
        );
        assert_eq!(in_own_image(Path::new("/usr/lib/burrata"), None), None);
    }

    #[test]
    fn only_the_parameters_of_the_apps_own_command_are_taken_over() {
        assert!(forwarded::PARAMETERS
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0));
        // The app opens a picker for the database; the tool would take a path.
        assert_eq!(
            declared(
                "seed_subsonic",
                object(json!({"discovered": false, "path": "/tmp/x"}))
            ),
            object(json!({"discovered": false}))
        );
        assert_eq!(
            declared(
                "call_shared_tool",
                object(json!({"name": "library_stats", "arguments": {}}))
            ),
            object(json!({"name": "library_stats", "arguments": {}}))
        );
    }

    #[test]
    fn commands_are_routed_by_the_table_and_unset_options_are_left_out() {
        assert!(forwarded::FORWARDED
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(
            route("notes_list", object(json!({"key": null}))),
            Some(("list_notes".into(), json!({})))
        );
        assert_eq!(
            route(
                "call_shared_tool",
                object(json!({"name": "library_stats", "arguments": {"a": 1}}))
            ),
            Some(("library_stats".into(), json!({"a": 1})))
        );
        assert_eq!(route("pick_directory", Map::new()), None);
    }

    #[test]
    fn answers_and_events_are_unwrapped() {
        let ok = burrata_service::envelope::success_response(json!([1]));
        assert_eq!(outcome(ok), Ok(json!([1])));
        assert_eq!(
            outcome(json!({"isError": true, "structuredContent": {"error": {"message": "No"}}})),
            Err("No".into())
        );
        assert_eq!(
            event(b"data: {\"seq\":1,\"name\":\"a\",\"payload\":2}\n"),
            Some(("a".into(), json!(2)))
        );
        assert_eq!(event(b": keep-alive\n"), None);
    }

    #[test]
    fn the_player_is_this_program_with_the_window_routes() {
        let command = player_command(Path::new("/library"), Path::new("/resources")).unwrap();
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(command.get_program(), std::env::current_exe().unwrap());
        assert!(arguments.starts_with(&["--player".as_ref(), "--data-dir".as_ref()]));
        assert!(arguments.contains(&"--window-access".as_ref()));
    }
}
