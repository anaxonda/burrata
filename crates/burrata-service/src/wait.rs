//! `wait_for`: block until playback reaches a state, a queued-playback
//! operation or download job finishes, or analysis goes idle (bounded by
//! `timeoutMs`, at most 60 s).
//!
//! The matching loop and request parsing are shared by the desktop app and
//! the daemon. The desktop app observes its own (webview-aware) playback state
//! and polls; the daemon observes the native engine, the store and the
//! playback frontend ([`observe`]) and additionally wakes early on any
//! [`EventBus`] event, so a state change is seen without waiting for the next
//! poll.
use crate::{events::Subscription, CommandError, ServiceCtx};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

pub const MAX_TIMEOUT_MS: u64 = 60_000;
/// Fallback poll interval (an event wakes the daemon's loop earlier).
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WaitCondition {
    PlaybackState { state: WaitPlaybackState },
    OperationTerminal { operation_id: Uuid },
    DownloadJob { job_id: Uuid },
    AnalysisIdle {},
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitPlaybackState {
    Playing,
    Paused,
    Stopped,
}

impl WaitPlaybackState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitRequest {
    pub condition: WaitCondition,
    pub timeout_ms: u64,
}

pub fn parse_wait_request(arguments: Value) -> Result<WaitRequest, CommandError> {
    let request: WaitRequest = serde_json::from_value(arguments)
        .map_err(|_| CommandError::invalid_argument("Invalid wait condition or timeoutMs"))?;
    if request.timeout_ms > MAX_TIMEOUT_MS {
        return Err(CommandError::invalid_argument(
            "timeoutMs must be at most 60000",
        ));
    }
    Ok(request)
}

pub fn observed_playback_state(snapshot: &Value) -> &str {
    match snapshot["status"].as_str() {
        Some("idle")
            if snapshot["playerMessage"].as_str().is_some_and(|message| {
                message
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case("stopped")
            }) =>
        {
            "stopped"
        }
        Some(
            "idle" | "resolving" | "playing" | "paused" | "stopped" | "buffering" | "ended"
            | "failed",
        ) => snapshot["status"].as_str().unwrap(),
        _ => "unknown",
    }
}

/// Observe until `observe` reports a match or the deadline passes. `wake`
/// (an event subscription) cuts the wait between polls short.
pub async fn wait_for_observation(
    timeout_ms: u64,
    mut wake: Option<Subscription>,
    mut observe: impl FnMut() -> Result<(Value, bool), CommandError>,
) -> Result<Value, CommandError> {
    let started = tokio::time::Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);
    loop {
        let (state, matched) = observe()?;
        let now = tokio::time::Instant::now();
        if matched || now >= deadline {
            return Ok(json!({"matched":matched,"timedOut":!matched,"state":state,
                "elapsedMs":now.duration_since(started).as_millis() as u64}));
        }
        let next_poll = deadline.min(now + POLL_INTERVAL);
        match wake.as_mut() {
            Some(events) => {
                let delivered = tokio::select! {
                    _ = tokio::time::sleep_until(next_poll) => true,
                    message = events.next() => message.is_some(),
                };
                if !delivered {
                    // The bus is gone: fall back to plain polling.
                    wake = None;
                }
            }
            None => tokio::time::sleep_until(next_poll).await,
        }
    }
}

