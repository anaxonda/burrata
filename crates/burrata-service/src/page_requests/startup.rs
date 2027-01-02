//! The window's startup timings, as its first "ready" report gives them.
use super::*;

/// Accept only a flat map of short ASCII step names to bounded millisecond values.
pub fn sanitize_startup_timings(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let mut safe = serde_json::Map::new();
    for (key, value) in object.iter().take(64) {
        let valid_key = !key.is_empty()
            && key.len() <= 64
            && key.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':')
            });
        let Some(ms) = value.as_f64() else { continue };
        if valid_key && ms.is_finite() && (0.0..=3_600_000.0).contains(&ms) {
            safe.insert(key.clone(), json!(ms.round()));
        }
    }
    (!safe.is_empty()).then_some(Value::Object(safe))
}

/// Keep only the first startup report of this process. `time_origin_ms` is the
/// WebView's `performance.timeOrigin`, compared with `created_epoch_ms`.
pub fn record_startup_timings(
    saved: &Mutex<Option<Value>>,
    created_epoch_ms: f64,
    timings: Option<&Value>,
    time_origin_ms: Option<f64>,
) {
    let Some(mut timings) = timings.and_then(sanitize_startup_timings) else {
        return;
    };
    if let (Some(origin), Some(object)) = (time_origin_ms, timings.as_object_mut()) {
        if origin.is_finite() && created_epoch_ms > 0.0 {
            let offset = (origin - created_epoch_ms).round();
            if offset.abs() < 600_000.0 {
                object.insert("webview.originAfterAutomationMs".into(), json!(offset));
            }
        }
    }
    if let Ok(mut current) = saved.lock() {
        if current.is_none() {
            *current = Some(timings);
        }
    }
}

pub fn record_startup_library_page(saved: &Mutex<Option<Value>>, elapsed_ms: Option<f64>) {
    let Some(ms) = elapsed_ms.filter(|value| (0.0..=3_600_000.0).contains(value)) else {
        return;
    };
    if let Ok(mut timings) = saved.lock() {
        if let Some(Value::Object(timings)) = timings.as_mut() {
            timings
                .entry("library.firstPage")
                .or_insert(json!(ms.round()));
        }
    }
}
