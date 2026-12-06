//! Tauri-free seams for non-UI services (headless step O).
//!
//! Services take `Arc<dyn EventSink>` / `Arc<dyn AppContext>` instead of
//! `tauri::AppHandle`, so they can run and be tested without a Tauri runtime.
//! Only the adapters in this file touch Tauri types.
use serde::Serialize;
#[cfg(test)]
use std::sync::Mutex;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Emitter, Manager};

/// Destination for UI/frontend events. Delivery is best-effort: errors are
/// ignored, matching the previous `let _ = app.emit(..)` call sites.
pub trait EventSink: Send + Sync + 'static {
    fn emit_json(&self, event: &str, payload: serde_json::Value);

    /// Like [`EventSink::emit_json`] but reports delivery failure, for callers
    /// that must react to an undeliverable event.
    fn try_emit_json(&self, event: &str, payload: serde_json::Value) -> Result<(), String> {
        self.emit_json(event, payload);
        Ok(())
    }
}

/// Typed helper over [`EventSink::emit_json`]. Serialization failures drop the event.
#[allow(dead_code)]
pub fn emit<T: Serialize>(sink: &dyn EventSink, event: &str, payload: &T) {
    if let Ok(value) = serde_json::to_value(payload) {
        sink.emit_json(event, value);
    }
}

/// Like [`emit`] but takes the payload by value and reports serialization or
/// delivery failure.
pub fn try_emit<T: Serialize>(sink: &dyn EventSink, event: &str, payload: T) -> Result<(), String> {
    let value = serde_json::to_value(payload).map_err(|e| e.to_string())?;
    sink.try_emit_json(event, value)
}

/// What non-UI services need from the application host.
#[allow(dead_code)]
pub trait AppContext: Send + Sync + 'static {
    fn events(&self) -> Arc<dyn EventSink>;
    /// The per-user application data directory.
    fn app_data_dir(&self) -> Result<PathBuf, String>;
    /// Restart the application process (does not return in production).
    fn restart(&self);
    /// Grant the webview asset protocol read access to `path`.
    fn allow_asset_file(&self, path: &Path) -> Result<(), String>;
    /// Whether the webview asset protocol may currently read `path`.
    fn asset_file_allowed(&self, path: &Path) -> bool;
    /// Run `f` against the managed [`crate::AppState`] if it is registered yet.
    /// Returns false when state is not available (before setup completes).
    /// Prefer the [`with_app_state`] helper, which returns `f`'s result.
    fn visit_app_state(&self, f: &mut dyn FnMut(&crate::AppState)) -> bool;
}

/// Access the application state through a context without naming Tauri.
pub fn with_app_state<R>(ctx: &dyn AppContext, f: impl FnOnce(&crate::AppState) -> R) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    ctx.visit_app_state(&mut |state| {
        if let Some(f) = f.take() {
            out = Some(f(state));
        }
    });
    out
}

/// `EventSink` backed by a Tauri `AppHandle`.
#[derive(Clone)]
pub struct TauriEventSink {
    app: tauri::AppHandle,
}

impl TauriEventSink {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl EventSink for TauriEventSink {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }

    fn try_emit_json(&self, event: &str, payload: serde_json::Value) -> Result<(), String> {
        self.app.emit(event, payload).map_err(|e| e.to_string())
    }
}

/// `AppContext` backed by a Tauri `AppHandle`.
#[derive(Clone)]
pub struct TauriAppContext {
    app: tauri::AppHandle,
    events: Arc<dyn EventSink>,
}

impl TauriAppContext {
    pub fn new(app: tauri::AppHandle) -> Self {
        let events: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.clone()));
        Self { app, events }
    }
}

impl AppContext for TauriAppContext {
    fn events(&self) -> Arc<dyn EventSink> {
        self.events.clone()
    }

    fn app_data_dir(&self) -> Result<PathBuf, String> {
        self.app.path().app_data_dir().map_err(|e| e.to_string())
    }

    fn restart(&self) {
        self.app.restart();
    }

    fn allow_asset_file(&self, path: &Path) -> Result<(), String> {
        self.app
            .asset_protocol_scope()
            .allow_file(path)
            .map_err(|e| e.to_string())
    }

    fn asset_file_allowed(&self, path: &Path) -> bool {
        self.app.asset_protocol_scope().is_allowed(path)
    }

    fn visit_app_state(&self, f: &mut dyn FnMut(&crate::AppState)) -> bool {
        match self.app.try_state::<crate::AppState>() {
            Some(state) => {
                f(&state);
                true
            }
            None => false,
        }
    }
}

/// Main-window and webview work that services must not do through `AppHandle`.
///
/// Webkit-specific code (`main_ui_capture`, `artwork_resource_probe`) stays
/// Tauri/webkit-side behind this trait; `browser_bridge`, `managed_provider_session`,
/// `mpris`, `system_media` and `shutdown_signal` need `WebviewWindow`/`emit_to`/exit
/// and remain Tauri-side for now.
#[async_trait::async_trait]
pub trait WindowHost: Send + Sync + 'static {
    /// Whether the fixed "main" window currently exists.
    fn main_window_available(&self) -> bool;
    fn main_window_is_maximized(&self) -> Result<bool, String>;
    /// Inner size in logical pixels as `{"width","height"}`.
    fn main_window_logical_size(&self) -> Result<serde_json::Value, String>;
    fn set_main_window_logical_size(&self, width: f64, height: f64) -> Result<(), String>;
    fn set_main_window_maximized(&self, maximized: bool) -> Result<(), String>;
    async fn capture_main_ui(&self) -> Result<serde_json::Value, String>;
    async fn start_artwork_probe(
        &self,
        path: Option<PathBuf>,
    ) -> crate::artwork_resource_probe::Observation;
}

