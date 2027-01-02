//! The system's media controls. Exactly one process holds them: on Linux the player, with a
//! window or without (MPRIS); on Windows and macOS the window, which passes the keys on.
use super::Player;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::{any::Any, sync::Arc};
use tauri::Manager as _;
use tokio::sync::watch;

/// The player as the window's controls see it.
pub(super) struct WindowMedia {
    player: Arc<Player>,
    state: watch::Sender<Value>,
}

impl WindowMedia {
    /// A state the player sent.
    pub(super) fn changed(&self, state: &Value) {
        self.state.send_replace(state.clone());
    }
}

impl crate::system_media::MediaPlayer for WindowMedia {
    fn enabled(&self) -> bool {
        true
    }
    fn snapshot(&self) -> Value {
        self.state.borrow().clone()
    }
    fn subscribe(&self) -> watch::Receiver<Value> {
        self.state.subscribe()
    }
    fn execute(
        &self,
        action: &'static str,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> BoxFuture<'_, Result<(), String>> {
        let mut command = json!({"action": action});
        if let Some(position) = position {
            command["position"] = json!(position);
        }
        if let Some(volume) = volume {
            command["volume"] = json!(volume);
        }
        let command = json!({"command": command});
        Box::pin(async move {
            self.player
                .call("playback_command", command)
                .await
                .map(|_| ())
        })
    }
}

/// Take the keys in the window, where the system wants them there (`SystemMediaService` does
/// nothing on Linux). Call on the setup thread.
pub(super) fn start_window(app: &tauri::AppHandle, player: Arc<Player>) {
    let media = Arc::new(WindowMedia {
        player: player.clone(),
        state: watch::Sender::new(Value::Null),
    });
    app.manage(media.clone());
    let shown = media.clone();
    tauri::async_runtime::spawn(async move {
        // What is there before anything changes.
        if let Ok(state) = player.call("get_playback_snapshot", json!({})).await {
            shown.changed(&state);
        }
    });
    match crate::system_media::SystemMediaService::start(app.clone(), media) {
        Ok(service) => {
            app.manage(service);
        }
        Err(error) => log::warn!("System media controls unavailable: {error}"),
    }
}

/// Told to the window before the player ends on the owner's Quit, so that it ends too.
pub(super) const QUIT_EVENT: &str = "player-quit";

#[cfg(target_os = "linux")]
pub(crate) fn attach(daemon: &burrata_daemon::RunningDaemon) -> Box<dyn Any> {
    let (Some(engine), Some(frontend)) = (
        daemon.service.ctx.playback.clone(),
        daemon.service.ctx.playback_frontend.clone(),
    ) else {
        return Box::new(());
    };
    let controls = Arc::new(Controls {
        frontend,
        bus: daemon.bus.clone(),
        quit: daemon.quit.clone(),
        runtime: tokio::runtime::Handle::current(),
    });
    let artwork = Some(daemon.data_dir.join("artwork"));
    match crate::mpris::MprisService::start(controls, artwork, engine.subscribe()) {
        Ok(service) => Box::new(service),
        Err(error) => {
            log::warn!("System media controls unavailable: {error}");
            Box::new(())
        }
    }
}

/// On Windows the player holds the controls only after the last window has gone and music was
/// meant to go on; a window takes them back by coming.
#[cfg(target_os = "windows")]
pub(crate) fn attach(daemon: &burrata_daemon::RunningDaemon) -> Box<dyn Any> {
    let (Some(engine), Some(left_playing)) = (
        daemon.service.ctx.playback.clone(),
        daemon.window_left_playing(),
    ) else {
        return Box::new(());
    };
    let runtime = tokio::runtime::Handle::current();
    match crate::system_media::hold_while(engine, left_playing, runtime) {
        Ok(controls) => Box::new(controls),
        Err(error) => {
            log::warn!("System media controls unavailable: {error}");
            Box::new(())
        }
    }
}

/// macOS: the window holds them; a player without one has none yet.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub(crate) fn attach(_daemon: &burrata_daemon::RunningDaemon) -> Box<dyn Any> {
    Box::new(())
}

#[cfg(target_os = "linux")]
struct Controls {
    frontend: std::sync::Arc<dyn burrata_service::PlaybackFrontend>,
    bus: std::sync::Arc<burrata_service::events::EventBus>,
    quit: std::sync::Arc<tokio::sync::Notify>,
    runtime: tokio::runtime::Handle,
}

#[cfg(target_os = "linux")]
impl crate::mpris::MediaControls for Controls {
    fn command(
        &self,
        action: String,
        position: Option<f64>,
        volume: Option<f64>,
        mode: Option<String>,
    ) -> futures_util::future::BoxFuture<'_, Result<(), String>> {
        let frontend = self.frontend.clone();
        // On the player's own runtime: what a command starts must outlive this call.
        let task = self.runtime.spawn(async move {
            frontend
                .playback(&action, Vec::new(), mode, position, volume)
                .await
                .map(|_| ())
                .map_err(|error| error.message)
        });
        Box::pin(async move { task.await.map_err(|error| error.to_string())? })
    }

    /// The window is this program without arguments; one that is open only comes forward.
    fn raise(&self) -> Result<(), String> {
        let mut child = super::this_program()
            .and_then(|program| std::process::Command::new(program).spawn())
            .map_err(|error| format!("Could not open Burrata: {error}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn quit(&self) {
        use burrata_core::event_sink::EventSink as _;
        self.bus.emit_json(QUIT_EVENT, serde_json::Value::Null);
        let quit = self.quit.clone();
        self.runtime.spawn(async move {
            // The event leaves first.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            quit.notify_one();
        });
    }
}