/// One observation against the service context (the daemon's variant).
pub fn observe(ctx: &ServiceCtx, condition: &WaitCondition) -> Result<(Value, bool), CommandError> {
    match condition {
        WaitCondition::PlaybackState { state } => {
            let snapshot = ctx
                .playback
                .as_ref()
                .map(|playback| playback.snapshot_page(0, 1))
                .unwrap_or_else(|| json!({"status":"idle"}));
            let observed = observed_playback_state(&snapshot);
            Ok((json!({"status": observed}), observed == state.as_str()))
        }
        WaitCondition::OperationTerminal { operation_id } => {
            let id = operation_id.to_string();
            let status = ctx
                .playback_frontend
                .as_ref()
                .map(|frontend| frontend.queued_playback_status(&id))
                .and_then(|row| row["status"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown_or_expired".into());
            let terminal = matches!(
                status.as_str(),
                "failed" | "exhausted" | "cancelled" | "superseded"
            );
            Ok((json!({"operationId":id,"status":status}), terminal))
        }
        WaitCondition::DownloadJob { job_id } => {
            let id = job_id.to_string();
            let job = ctx
                .store
                .get_job_if_exists(&id)
                .map_err(CommandError::failed)?;
            let status = job
                .as_ref()
                .map(|job| job.state.as_str())
                .unwrap_or("unknown_or_expired");
            Ok((
                json!({"jobId":id,"status":status}),
                job.is_some() && !burrata_store::storage::download_move_job_is_active(status),
            ))
        }
        WaitCondition::AnalysisIdle {} => {
            let active = ctx
                .store
                .with_backup_connection(|connection| {
                    connection
                        .query_row(
                            "SELECT COUNT(DISTINCT asset_id) FROM asset_analyses WHERE status IN ('queued','running')",
                            [],
                            |row| row.get::<_, u64>(0),
                        )
                        .map_err(|error| error.to_string())
                })
                .map_err(CommandError::failed)?;
            Ok((json!({"activeJobs":active,"idle":active == 0}), active == 0))
        }
    }
}

/// The whole tool for a host that observes through [`observe`].
pub async fn wait_for(
    ctx: &ServiceCtx,
    wake: Option<Subscription>,
    arguments: Value,
) -> Result<Value, CommandError> {
    let request = parse_wait_request(arguments)?;
    wait_for_observation(request.timeout_ms, wake, || {
        observe(ctx, &request.condition)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{EventBus, NameFilter};
    use burrata_core::event_sink::EventSink;

    #[test]
    fn requests_are_validated() {
        let ok = parse_wait_request(
            json!({"condition":{"type":"playbackState","state":"paused"},"timeoutMs":5}),
        )
        .unwrap();
        assert!(matches!(
            ok.condition,
            WaitCondition::PlaybackState {
                state: WaitPlaybackState::Paused
            }
        ));
        for bad in [
            json!({"condition":{"type":"analysisIdle"},"timeoutMs":60001}),
            json!({"condition":{"type":"nope"},"timeoutMs":1}),
            json!({"condition":{"type":"analysisIdle"}}),
            json!({"condition":{"type":"analysisIdle"},"timeoutMs":1,"extra":1}),
        ] {
            assert!(parse_wait_request(bad).is_err());
        }
    }

    #[test]
    fn playback_state_reads_the_stopped_message() {
        assert_eq!(
            observed_playback_state(&json!({"status":"playing"})),
            "playing"
        );
        assert_eq!(
            observed_playback_state(&json!({"status":"idle","playerMessage":"Stopped."})),
            "stopped"
        );
        assert_eq!(
            observed_playback_state(&json!({"status":"weird"})),
            "unknown"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_and_matches_by_polling() {
        let timed_out = wait_for_observation(0, None, || Ok((json!({"status":"idle"}), false)))
            .await
            .unwrap();
        assert_eq!(timed_out["timedOut"], true);
        let mut calls = 0;
        let matched = wait_for_observation(5_000, None, || {
            calls += 1;
            Ok((json!({"calls":calls}), calls == 3))
        })
        .await
        .unwrap();
        assert_eq!(matched["matched"], true);
        assert_eq!(matched["state"]["calls"], 3);
    }

    #[tokio::test]
    async fn an_event_wakes_the_wait_before_the_poll_interval() {
        let bus = EventBus::new(None);
        let subscription = bus.subscribe(None, NameFilter::parse(None));
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = flag.clone();
        let waiter = tokio::spawn(async move {
            wait_for_observation(10_000, Some(subscription), move || {
                let on = observed.load(std::sync::atomic::Ordering::SeqCst);
                Ok((json!({"on":on}), on))
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        bus.emit_json("tick", json!({}));
        let result = waiter.await.unwrap().unwrap();
        assert_eq!(result["matched"], true);
        assert!(result["elapsedMs"].as_u64().unwrap() < 200, "{result}");
    }
}
