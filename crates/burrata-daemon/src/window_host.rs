//! The daemon's line to the desktop window: requests to the page (the UI bridge the app had) and
//! to the window's own process. Both travel on the window's event stream alone, never on the
//! shared bus that other clients read.
use burrata_core::event_sink::{try_emit, EventSink};
use burrata_engine::playback::PlaybackService;
use burrata_providers::connections::CredentialStore;
use burrata_service::{
    handlers::WindowBridgeHost,
    page_requests::{self, PageBridge, ToolError},
    server_link, BoxFuture, CommandError, ErrorCode, ReleaseDownloadHost, UiBridge,
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot};

const NO_WINDOW: &str = "No Burrata window is open";
const TWO_WINDOWS: &str = "More than one Burrata window is connected; close the others";

type Answer = Result<Value, String>;

pub struct DaemonWindow {
    /// One entry per connected event stream.
    windows: Mutex<Vec<(u64, mpsc::UnboundedSender<Value>)>>,
    next: AtomicU64,
    page: PageBridge,
    /// Requests to the window's process that wait for their answer.
    asked: Mutex<HashMap<String, oneshot::Sender<Answer>>>,
    /// The window has a browser extension connected to it.
    companion: AtomicBool,
    /// When the last window's stream ended.
    left: Mutex<Option<Instant>>,
    /// The page's preferences, as its window left them; in memory only, for backups.
    preferences: Mutex<Option<Value>>,
    first_attach: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    page_is_ready: OnceLock<Box<dyn Fn() + Send + Sync>>,
    timings: Mutex<Option<Value>>,
    created_epoch_ms: f64,
    store: Arc<Store>,
    playback: Option<Arc<PlaybackService>>,
    data_dir: PathBuf,
    /// The credential store of the app's server links, on the app's library.
    links: OnceLock<Arc<dyn CredentialStore>>,
}

/// One window's stream. Dropping it means that window is gone.
pub struct Attached {
    window: Arc<DaemonWindow>,
    id: u64,
    pub requests: mpsc::UnboundedReceiver<Value>,
}

impl Drop for Attached {
    fn drop(&mut self) {
        let Ok(mut windows) = self.window.windows.lock() else {
            return;
        };
        windows.retain(|(id, _)| *id != self.id);
        if windows.is_empty() {
            if let Ok(mut left) = self.window.left.lock() {
                *left = Some(Instant::now());
            }
            self.window.page.abandon();
            self.window.companion.store(false, Ordering::Release);
            if let Ok(mut asked) = self.window.asked.lock() {
                asked.clear();
            }
        }
    }
}

impl DaemonWindow {
    pub fn new(
        store: Arc<Store>,
        playback: Option<Arc<PlaybackService>>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            windows: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
            page: PageBridge::default(),
            asked: Mutex::new(HashMap::new()),
            companion: AtomicBool::new(false),
            left: Mutex::new(None),
            preferences: Mutex::new(None),
            first_attach: Mutex::new(None),
            page_is_ready: OnceLock::new(),
            timings: Mutex::new(None),
            created_epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            store,
            playback,
            data_dir,
            links: OnceLock::new(),
        }
    }

    /// Whether an extension can be asked through the window now.
    pub fn has_companion(&self) -> bool {
        self.companion.load(Ordering::Acquire)
    }

    /// Run `then` when a window reaches this player for the first time.
    pub fn when_first_attached(&self, then: impl FnOnce() + Send + 'static) {
        if let Ok(mut slot) = self.first_attach.lock() {
            *slot = Some(Box::new(then));
        }
    }

    /// Run `then` each time a window's page says it is ready.
    pub fn when_page_ready(&self, then: impl Fn() + Send + Sync + 'static) {
        let _ = self.page_is_ready.set(Box::new(then));
    }

    pub fn has_window(&self) -> bool {
        self.windows.lock().is_ok_and(|windows| !windows.is_empty())
    }

    /// How long the last window has been gone; `None` while one is there and before the first.
    pub fn gone_for(&self) -> Option<Duration> {
        self.left.lock().ok()?.map(|left| left.elapsed())
    }

    /// `Some` while there is no window to ask for its preferences: what the last one left.
    pub fn left_behind(&self) -> Option<Value> {
        if self.has_window() {
            return None;
        }
        let kept = self.preferences.lock().ok().and_then(|kept| kept.clone());
        Some(kept.unwrap_or_else(|| json!({})))
    }

    /// The setting "Keep playing when the window is closed".
    pub fn keeps_playing(&self) -> bool {
        self.store
            .settings()
            .is_ok_and(|settings| settings.keep_playing_when_closed)
    }

    fn sounding(&self) -> bool {
        self.playback.as_ref().is_some_and(|playback| {
            matches!(
                playback.snapshot()["status"].as_str(),
                Some("playing" | "buffering" | "resolving")
            )
        })
    }

    pub fn link_servers(&self, secrets: Arc<dyn CredentialStore>) {
        let _ = self.links.set(secrets);
    }

    pub fn attach(self: &Arc<Self>) -> Attached {
        let (sender, requests) = mpsc::unbounded_channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut windows) = self.windows.lock() {
            windows.push((id, sender));
        }
        if let Ok(mut left) = self.left.lock() {
            *left = None;
        }
        let first = self
            .first_attach
            .lock()
            .ok()
            .and_then(|mut then| then.take());
        if let Some(then) = first {
            then();
        }
        Attached {
            window: self.clone(),
            id,
            requests,
        }
    }

    /// The one window, or the reason there is none to ask.
    fn only_window(&self) -> Result<mpsc::UnboundedSender<Value>, CommandError> {
        let unavailable = |why: &str| CommandError::new(ErrorCode::Unsupported, why);
        let windows = self.windows.lock().map_err(|_| unavailable(NO_WINDOW))?;
        match windows.as_slice() {
            [(_, sender)] => Ok(sender.clone()),
            [] => Err(unavailable(NO_WINDOW)),
            _ => Err(unavailable(TWO_WINDOWS)),
        }
    }

    /// Runs one request against the page, if exactly one window can be asked.
    async fn asking<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, ToolError>>,
    ) -> Result<T, CommandError> {
        self.only_window()?;
        work.await.map_err(Into::into)
    }
}

