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
mod native;
pub(crate) use companion::accept_youtube_handoff;

use burrata_service::{discovery, local_credential::LocalCredential};
use futures_util::StreamExt as _;
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{Emitter as _, Manager as _};

/// Tells the player where this build's bundled helpers are.
pub(crate) const RESOURCES_VARIABLE: &str = "BURRATA_PLAYER_RESOURCES";
const DISCOVERY_FILE: &str = "automation.json";
const START_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn wanted() -> bool {
    std::env::var("BURRATA_SEPARATE_PLAYER").is_ok_and(|value| value == "1")
}

/// The one place that says which program the player is.
fn player_command(profile: &Path, resources: &Path) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--player", "--data-dir"])
        .arg(profile)
        .args([
            "--listen",
            "127.0.0.1:0",
            "--loopback-only",
            "--window-access",
            "--quit-when-idle",
            "1800",
        ])
        .env(RESOURCES_VARIABLE, resources);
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

struct Link {
    /// `http://127.0.0.1:port`.
    base: String,
    window: LocalCredential,
}

struct Player {
    profile: PathBuf,
    resources: PathBuf,
    http: reqwest::Client,
    link: tokio::sync::OnceCell<Link>,
}

impl Player {
    /// The running player of this library, or a new one.
    async fn link(&self) -> Result<&Link, String> {
        self.link.get_or_try_init(|| self.attach()).await
    }

    async fn answering(&self) -> Option<Link> {
        let (base, window) = discovery::read_window(&self.profile)?;
        let reply = self
            .http
            .get(format!("{base}/v1/window/tools"))
            .bearer_auth(window.expose())
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        reply.status().is_success().then_some(Link { base, window })
    }

    async fn attach(&self) -> Result<Link, String> {
        if let Some(link) = self.answering().await {
            return Ok(link);
        }
        let failed = |error: std::io::Error| format!("Could not start the player: {error}");
        // Beside the library, not in it: a player that refuses must leave it unchanged.
        let log = burrata_core::safe_file::open_log(&self.profile.with_extension("player.log"))
            .map_err(failed)?;
        let mut command = player_command(&self.profile, &self.resources).map_err(failed)?;
        command
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(failed)?)
            .stderr(log);
        let mut child = command.spawn().map_err(failed)?;
        let started = Instant::now();
        while started.elapsed() < START_TIMEOUT {
            if let Some(link) = self.answering().await {
                // Collect it when it ends, however long that takes.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(link);
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("The player stopped while starting ({status})"));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err("The player did not answer in time".into())
    }

    async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let link = self.link().await?;
        let reply: Value = self
            .http
            .post(format!("{}/v1/window/call", link.base))
            .bearer_auth(link.window.expose())
            .json(&json!({"name": tool, "arguments": arguments}))
            .send()
            .await
            .map_err(|_| "The player does not answer".to_owned())?
            .json()
            .await
            .map_err(|_| "The player sent an answer that cannot be read".to_owned())?;
        outcome(reply)
    }

    /// Pass the player's events to the page, for as long as the window runs.
    async fn relay_events(&self, app: &tauri::AppHandle) {
        let Ok(link) = self.link().await else {
            return;
        };
        loop {
            let reply = self
                .http
                .get(format!("{}/v1/window/events", link.base))
                .bearer_auth(link.window.expose())
                .send()
                .await;
            if let Ok(reply) = reply {
                let mut chunks = reply.bytes_stream();
                let mut buffer = Vec::new();
                while let Some(Ok(chunk)) = chunks.next().await {
                    buffer.extend_from_slice(&chunk);
                    while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = buffer.drain(..=end).collect();
                        if let Some((name, payload)) = event(&line) {
                            deliver(app, &name, payload);
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Ask the player to end; it was started so that its owner may.
    async fn quit(&self) {
        let (Some(link), Some(token)) = (
            self.link.get(),
            discovery::read_token(&self.profile, DISCOVERY_FILE),
        ) else {
            return;
        };
        let _ = self
            .http
            .post(format!("{}/automation/quit", link.base))
            .bearer_auth(token)
            .timeout(Duration::from_secs(2))
            .send()
            .await;
    }
}

/// An event of the player: a request of this process, or the page's.
fn deliver(app: &tauri::AppHandle, name: &str, payload: Value) {
    let companion = app.try_state::<Arc<companion::Companion>>();
    match (name, companion) {
        ("window-app-request", Some(companion)) => {
            let asked = companion.inner().clone().asked(app.clone(), payload);
            tauri::async_runtime::spawn(asked);
        }
        ("window-app-request-cancelled", Some(companion)) => companion.cancelled(&payload),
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

/// The tool and arguments for a command of the page that is passed on.
fn route(command: &str, arguments: Map<String, Value>) -> Option<(String, Value)> {
    let mut arguments = without_nulls(arguments);
    if command == "call_shared_tool" {
        let tool = arguments.get("name")?.as_str()?.to_owned();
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
            let player = Arc::new(Player {
                profile: std::fs::canonicalize(&profile)?,
                resources: crate::release_resource_root(app.handle())
                    .map_err(std::io::Error::other)?,
                // The player is on this computer: never through a proxy.
                http: reqwest::Client::builder().no_proxy().build()?,
                link: Default::default(),
            });
            app.manage(player.clone());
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
            // The person's check in its own window; the player does not play from it yet.
            let check =
                Arc::new(burrata_providers::monochrome_verification::MonochromeVerification::new());
            check.set_persisted_profile(player.profile.join("monochrome-check"));
            app.manage(check);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { player.relay_events(&handle).await });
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
                if let Some(player) = app.try_state::<Arc<Player>>() {
                    tauri::async_runtime::block_on(player.quit());
                }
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
                object(json!({"name": "get_settings", "arguments": {"a": 1}}))
            ),
            Some(("get_settings".into(), json!({"a": 1})))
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