/// `WindowHost` backed by a Tauri `AppHandle`.
pub struct TauriWindowHost {
    app: tauri::AppHandle,
}

impl TauriWindowHost {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }

    fn main(&self) -> Result<tauri::WebviewWindow, String> {
        self.app
            .get_webview_window("main")
            .ok_or_else(|| "Main application window is unavailable".to_owned())
    }
}

#[async_trait::async_trait]
impl WindowHost for TauriWindowHost {
    fn main_window_available(&self) -> bool {
        self.app.get_webview_window("main").is_some()
    }

    fn main_window_is_maximized(&self) -> Result<bool, String> {
        self.main()?.is_maximized().map_err(|e| e.to_string())
    }

    fn main_window_logical_size(&self) -> Result<serde_json::Value, String> {
        let window = self.main()?;
        let scale_factor = window.scale_factor().map_err(|e| e.to_string())?;
        let size = window.inner_size().map_err(|e| e.to_string())?;
        Ok(crate::automation::logical_size_value(size, scale_factor))
    }

    fn set_main_window_logical_size(&self, width: f64, height: f64) -> Result<(), String> {
        self.main()?
            .set_size(tauri::LogicalSize::new(width, height))
            .map_err(|e| e.to_string())
    }

    fn set_main_window_maximized(&self, maximized: bool) -> Result<(), String> {
        let window = self.main()?;
        if maximized {
            window.maximize()
        } else {
            window.unmaximize()
        }
        .map_err(|e| e.to_string())
    }

    async fn capture_main_ui(&self) -> Result<serde_json::Value, String> {
        crate::main_ui_capture::capture(&self.app).await
    }

    async fn start_artwork_probe(
        &self,
        path: Option<PathBuf>,
    ) -> crate::artwork_resource_probe::Observation {
        crate::artwork_resource_probe::start(&self.app, path).await
    }
}

/// Headless host: no window exists.
pub struct HeadlessWindowHost;

#[async_trait::async_trait]
impl WindowHost for HeadlessWindowHost {
    fn main_window_available(&self) -> bool {
        false
    }
    fn main_window_is_maximized(&self) -> Result<bool, String> {
        Err("Main application window is unavailable".into())
    }
    fn main_window_logical_size(&self) -> Result<serde_json::Value, String> {
        Err("Main application window is unavailable".into())
    }
    fn set_main_window_logical_size(&self, _: f64, _: f64) -> Result<(), String> {
        Err("Main application window is unavailable".into())
    }
    fn set_main_window_maximized(&self, _: bool) -> Result<(), String> {
        Err("Main application window is unavailable".into())
    }
    async fn capture_main_ui(&self) -> Result<serde_json::Value, String> {
        Err("App-owned UI capture requires a desktop window".into())
    }
    async fn start_artwork_probe(
        &self,
        _path: Option<PathBuf>,
    ) -> crate::artwork_resource_probe::Observation {
        crate::artwork_resource_probe::Observation::unsupported()
    }
}

/// Test sink that records every emitted event in order.
#[cfg(test)]
#[derive(Default)]
pub struct RecordingEventSink {
    events: Mutex<Vec<(String, serde_json::Value)>>,
}

#[cfg(test)]
impl RecordingEventSink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn events(&self) -> Vec<(String, serde_json::Value)> {
        self.events.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl EventSink for RecordingEventSink {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        self.events
            .lock()
            .unwrap()
            .push((event.to_owned(), payload));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct NoStateContext;
    impl AppContext for NoStateContext {
        fn events(&self) -> Arc<dyn EventSink> {
            RecordingEventSink::new()
        }
        fn app_data_dir(&self) -> Result<PathBuf, String> {
            Ok(PathBuf::from("/tmp/x"))
        }
        fn restart(&self) {}
        fn allow_asset_file(&self, _: &Path) -> Result<(), String> {
            Ok(())
        }
        fn asset_file_allowed(&self, _: &Path) -> bool {
            false
        }
        fn visit_app_state(&self, _: &mut dyn FnMut(&crate::AppState)) -> bool {
            false
        }
    }

    #[test]
    fn with_app_state_is_none_when_state_unavailable() {
        assert!(with_app_state(&NoStateContext, |_| 1).is_none());
    }

    #[test]
    fn recording_sink_keeps_order_and_typed_emit_serializes() {
        let sink = RecordingEventSink::new();
        sink.emit_json("a", json!({"x": 1}));
        emit(sink.as_ref(), "b", &vec![1, 2]);
        assert_eq!(
            sink.events(),
            vec![
                ("a".to_owned(), json!({"x": 1})),
                ("b".to_owned(), json!([1, 2]))
            ]
        );
    }

    #[test]
    fn playback_events_pass_payload_through_unchanged() {
        let sink = RecordingEventSink::new();
        let position = json!({"generation":1,"revision":2,"position":3.5,"duration":200.0,"buffering":false,"chapter":null});
        sink.emit_json("native-playback-position", position.clone());
        let state = json!({"engine":"native","status":"playing"});
        assert!(sink
            .try_emit_json("native-playback-state", state.clone())
            .is_ok());
        sink.emit_json("stream-analysis-updated", json!({"id":"r"}));
        let events = sink.events();
        assert_eq!(events[0], ("native-playback-position".to_owned(), position));
        assert_eq!(events[1], ("native-playback-state".to_owned(), state));
        assert_eq!(events[2].0, "stream-analysis-updated");
    }
}
