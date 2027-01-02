//! Closing this window and quitting. Closing ends both programs, unless "Keep playing when the
//! window is closed" is on and something is heard: then this process goes and the player plays
//! on. Quit (tray or menu) and every other exit end both. A player that does not answer is never
//! ended: this process goes alone and the player's own rule decides.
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
/// How long the player has to answer.
const ANSWER: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Lifecycle {
    /// Counts closes, so that the task of an earlier one does nothing.
    closes: AtomicU64,
    /// This process ends and the player stays.
    leaving: AtomicBool,
}

/// What a close does, by the player's answer.
#[derive(Debug, PartialEq)]
enum Close {
    /// Nothing is to play on: both programs end.
    Both,
    /// No answer: this process ends and the player is left to its own rule.
    LeavePlayer,
    /// The player plays on; the page says when this process may go.
    Wait,
}

fn on_close(plays_on: Option<bool>) -> Close {
    match plays_on {
        Some(false) => Close::Both,
        None => Close::LeavePlayer,
        Some(true) => Close::Wait,
    }
}

/// The quiet time of a hidden window after one more look. Only a clear "nothing" adds to it.
fn quiet_after(quiet: Duration, plays_on: Option<bool>) -> Duration {
    match plays_on {
        Some(true) => Duration::ZERO,
        Some(false) => quiet + CHECK,
        None => quiet,
    }
}

async fn ask(player: &Player, preferences: Option<serde_json::Value>) -> Option<bool> {
    tokio::time::timeout(ANSWER, player.plays_on(preferences))
        .await
        .ok()
        .flatten()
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
    match on_close(ask(&player, None).await) {
        Close::Both => return app.exit(0),
        Close::LeavePlayer => return leave(&app),
        Close::Wait => {}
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
        quiet = quiet_after(quiet, ask(&player, None).await);
    }
    // The player decides when it is done, after its downloads.
    leave(&app);
}

/// What the hidden page says about itself. Its preferences go to the player before it goes.
pub(super) async fn page_report(app: &tauri::AppHandle, player: &Player, report: ClosedReport) {
    let hidden = app
        .get_webview_window("main")
        .is_some_and(|window| !window.is_visible().unwrap_or(true));
    if hidden && !report.needed {
        if let Some(checkpoint) = report.checkpoint {
            ask(player, Some(checkpoint.frontend_preferences)).await;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_that_does_not_answer_is_left_running() {
        assert_eq!(on_close(Some(false)), Close::Both);
        assert_eq!(on_close(None), Close::LeavePlayer);
        assert_eq!(on_close(Some(true)), Close::Wait);
    }

    #[test]
    fn only_a_clear_nothing_adds_to_the_quiet_time() {
        let so_far = CHECK * 3;
        assert_eq!(quiet_after(so_far, Some(false)), so_far + CHECK);
        assert_eq!(quiet_after(so_far, None), so_far);
        assert_eq!(quiet_after(so_far, Some(true)), Duration::ZERO);
    }
}