/// The page's events go to the one window.
impl EventSink for DaemonWindow {
    fn emit_json(&self, event: &str, payload: Value) {
        let _ = self.try_emit_json(event, payload);
    }

    fn try_emit_json(&self, event: &str, payload: Value) -> Result<(), String> {
        let window = self.only_window().map_err(|error| error.message)?;
        window
            .send(json!({"seq":0,"name":event,"payload":payload}))
            .map_err(|_| NO_WINDOW.into())
    }
}

/// Forgets a request whose caller stopped waiting, and tells the window.
struct Asked<'a> {
    window: &'a DaemonWindow,
    id: String,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let unanswered = self
            .window
            .asked
            .lock()
            .ok()
            .and_then(|mut asked| asked.remove(&self.id))
            .is_some();
        if unanswered {
            let _ = try_emit(
                self.window,
                "window-app-request-cancelled",
                json!({"requestId":self.id}),
            );
        }
    }
}

impl WindowBridgeHost for DaemonWindow {
    fn page(&self) -> &PageBridge {
        &self.page
    }

    fn notify_page(&self, event: &str, payload: Value) {
        self.emit_json(event, payload);
    }

    fn page_ready(&self, a: &Value) {
        let ready = a["ready"].as_bool().unwrap_or(false);
        self.page.frontend_ready.store(ready, Ordering::Release);
        if ready {
            if let Some(then) = self.page_is_ready.get() {
                then();
            }
            page_requests::record_startup_timings(
                &self.timings,
                self.created_epoch_ms,
                a.get("startupTimings"),
                a["timeOriginMs"].as_f64(),
            );
            if a["startupLibraryComplete"].as_bool().unwrap_or(true) {
                page_requests::record_startup_library_page(
                    &self.timings,
                    a["startupLibraryPageMs"].as_f64(),
                );
            }
        }
    }

    fn startup_timings(&self) -> Option<Value> {
        self.timings.lock().ok().and_then(|timings| timings.clone())
    }

