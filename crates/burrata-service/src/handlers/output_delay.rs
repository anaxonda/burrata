//! Output delay tools: how long after the engine's reported position the
//! sound reaches the listener, per output device (see
//! `burrata_engine::output_delay`). `get_output_delay` reads the current
//! device (system report + stored measurement and manual adjustment),
//! `set_output_delay` stores them, `measure_output_delay` listens with the
//! microphone during test sweeps or music and returns the result without saving it.
use crate::{args::present, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_engine::output_delay as od;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_output_delay",
    "set_output_delay",
    "measure_output_delay",
];

const DEFAULT_KEY: &str = "default";

fn failed(error: impl ToString) -> CommandError {
    CommandError::failed(error.to_string())
}

async fn device() -> Option<od::OutputDevice> {
    tokio::task::spawn_blocking(od::current_device)
        .await
        .ok()
        .flatten()
}

fn view(key: &str, label: &str, kind: &str, system: Option<f64>, rec: &od::DelayRecord) -> Value {
    json!({
        "deviceKey": key,
        "label": label,
        "kind": kind,
        "systemDelayMs": system,
        "measuredDelayMs": rec.measured_delay_ms,
        "measuredAt": rec.measured_at,
        "measuredMethod": rec.measured_method,
        "manualAdjustMs": rec.manual_adjust_ms,
        "deviceDelayMs": rec.measured_delay_ms.or(system).unwrap_or(0.0),
        "effectiveMs": rec.effective_ms(),
        "source": rec.source(),
    })
}

async fn current_view(ctx: &ServiceCtx, requested: Option<String>) -> Value {
    let found = device().await;
    let (key, label, kind, system) = match &found {
        Some(d) => (d.key.clone(), d.label.clone(), d.kind, d.system_delay_ms),
        None => (
            DEFAULT_KEY.to_owned(),
            "This device".to_owned(),
            "unknown",
            None,
        ),
    };
    // A requested key other than the host's own output (an Android route) has no host-side system report.
    let (label, kind, system) = match &requested {
        Some(k) if *k != key => ("This device".to_owned(), "unknown".to_owned(), None),
        _ => (label, kind.to_owned(), system),
    };
    let key = requested.unwrap_or(key);
    let mut rec = od::load_records(&ctx.store)
        .get(&key)
        .map(od::DelayRecord::from_json)
        .unwrap_or_default();
    rec.system_delay_ms = system;
    view(&key, &label, &kind, system, &rec)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_output_delay" => {
                let key = match a.get("deviceKey").and_then(Value::as_str) {
                    Some(k) if !k.is_empty() && k.len() <= 200 => Some(k.to_owned()),
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "deviceKey must be 1–200 characters",
                        ))
                    }
                    None => None,
                };
                Ok(current_view(ctx, key).await)
            }
            "set_output_delay" => {
                let found = device().await;
                let key = match a.get("deviceKey").and_then(Value::as_str) {
                    Some(k) if !k.is_empty() && k.len() <= 200 => k.to_owned(),
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "deviceKey must be 1–200 characters",
                        ))
                    }
                    None => found
                        .as_ref()
                        .map(|d| d.key.clone())
                        .unwrap_or_else(|| DEFAULT_KEY.to_owned()),
                };
                let mut rec = od::load_records(&ctx.store)
                    .get(&key)
                    .map(od::DelayRecord::from_json)
                    .unwrap_or_default();
                if a.get("reset").and_then(Value::as_bool) == Some(true) {
                    rec = od::DelayRecord::default();
                }
                if let Some(v) = present(&a, "manualAdjustMs") {
                    let ms = v.as_i64().ok_or_else(|| {
                        CommandError::invalid_argument("manualAdjustMs must be an integer")
                    })?;
                    if ms.abs() > od::MANUAL_LIMIT_MS {
                        return Err(CommandError::invalid_argument(
                            "manualAdjustMs must be within ±2000",
                        ));
                    }
                    rec.manual_adjust_ms = ms;
                }
                if let Some(v) = a.get("measuredDelayMs") {
                    if v.is_null() {
                        rec.measured_delay_ms = None;
                        rec.measured_at = None;
                        rec.measured_method = None;
                    } else {
                        let ms = v
                            .as_f64()
                            .filter(|m| (0.0..=4000.0).contains(m))
                            .ok_or_else(|| {
                                CommandError::invalid_argument("measuredDelayMs must be 0–4000")
                            })?;
                        rec.measured_delay_ms = Some(ms.round());
                        let method = a.get("method").and_then(Value::as_str).unwrap_or("mic");
                        if !od::METHODS.contains(&method) {
                            return Err(CommandError::invalid_argument(
                                "method must be mic, tap-beat or tap-clicks",
                            ));
                        }
                        rec.measured_method = Some(method.to_owned());
                        rec.measured_at = Some(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as i64)
                                .unwrap_or(0),
                        );
                    }
                }
                od::save_record(&ctx.store, &key, &rec).map_err(failed)?;
                let _ = ctx.emit_event("output-delay-changed", json!({"deviceKey": key}));
                Ok(current_view(ctx, Some(key)).await)
            }
            "measure_output_delay" => {
                let playback = ctx.playback.as_ref().ok_or_else(|| {
                    CommandError::new(ErrorCode::Unsupported, "Native playback unavailable")
                })?;
                let mut result = playback
                    .measure_output_delay(use_signal(&a)?)
                    .await
                    .map_err(CommandError::failed)?;
                let current = current_view(ctx, None).await;
                result["deviceKey"] = current["deviceKey"].clone();
                result["label"] = current["label"].clone();
                result["systemDelayMs"] = current["systemDelayMs"].clone();
                result["saved"] = json!(false);
                Ok(result)
            }
            _ => Err(CommandError::new(ErrorCode::NotFound, "Unknown tool")),
        }
    })
}

fn use_signal(args: &Value) -> Result<bool, CommandError> {
    match args.get("method").map(Value::as_str) {
        None | Some(Some("signal")) => Ok(true),
        Some(Some("music")) => Ok(false),
        _ => Err(CommandError::invalid_argument(
            "method must be signal or music",
        )),
    }
}

#[test]
fn output_delay_method_defaults_to_test_signal() {
    assert!(use_signal(&json!({})).unwrap());
    assert!(use_signal(&json!({"method":"signal"})).unwrap());
    assert!(!use_signal(&json!({"method":"music"})).unwrap());
    assert!(use_signal(&json!({"method":"other"})).is_err());
}
