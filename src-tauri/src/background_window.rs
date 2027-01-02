//! "Keep playing when the window is closed" (a setting, off by default).
//!
//! Closing the window while something plays leaves the music going. The window is hidden at once and
//! the page is asked what it still needs: with nothing, the window is destroyed to free its memory;
//! otherwise it stays hidden until the page says it may go. Starting Burrata again or MPRIS Raise
//! brings the window back. Closing while nothing plays quits as it always did.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use burrata_engine::backup_manager::FrontendCheckpointResponse;
use tauri::{AppHandle, Emitter, Manager};

/// Without a window and with nothing playing this long, the app quits.
const QUIET_QUIT: Duration = Duration::from_secs(30 * 60);
const QUIET_CHECK: Duration = Duration::from_secs(60);
/// A page that does not answer a close is taken to have nothing to add.
const PAGE_ANSWER: Duration = Duration::from_secs(5);

/// What the page says about itself after a close.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedReport {
    /// The page itself makes sound right now.
    pub playing: bool,
    /// The page still has something to do, so it must stay.
    pub needed: bool,
    /// What a backup asks the page for, to answer with while it is gone.
    #[serde(default)]
    pub checkpoint: Option<Checkpoint>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub frontend_preferences: serde_json::Value,
    #[serde(default)]
    pub webview_playback: Option<serde_json::Value>,
}

#[derive(Default)]
struct State {
    closed: bool,
    /// Counts closes, so that a task of an earlier one does nothing.
    epoch: u64,
    answered: bool,
    page_playing: bool,
    checkpoint: Option<Checkpoint>,
}

static STATE: Mutex<State> = Mutex::new(State {
    closed: false,
    epoch: 0,
    answered: false,
    page_playing: false,
    checkpoint: None,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn closed() -> bool {
    state().closed
}

fn sounding(status: &str) -> bool {
    matches!(status, "playing" | "buffering" | "resolving")
}

#[derive(Debug, PartialEq)]
enum Step {
    Quit,
    Destroy,
    Keep,
}

/// What to do with a hidden window after the page's answer.
fn step(native_playing: bool, report: &ClosedReport, may_destroy: bool, first: bool) -> Step {
    // Only the close itself quits; a pause later waits out the quiet time.
    if first && !native_playing && !report.playing {
        Step::Quit
    } else if may_destroy && !report.needed {
        Step::Destroy
    } else {
        Step::Keep
    }
}

fn quiet_too_long(quiet_since: &mut Option<Instant>, playing: bool, now: Instant) -> bool {
    if playing {
        *quiet_since = None;
        return false;
    }
    now.duration_since(*quiet_since.get_or_insert(now)) >= QUIET_QUIT
}

fn native_playing(app: &AppHandle) -> bool {
    app.try_state::<crate::AppState>().is_some_and(|state| {
        state.playback.snapshot()["status"]
            .as_str()
            .is_some_and(sounding)
    })
}

fn enabled(app: &AppHandle) -> bool {
    app.try_state::<crate::AppState>().is_some_and(|state| {
        state
            .store
            .settings()
            .is_ok_and(|settings| settings.keep_playing_when_closed)
    })
}

/// Handle the window's close request. With the setting off this does nothing.
pub(crate) fn close_requested(window: &tauri::WebviewWindow, api: &tauri::CloseRequestApi) {
    let app = window.app_handle().clone();
    if !enabled(&app) {
        return;
    }
    api.prevent_close();
    let _ = window.hide();
    let epoch = {
        let mut state = state();
        state.closed = true;
        state.answered = false;
        state.page_playing = false;
        state.checkpoint = None;
        state.epoch += 1;
        state.epoch
    };
    let _ = app.emit_to("main", "window-closed", ());
    tauri::async_runtime::spawn(watch(app, epoch));
}

async fn watch(app: AppHandle, epoch: u64) {
    let current = |epoch| {
        let state = state();
        state.closed && state.epoch == epoch
    };
    tokio::time::sleep(PAGE_ANSWER).await;
    if current(epoch) && !state().answered && !native_playing(&app) {
        app.exit(0);
        return;
    }
    let mut quiet_since = None;
    while current(epoch) {
        let playing = native_playing(&app) || state().page_playing;
        if quiet_too_long(&mut quiet_since, playing, Instant::now()) {
            app.exit(0);
            return;
        }
        tokio::time::sleep(QUIET_CHECK).await;
    }
}

/// The page's answer to a close, and again whenever it has something new to say.
#[tauri::command]
pub(crate) fn closed_window_report(app: AppHandle, report: ClosedReport) {
    let native = native_playing(&app);
    // The page and its window can only be dropped where nothing else hangs on them: macOS and
    // Windows media controls hold the window, so there it stays hidden.
    let may_destroy = cfg!(target_os = "linux");
    let next = {
        let mut state = state();
        if !state.closed {
            return;
        }
        let first = !state.answered;
        state.answered = true;
        state.page_playing = report.playing;
        state.checkpoint = report.checkpoint.clone();
        step(native, &report, may_destroy, first)
    };
    match next {
        Step::Quit => app.exit(0),
        Step::Destroy => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.destroy();
            }
        }
        Step::Keep => {}
    }
}