    fn ask_app<'a>(
        &'a self,
        kind: &'a str,
        payload: Value,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async move {
            let window = self.only_window()?;
            let id = uuid::Uuid::new_v4().to_string();
            let (answer, answered) = oneshot::channel();
            self.asked
                .lock()
                .map_err(|_| CommandError::failed("The window cannot be asked"))?
                .insert(id.clone(), answer);
            let _asked = Asked {
                window: self,
                id: id.clone(),
            };
            window
                .send(json!({"seq":0,"name":"window-app-request",
                    "payload":{"requestId":id,"kind":kind,"payload":payload}}))
                .map_err(|_| CommandError::new(ErrorCode::Unsupported, NO_WINDOW))?;
            match tokio::time::timeout(timeout, answered).await {
                Ok(Ok(answer)) => answer.map_err(CommandError::failed),
                Ok(Err(_)) => Err(CommandError::failed("The Burrata window closed")),
                Err(_) => Err(CommandError::new(
                    ErrorCode::Timeout,
                    "The Burrata window did not answer in time",
                )),
            }
        })
    }

    fn keep_preferences(&self, preferences: &Value) -> Result<(), CommandError> {
        use burrata_engine::backup_manager::MAX_FRONTEND_CHECKPOINT_BYTES;
        let size = serde_json::to_vec(preferences).map_or(usize::MAX, |bytes| bytes.len());
        if !preferences.is_object() || size > MAX_FRONTEND_CHECKPOINT_BYTES {
            return Err(CommandError::invalid_argument(
                "frontendPreferences is not a usable preference set",
            ));
        }
        let kept = burrata_engine::backup_state::sanitize_frontend_preferences(preferences);
        let kept = serde_json::to_value(kept).map_err(|e| CommandError::failed(e.to_string()))?;
        if let Ok(mut held) = self.preferences.lock() {
            *held = Some(kept);
        }
        Ok(())
    }

    fn plays_on(&self) -> bool {
        self.keeps_playing()
            && (self.sounding()
                || crate::guest_activity::listening()
                || crate::guest_activity::open_streams() > 0)
    }

    fn companion_connected(&self, connected: bool) {
        self.companion.store(connected, Ordering::Release);
    }

    fn app_replied(&self, request_id: &str, answer: Answer) {
        let waiting = self
            .asked
            .lock()
            .ok()
            .and_then(|mut asked| asked.remove(request_id));
        if let Some(waiting) = waiting {
            let _ = waiting.send(answer);
        }
    }
}

/// How long the window's process has for a picture of itself or a new size.
const APP_ANSWER: Duration = Duration::from_secs(30);

impl UiBridge for DaemonWindow {
    // Pictures and the size of the window are the window process's to take and set.
    fn capture_main_ui<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        self.ask_app("ui.captureMain", a.clone(), APP_ANSWER)
    }
    fn resize_app_window<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        self.ask_app("ui.resizeWindow", a.clone(), APP_ANSWER)
    }
    fn inspect_playback_layout(&self) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(self.asking(self.page.inspect_playback_layout(self)))
    }
    fn interact_queue_ui<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(self.asking(self.page.interact_queue_ui(
            self,
            Some(&self.data_dir),
            self.playback.as_ref(),
            a,
        )))
    }
    fn set_player_panel<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async move {
            let panel = page_requests::parse_player_panel_request(a)?;
            self.asking(self.page.set_player_panel(self, panel)).await
        })
    }
    fn search_ui<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async move {
            let request = page_requests::parse_search_ui_request(a)?;
            self.asking(self.page.search_ui(self, request)).await
        })
    }
    fn search_control<'a>(
        &'a self,
        kind: &'a str,
        a: &'a Value,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(self.asking(self.page.search_control(self, kind, a)))
    }
    fn navigate_ui<'a>(&'a self, a: &'a Value) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async move {
            let target = page_requests::parse_ui_navigation_request(a)?;
            self.asking(self.page.navigate_ui(self, &self.store, target))
                .await
        })
    }
    // Native playback answers these in the handler.
    fn identify_playing_track<'a>(
        &'a self,
        _: &'a Value,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async { Err(unavailable("Identification")) })
    }
    fn cancel_playing_track_identification<'a>(
        &'a self,
        _: &'a Value,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async { Err(unavailable("Identification")) })
    }
}

impl ReleaseDownloadHost for DaemonWindow {
    /// Network and library only: needs no open window.
    fn linked_download(
        &self,
        tool: &'static str,
        args: Value,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move {
            let secrets = self
                .links
                .get()
                .ok_or_else(|| CommandError::failed("No download server linked"))?;
            server_link::linked_call(&self.data_dir, secrets.clone(), tool, args)
                .await
                .map_err(CommandError::failed)
        })
    }

    fn start_release_download(&self, a: &Value) -> Result<Value, CommandError> {
        self.only_window()?;
        self.page
            .start_release_download(self, a)
            .map_err(Into::into)
    }
    fn start_local_playlist_download(&self, a: &Value) -> Result<Value, CommandError> {
        self.only_window()?;
        self.page
            .start_local_playlist_download(self, a)
            .map_err(Into::into)
    }
    fn download_status(&self, a: &Value) -> Result<Value, CommandError> {
        let id = page_requests::parse_release_download_operation_id(a)?;
        let operations = self
            .page
            .release_download_operations
            .lock()
            .map_err(|_| CommandError::failed("Download operation registry unavailable"))?;
        operations
            .get(&id)
            .cloned()
            .ok_or_else(|| CommandError::invalid_argument("Download operation was not found"))
    }
}

fn unavailable(what: &str) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        format!("{what} is not available from the player yet"),
    )
}
