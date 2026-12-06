//! Destination for UI/frontend events, kept free of any UI framework.

use serde::Serialize;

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
