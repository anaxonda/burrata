//! Closing this window and quitting. Closing ends both programs, unless "Keep playing when the
//! window is closed" is on and something is heard: then this process goes and the player plays
//! on. Quit (tray or menu) and every other exit end both.
use super::Player;
use crate::background_window::ClosedReport;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;
use tauri::{Emitter as _, Manager as _};

const CHECK: Duration = Duration::from_secs(60);
/// A page that must stay is let go after this long without sound, as in the app.
const QUIET: Duration = Duration::from_secs(30 * 60);
/// A player that does not answer this soon is taken to play nothing.
const ANSWER: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Lifecycle {
    /// Counts closes, so that the task of an earlier one does nothing.
    closes: AtomicU64,
    /// This process ends and the player stays.
    leaving: AtomicBool,
}

async fn plays_on(player: &Player) -> bool {
    tokio::time::timeout(ANSWER, player.plays_on())
        .await
        .unwrap_or(false)
}

fn leave(app: &tauri::AppHandle) {
    app.state::<Lifecycle>()
        .leaving
        .store(true, Ordering::Release);
    app.exit(0);
}

pub(super) fn close_requested(window: &tauri::WebviewWindow, api: &tauri::CloseRequestApi) {
    api.prevent_close();
    // At once: the answer may take a moment.
    let _ = window.hide();
    tauri::async_runtime::spawn(closed(window.clone()));
}

async fn closed(window: tauri::WebviewWindow) {
    let app = window.app_handle().clone();
    let player = app.state::<Arc<Player>>().inner().clone();
    let close = 1 + app
        .state::<Lifecycle>()
        .closes
        .fetch_add(1, Ordering::AcqRel);
    if !plays_on(&player).await {
        app.exit(0);
        return;
    }
    // The page says whether it may go; see `page_report`.
    let _ = app.emit_to("main", "window-closed", ());
    let mut quiet = Duration::ZERO;
    while quiet < QUIET {
        tokio::time::sleep(CHECK).await;
        if app.state::<Lifecycle>().closes.load(Ordering::Acquire) != close
            || window.is_visible().unwrap_or(true)
        {
            return;
        }
        quiet = if plays_on(&player).await {
            Duration::ZERO
        } else {
            quiet + CHECK
        };
    }
    // The player decides when it is done, after its downloads.
    leave(&app);
}

/// What the hidden page says about itself.
pub(super) fn page_report(app: &tauri::AppHandle, report: &ClosedReport) {
    let hidden = app
        .get_webview_window("main")
        .is_some_and(|window| !window.is_visible().unwrap_or(true));
    if hidden && !report.needed {
        leave(app);
    }
}

/// The process ends.
pub(super) fn exit(app: &tauri::AppHandle) {
    let leaving = app
        .try_state::<Lifecycle>()
        .is_some_and(|state| state.leaving.load(Ordering::Acquire));
    if leaving {
        return;
    }
    if let Some(player) = app.try_state::<Arc<Player>>() {
        tauri::async_runtime::block_on(player.quit());
    }
}
