//! The window of the separate player: it opens no library and passes the page's commands to a
//! player process over the owner window's routes. Only this native side holds the window's
//! value; the page never sees it.
//!
//! Not complete, so only on request (`BURRATA_SEPARATE_PLAYER=1`): commands missing from
//! [`forwarded::FORWARDED`] answer that they are not available.
mod forwarded;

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
                            let _ = app.emit(&name, payload);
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

/// The tool and arguments for a command of the page, if the player answers it.
fn route(command: &str, mut arguments: Map<String, Value>) -> Option<(String, Value)> {
    // An absent `Option` of a Tauri command arrives as null; a tool wants it left out.
    arguments.retain(|_, value| !value.is_null());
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
    let command = message.command().to_owned();
    let arguments = match message.payload() {
        tauri::ipc::InvokeBody::Json(Value::Object(arguments)) => arguments.clone(),
        _ => Map::new(),
    };
    let player = message
        .webview()
        .try_state::<Arc<Player>>()
        .map(|state| state.inner().clone());
    resolver.respond_async(async move {
        let answer = match (player, route(&command, arguments)) {
            (Some(player), Some((tool, arguments))) => player.call(&tool, arguments).await,
            _ => Err(format!(
                "{command} is not available with the separate player yet"
            )),
        };
        answer.map_err(tauri::ipc::InvokeError::from)
    });
    true
}

pub(crate) fn run(context: tauri::Context) {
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
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { player.relay_events(&handle).await });
            Ok(())
        })
        .invoke_handler(answer)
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