/// Answer a backup's question for a page that is gone. False when the page is there to answer.
pub(crate) fn answer_checkpoint(app: &AppHandle, request: &serde_json::Value) -> bool {
    if app.get_webview_window("main").is_some() {
        return false;
    }
    let (Some(checkpoint), Some(request_id), Some(state)) = (
        state().checkpoint.clone(),
        request["requestId"].as_str(),
        app.try_state::<crate::AppState>(),
    ) else {
        return false;
    };
    state
        .backup_manager
        .submit_frontend_checkpoint(FrontendCheckpointResponse {
            request_id: request_id.to_owned(),
            frontend_preferences: checkpoint.frontend_preferences,
            webview_playback: checkpoint.webview_playback,
        })
        .is_ok()
}

/// Bring the window back, making it anew if it was dropped.
pub(crate) fn reopen(app: &AppHandle) {
    {
        let mut state = state();
        state.closed = false;
        state.page_playing = false;
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = app.emit_to("main", "window-reopened", ());
        return;
    }
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned()
    else {
        return;
    };
    match tauri::WebviewWindowBuilder::from_config(app, &config).and_then(|builder| builder.build())
    {
        Ok(window) => {
            crate::attach_main_window(&window);
            let _ = window.set_focus();
        }
        Err(error) => eprintln!("Could not reopen the window: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(playing: bool, needed: bool) -> ClosedReport {
        ClosedReport {
            playing,
            needed,
            checkpoint: None,
        }
    }

    #[test]
    fn a_close_quits_unless_something_plays_and_drops_the_page_only_when_it_may() {
        // Paused or nothing loaded: as before.
        assert_eq!(step(false, &report(false, false), true, true), Step::Quit);
        assert_eq!(step(false, &report(false, true), true, true), Step::Quit);
        assert_eq!(step(true, &report(false, false), true, true), Step::Destroy);
        assert_eq!(step(true, &report(false, true), true, true), Step::Keep);
        // The page plays: it is needed, and says so.
        assert_eq!(step(false, &report(true, true), true, true), Step::Keep);
        assert_eq!(step(true, &report(false, false), false, true), Step::Keep);
        // Paused later on: no quit until the quiet time is over.
        assert_eq!(step(false, &report(false, true), true, false), Step::Keep);
        assert_eq!(
            step(false, &report(false, false), true, false),
            Step::Destroy
        );
    }

    #[test]
    fn half_an_hour_without_sound_quits_and_playing_starts_the_time_again() {
        let start = Instant::now();
        let mut since = None;
        assert!(!quiet_too_long(&mut since, false, start));
        assert!(!quiet_too_long(
            &mut since,
            false,
            start + QUIET_QUIT - QUIET_CHECK
        ));
        assert!(!quiet_too_long(&mut since, true, start + QUIET_QUIT));
        assert!(!quiet_too_long(
            &mut since,
            false,
            start + QUIET_QUIT + QUIET_CHECK
        ));
        assert!(quiet_too_long(
            &mut since,
            false,
            start + QUIET_QUIT * 2 + QUIET_CHECK
        ));
    }

    #[test]
    fn only_audible_states_count_as_playing() {
        assert!(["playing", "buffering", "resolving"]
            .iter()
            .all(|status| sounding(status)));
        assert!(!["paused", "idle", "failed", ""]
            .iter()
            .any(|status| sounding(status)));
    }
}
