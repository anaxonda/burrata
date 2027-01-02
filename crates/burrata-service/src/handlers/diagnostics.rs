//! Playback diagnostics, failure explanation, recent failures and YouTube
//! support tools. The diagnostics buffer and failure log are process-wide
//! stores that already live in the lower crates; YouTube support is reached
//! through [`YouTubeSupportHost`](crate::YouTubeSupportHost).
use crate::{
    args::{require_no_arguments, usize_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx, YouTubeSupportHost,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "list_recent_failures",
    "get_playback_diagnostics_status",
    "get_playback_diagnostics_report",
    "explain_playback_failure",
    "clear_playback_diagnostics",
    "get_youtube_support_status",
    "check_youtube_support_update",
    "update_youtube_support",
];

fn youtube_support(ctx: &ServiceCtx) -> Result<Arc<dyn YouTubeSupportHost>, CommandError> {
    ctx.youtube_support
        .clone()
        .ok_or_else(|| CommandError::failed("YouTube support is not initialized"))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_recent_failures" => {
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(25);
                burrata_engine::failure_log::list(limit)
            }
            "get_playback_diagnostics_status" => {
                let mut status = burrata_providers::playback_diagnostics::status();
                status.analysis_cache = ctx.store.analysis_cache_usage().ok();
                json!(status)
            }
            "get_playback_diagnostics_report" => {
                let mut report = playback_diagnostics_report(
                    &a,
                    burrata_providers::playback_diagnostics::export,
                )?;
                if let Some(frontend) = ctx.playback_frontend.as_deref() {
                    let snapshot = frontend.playback_snapshot_page(0, 1);
                    let saved = &snapshot["diagnostics"]["savedQueue"];
                    if !saved.is_null() {
                        report["savedQueue"] = saved.clone();
                    }
                }
                report
            }
            "explain_playback_failure" => {
                let selector = playback_failure_selector(&a)?;
                let frontend = ctx.playback_frontend.as_deref().ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::Unsupported,
                        "Playback control is unavailable on this host",
                    )
                })?;
                let snapshot = frontend.playback_snapshot_page(0, 1);
                explain_playback_failure(
                    selector,
                    &snapshot,
                    burrata_providers::playback_diagnostics::export(),
                )
            }
            "clear_playback_diagnostics" => json!(burrata_providers::playback_diagnostics::clear()),
            "get_youtube_support_status" => {
                require_no_arguments(&a, name)?;
                youtube_support(ctx)?
                    .status()
                    .await
                    .map_err(CommandError::failed)?
            }
            "check_youtube_support_update" => {
                let host = youtube_support(ctx)?;
                let channel = match a
                    .get("channel")
                    .and_then(Value::as_str)
                    .unwrap_or("recommended")
                {
                    channel @ ("recommended" | "stable" | "nightly") => channel,
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "channel must be recommended, stable or nightly",
                        ))
                    }
                };
                host.check_update(channel)
                    .await
                    .map_err(CommandError::failed)?
            }
            "update_youtube_support" => {
                // Same guards as the Settings -> Troubleshooting update button.
                let host = youtube_support(ctx)?;
                super::youtube_support::refuse_while_downloading(ctx)?;
                let channel = a
                    .get("channel")
                    .and_then(Value::as_str)
                    .unwrap_or("recommended");
                let managed = burrata_providers::acquisition::uses_managed_ytdlp(
                    &ctx.store
                        .settings()
                        .map_err(CommandError::failed)?
                        .yt_dlp_path,
                );
                if crate::support::dry_run_requested(&a)? {
                    if !matches!(channel, "recommended" | "stable" | "nightly") {
                        return Err(CommandError::invalid_argument(
                            "channel must be recommended, stable or nightly",
                        ));
                    }
                    if channel != "recommended" && !managed {
                        return Err(CommandError::failed(
                            "Burrata uses an externally managed yt-dlp executable",
                        ));
                    }
                    // What the update would install: the channel's newest release.
                    let check = host
                        .check_update(channel)
                        .await
                        .map_err(CommandError::failed)?;
                    return Ok(crate::support::planned_change(
                        "update_youtube_support",
                        json!({"channel": channel, "check": check}),
                    ));
                }
                // The app's progress id: each download step is sent to its listeners as an event.
                let operation_id = a
                    .get("operationId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let events = ctx.events.clone();
                let report = move |progress: Value| {
                    if let Some(id) = &operation_id {
                        let _ = burrata_core::event_sink::try_emit(
                            events.as_ref(),
                            "youtube-support-update-progress",
                            json!({"operationId": id, "progress": progress}),
                        );
                    }
                };
                let status = match channel {
                    "recommended" => host.update_with_progress(channel, &report).await,
                    "stable" | "nightly" if !managed => {
                        Err("Burrata uses an externally managed yt-dlp executable".into())
                    }
                    "stable" | "nightly" => host.update_with_progress(channel, &report).await,
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "channel must be recommended, stable or nightly",
                        ))
                    }
                }
                .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("youtube-support-changed", ());
                let mut status = status;
                if !ctx.caller.shows_host_paths() {
                    super::library_files::strip_host_paths(&mut status);
                }
                status
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result)
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlaybackDiagnosticsPage {
    operation_id: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    #[serde(default)]
    include_details: bool,
}

fn playback_diagnostics_report(
    arguments: &Value,
    load: impl FnOnce() -> burrata_providers::playback_diagnostics::PlaybackDiagnosticsExport,
) -> Result<Value, CommandError> {
    let object = arguments.as_object().ok_or_else(|| {
        CommandError::invalid_argument("Playback diagnostics arguments must be an object")
    })?;
    if object.is_empty() {
        return Ok(json!(load()));
    }
    let page: PlaybackDiagnosticsPage = serde_json::from_value(arguments.clone())
        .map_err(|_| CommandError::invalid_argument("Invalid playback diagnostics arguments"))?;
    let limit = page.limit.unwrap_or(25);
    let offset = page.offset.unwrap_or(0);
    let operation = page.operation_id.as_deref();
    if !(1..=100).contains(&limit)
        || offset > burrata_providers::playback_diagnostics::MAX_EVENTS
        || operation.is_some_and(|id| {
            id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    {
        return Err(CommandError::invalid_argument(
            "Playback diagnostics filters are out of bounds",
        ));
    }

    let mut report = load();
    if let Some(id) = operation {
        report.events.retain(|event| {
            event.native_operation_id.as_deref() == Some(id)
                || event.native_seek_operation_id.as_deref() == Some(id)
                || event.resolution_id == id
        });
        report.native_playback.retain(|event| {
            ["operationId", "seekOperationId"]
                .iter()
                .any(|field| event.playback[*field].as_str() == Some(id))
        });
    }
    let event_total = report.events.len();
    let native_total = report.native_playback.len();
    // Offsets are counted from the newest event. Rows within a page remain
    // chronological, as in the full report.
    let range = |total: usize| {
        let end = total.saturating_sub(offset);
        end.saturating_sub(limit)..end
    };
    let mut events: Vec<_> = report.events.drain(range(event_total)).collect();
    if !page.include_details {
        for event in &mut events {
            event.details.clear();
        }
    }
    let native_playback: Vec<_> = report.native_playback.drain(range(native_total)).collect();
    let next = offset + limit;
    Ok(json!({
        "schemaVersion":report.schema_version, "status":report.status,
        "events":events, "nativePlayback":native_playback, "nativeCoverage":report.native_coverage,
        "page":{"eventTotal":event_total,"nativeTotal":native_total,"limit":limit,"offset":offset,
            "nextOffset":(next < event_total.max(native_total)).then_some(next)}
    }))
}

enum PlaybackFailureSelector<'a> {
    Operation(&'a str),
    HistoryEntry(&'a str),
}

fn playback_failure_selector(
    arguments: &Value,
) -> Result<PlaybackFailureSelector<'_>, CommandError> {
    let object = arguments
        .as_object()
        .filter(|object| object.len() == 1)
        .ok_or_else(|| {
            CommandError::invalid_argument("Provide exactly one operationId or historyEntryId")
        })?;
    let (key, value) = object.iter().next().unwrap();
    // Operation IDs may be `preparation:<kind>:<uuid>`; history entry IDs never contain ':'.
    let allow_colon = key == "operationId";
    let id = value
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric()
                        || matches!(byte, b'-' | b'_')
                        || (allow_colon && byte == b':')
                })
        })
        .ok_or_else(|| CommandError::invalid_argument("Invalid playback failure identifier"))?;
    match key.as_str() {
        "operationId" => Ok(PlaybackFailureSelector::Operation(id)),
        "historyEntryId" => Ok(PlaybackFailureSelector::HistoryEntry(id)),
        _ => Err(CommandError::invalid_argument(
            "Provide exactly one operationId or historyEntryId",
        )),
    }
}

fn explain_playback_failure(
    selector: PlaybackFailureSelector<'_>,
    snapshot: &Value,
    report: burrata_providers::playback_diagnostics::PlaybackDiagnosticsExport,
) -> Value {
    let recent = snapshot["diagnostics"]["recentTrackFailures"]
        .as_array()
        .into_iter()
        .flatten();
    let (operation, history_id, historical) = match selector {
        PlaybackFailureSelector::Operation(id) => (
            Some(id),
            None,
            recent.rev().find(|event| event["operationId"] == id),
        ),
        PlaybackFailureSelector::HistoryEntry(id) => {
            // Queue failure history and native diagnostics carry exact occurrence
            // IDs. A saved successful play's session ID has no such mapping.
            let row = recent.rev().find(|row| row["entryId"] == id);
            let operation = row.and_then(|row| row["operationId"].as_str()).or_else(|| {
                report
                    .native_playback
                    .iter()
                    .rev()
                    .find(|event| {
                        event.playback["entryId"] == id && event.playback["status"] == "failed"
                    })
                    .and_then(|event| event.playback["operationId"].as_str())
            });
            (operation, Some(id), row)
        }
    };
    let Some(operation) = operation else {
        return json!({"historyEntryId":history_id,"status":"evidence_unavailable",
            "suggestedAction":"Use the exact operation ID from recorded playback diagnostics."});
    };
    let snapshot_owned = ["operationId", "seekOperationId"]
        .iter()
        .any(|key| snapshot["diagnostics"][key].as_str() == Some(operation));
    let native = report
        .native_playback
        .iter()
        .rev()
        .find(|event| {
            ["operationId", "seekOperationId"]
                .iter()
                .any(|key| event.playback[key].as_str() == Some(operation))
        })
        .map(|event| &event.playback);
    let events = report
        .events
        .iter()
        .filter(|event| {
            event.native_operation_id.as_deref() == Some(operation)
                || event.native_seek_operation_id.as_deref() == Some(operation)
                || event.resolution_id == operation
        })
        .collect::<Vec<_>>();
    let end = events
        .iter()
        .rev()
        .find(|event| event.phase == "resolution_end");
    let current_failure = (snapshot_owned && snapshot["status"] == "failed").then_some(snapshot);
    let retained_failure = native.filter(|value| value["status"] == "failed");
    let raw_message = current_failure
        .and_then(|state| {
            let failure = &state["diagnostics"]["lastSourceFailure"];
            failure["terminalMessage"]
                .as_str()
                .or_else(|| failure["reason"].as_str())
                .or_else(|| state["playerMessage"].as_str())
        })
        .or_else(|| historical.and_then(|row| row["reason"].as_str()))
        .or_else(|| end.and_then(|event| event.details.get("terminalDetail")?.as_str()));
    let terminal = current_failure
        .and_then(|state| state["failure"]["category"].as_str())
        .or_else(|| {
            retained_failure.and_then(|state| state["lastSourceFailure"]["category"].as_str())
        })
        .or_else(|| {
            end.filter(|event| event.details.get("ok").and_then(Value::as_bool) == Some(false))
                .and_then(|event| event.details.get("category"))
                .and_then(Value::as_str)
        });
    let category = terminal
        .filter(|code| *code != "unknown" || raw_message.is_none())
        .and_then(|value| {
            serde_json::from_value::<burrata_core::playback_failure::FailureCategory>(json!(value))
                .ok()
        })
        .or_else(|| {
            raw_message.map(|reason| burrata_core::playback_failure::classify(reason).category)
        });
    let mut probes = events
        .iter()
        .rev()
        .filter(|event| {
            matches!(
                event.phase.as_str(),
                "stream_probe_end" | "stream_probe_body_end"
            )
        })
        .take(32)
        .map(|event| {
            let details = &event.details;
            json!({"stage":event.phase, "provider":event.provider, "elapsedMs":event.elapsed_ms,
                "role":details.get("role"), "attempt":details.get("attempt"),
                "durationMs":details.get("durationMs"), "status":details.get("status"),
                "ok":details.get("ok"), "errorClass":details.get("errorClass")})
        })
        .collect::<Vec<_>>();
    probes.reverse();
    let attempts = events.iter().flat_map(|event| {
        let rows = if event.phase == "candidate_gate_evidence_rows" {
            event.details.get("rows").and_then(Value::as_array).map(|rows| rows.iter().map(|row| {
                json!({"stage":"search_gate","provider":event.provider,"elapsedMs":event.elapsed_ms,
                    "accepted":row["accepted"],"gate":row["gate"],
                    "action":row["sharedAction"],"reasons":row["sharedReasons"]})
            }).collect::<Vec<_>>()).unwrap_or_default()
        } else if matches!(event.phase.as_str(), "extract_and_validate_start" | "extract_and_validate_end" | "full_identity_check" | "resolved_recording_assessment" | "audio_fingerprint_verification" | "provider_attempt") {
            vec![json!({"stage":event.phase,"provider":event.provider,"elapsedMs":event.elapsed_ms,
                "unmetProof":event.details.get("unmetProof"),"probeRole":event.details.get("probeRole"),
                "sourceFingerprint":event.details.get("sourceFingerprint"),
                "ok":event.details.get("ok"),"category":event.details.get("category"),
                "attemptPhase":event.details.get("attemptPhase"),"action":event.details.get("sharedAction"),
                "reasons":event.details.get("sharedReasons"),"reason":event.details.get("reason"),"proofKind":event.details.get("proofKind"),
                "fingerprintOutcome":event.details.get("fingerprintOutcome")})]
        } else { Vec::new() };
        rows
    }).collect::<Vec<_>>();
    let preview_rejections = attempts
        .iter()
        .filter(|row| {
            row["stage"] == "search_gate"
                && row["accepted"] == false
                && row["reasons"]
                    .as_array()
                    .is_some_and(|reasons| reasons.iter().any(|reason| reason == "previewTooShort"))
        })
        .count();
    let truncated = attempts.len() > 100;
    let budget = native
        .and_then(|value| value["startupBudgetMs"].as_u64())
        .or_else(|| {
            snapshot_owned
                .then(|| snapshot["diagnostics"]["startupTimeoutSeconds"].as_u64())
                .flatten()
                .and_then(|seconds| seconds.checked_mul(1000))
        });
    let elapsed = native
        .and_then(|value| value["requestElapsedMs"].as_u64())
        .or_else(|| end.map(|event| event.elapsed_ms))
        .or_else(|| events.last().map(|event| event.elapsed_ms));
    let (message, action) = playback_failure_guidance(category);
    json!({"operationId":operation,"historyEntryId":history_id,
        "status":if category.is_some() {"failed"} else if end.and_then(|event| event.details.get("ok")).and_then(Value::as_bool) == Some(true) {"resolved"} else {"evidence_unavailable"},
        "terminalReasonCode":category,"message":raw_message.map(|reason| burrata_engine::failure_text::safe_failure_text(reason, 250)).or(message.map(str::to_owned)),
        "elapsedMs":elapsed,"budgetMs":budget,"suggestedAction":action,
        "ytDlp":{"version":burrata_core::ytdlp_health::active_version(),
            "suspectOutdated":burrata_core::ytdlp_health::suspect_outdated(),
            "needsUpdate":raw_message.is_some_and(burrata_engine::playback::failure_needs_ytdlp_update)},
        "candidatesTried":attempts.into_iter().rev().take(100).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>(),
        "streamProbes":probes,"previewRejections":preview_rejections,
        "candidateEvidenceTruncated":truncated})
}

fn playback_failure_guidance(
    category: Option<burrata_core::playback_failure::FailureCategory>,
) -> (Option<&'static str>, &'static str) {
    use burrata_core::playback_failure::FailureCategory::*;
    let (message, action) = match category {
        Some(Timeout) => (
            "Playback exceeded its time budget.",
            "Retry or choose another source.",
        ),
        Some(RecordingIdentityMismatch | NoMatch) => (
            "No matching recording was verified.",
            "Choose a source for the requested recording and version.",
        ),
        Some(SourcePrivate | SourceAccess) => (
            "The source denied access.",
            "Check the provider sign-in or choose another source.",
        ),
        Some(SourceDeleted | SourceUnavailable | UnsupportedAudio) => (
            "The source could not supply playable audio.",
            "Choose another source.",
        ),
        Some(Network | RateLimited) => (
            "The provider request failed.",
            "Check the connection and retry.",
        ),
        Some(Storage) => (
            "A local storage operation failed.",
            "Check the file, free space and permissions.",
        ),
        Some(Output) => (
            "The audio output could not start or continue.",
            "Check the selected audio output and retry.",
        ),
        Some(Parser) => (
            "The audio helper could not read the source.",
            "Check the installed playback helper.",
        ),
        Some(Cancelled) => (
            "Playback was cancelled.",
            "Start playback again if intended.",
        ),
        Some(Unknown) => (
            "Playback failed without a classified reason.",
            "Inspect the recorded diagnostic details.",
        ),
        None => {
            return (
                None,
                "Use a recorded failed operation ID for a terminal explanation.",
            )
        }
    };
    (Some(message), action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_diagnostics_pages_filter_exact_operation_ids_and_keep_full_exports() {
        let fixture = || {
            serde_json::from_value(json!({
                "schemaVersion":1,
                "status":{"enabled":true,"eventCount":3,"maxEvents":2000,"droppedEvents":0},
                "events":[
                    {"resolutionId":"resolution-a","nativeOperationId":"play-a","atUnixMs":1,"elapsedMs":10,
                        "phase":"resolution_start","provider":"youtube","details":{"eligible":1}},
                    {"resolutionId":"resolution-b","nativeOperationId":"play-b","atUnixMs":2,"elapsedMs":20,
                        "phase":"resolution_start","provider":"youtube","details":{}},
                    {"resolutionId":"resolution-a","nativeSeekOperationId":"play-a","atUnixMs":3,"elapsedMs":30,
                        "phase":"decoder_end","provider":"youtube","details":{"durationMs":30}}
                ],
                "nativePlayback":[
                    {"sequence":1,"atUnixMs":1,"elapsedMs":1,"moment":"snapshot","playback":{"operationId":"play-b"}},
                    {"sequence":2,"atUnixMs":3,"elapsedMs":3,"moment":"snapshot","playback":{"seekOperationId":"play-a"}}
                ]
            }))
            .unwrap()
        };
        let full = playback_diagnostics_report(&json!({}), fixture).unwrap();
        assert_eq!(full["events"].as_array().unwrap().len(), 3);
        assert_eq!(full["events"][0]["details"]["eligible"], 1);
        assert!(full.get("page").is_none());

        let recent =
            playback_diagnostics_report(&json!({"operationId":"play-a","limit":1}), fixture)
                .unwrap();
        assert_eq!(recent["events"][0]["phase"], "decoder_end");
        assert_eq!(recent["events"][0]["details"], json!({}));
        assert_eq!(recent["nativePlayback"][0]["sequence"], 2);
        assert_eq!(recent["page"]["nextOffset"], 1);
        assert_eq!(recent["page"]["eventTotal"], 2);

        let older = playback_diagnostics_report(
            &json!({"operationId":"play-a","limit":1,"offset":1,"includeDetails":true}),
            fixture,
        )
        .unwrap();
        assert_eq!(older["events"][0]["details"]["eligible"], 1);
        assert_eq!(older["nativePlayback"], json!([]));
        assert!(older["page"]["nextOffset"].is_null());
        for input in [
            json!({"limit":101}),
            json!({"offset":2001}),
            json!({"operationId":"play a"}),
            json!({"unknown":true}),
            json!([]),
        ] {
            assert!(playback_diagnostics_report(&input, || panic!(
                "invalid inputs must not read the buffer"
            ))
            .is_err());
        }
    }

    #[test]
    fn operation_explanation_preserves_bounded_probe_and_proof_evidence() {
        use burrata_providers::playback_diagnostics::sanitize_details;
        let event = |phase: &str, details: Value| {
            json!({
                "resolutionId":"fixture","nativeOperationId":"play-a","atUnixMs":1,
                "elapsedMs":42,"phase":phase,"provider":"youtube","details":sanitize_details(details)
            })
        };
        let mixed = "YouTube recording unconfirmed. Missing fresh verified artist channel. SoundCloud audio is DRM protected.";
        for (category, message) in [
            ("timeout", "Audio stream tail check timed out"),
            ("unsupported_audio", mixed),
            (
                "recording_identity_mismatch",
                burrata_core::playback_failure::ONLY_PREVIEW,
            ),
        ] {
            let mut events = vec![
                event(
                    "stream_probe_end",
                    json!({"role":"tail","durationMs":6000,
                "attempt":1,"ok":false,"errorClass":"timeout","url":"https://example.invalid/private",
                "headers":{"private":"private"}})
                );
                40
            ];
            events.push(event("candidate_gate_evidence_rows",json!({"rows":[{
                "accepted":false,"sharedReasons":["titleAgrees","artistAgrees","previewTooShort"]
            }]})));
            events.push(event(
                "full_identity_check",
                json!({"ok":false,"proofKind":"none",
                "unmetProof":["fresh verified artist channel","private"]}),
            ));
            events.push(event(
                "resolution_end",
                json!({"ok":false,"category":category,"terminalDetail":message}),
            ));
            let report = serde_json::from_value(json!({"schemaVersion":1,
                "status":{"enabled":true,"eventCount":43,"maxEvents":2000,"droppedEvents":0},
                "events":events,"nativePlayback":[]}))
            .unwrap();
            let result = explain_playback_failure(
                PlaybackFailureSelector::Operation("play-a"),
                &json!({}),
                report,
            );
            assert_eq!(result["terminalReasonCode"], category);
            assert_eq!(result["message"], message);
            assert_eq!(result["previewRejections"], 1);
            assert_eq!(result["streamProbes"].as_array().unwrap().len(), 32);
            assert_eq!(result["streamProbes"][0]["role"], "tail");
            assert_eq!(result["streamProbes"][0]["errorClass"], "timeout");
            assert_eq!(
                result["candidatesTried"][1]["unmetProof"],
                json!(["fresh verified artist channel"])
            );
            assert!(!result.to_string().contains("private"));
        }
        assert!(sanitize_details(
            json!({"terminalDetail":"YouTube recording unconfirmed. Missing private."})
        )
        .is_empty());
    }

    #[test]
    fn failure_explanation_binds_exact_owners_and_uses_only_diagnostic_evidence() {
        let fixture = || {
            serde_json::from_value(json!({
            "schemaVersion":1,"status":{"enabled":true,"eventCount":4,"maxEvents":2000,"droppedEvents":0},
            "events":[
                {"resolutionId":"r","nativeOperationId":"old","atUnixMs":1,"elapsedMs":1,"phase":"extract_and_validate_start","provider":"youtube","details":{"sourceFingerprint":"other-operation"}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":2,"elapsedMs":30,"phase":"candidate_gate_evidence_rows","provider":"youtube","details":{"rows":[{"accepted":false,"gate":"rejected","sharedAction":"reject","sharedReasons":["titleConflict"],"sourcePageUrl":"https://www.youtube.com/watch?v=abcdefghijk","path":"/home/private/track"}]}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":3,"elapsedMs":40,"phase":"resolved_recording_assessment","provider":"youtube","details":{"sharedAction":"reject","sharedReasons":["artistConflict"]}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":4,"elapsedMs":45,"phase":"resolution_end","provider":"youtube","details":{"ok":false,"category":"recording_identity_mismatch"}}
            ],
            "nativePlayback":[{"sequence":1,"atUnixMs":4,"elapsedMs":46,"moment":"snapshot","playback":{"operationId":"play-a","entryId":"failed-entry","status":"failed","startupBudgetMs":20000,"requestElapsedMs":45}}]
        })).unwrap()
        };
        let current = json!({"status":"failed","diagnostics":{"operationId":"new-operation",
            "lastSourceFailure":{"reason":"wrong owner"},"recentTrackFailures":[{"entryId":"failed-entry",
                "operationId":"play-a","reason":"Could not verify recording at /home/private/audio"}]}});
        let by_operation = explain_playback_failure(
            PlaybackFailureSelector::Operation("play-a"),
            &current,
            fixture(),
        );
        let by_history = explain_playback_failure(
            PlaybackFailureSelector::HistoryEntry("failed-entry"),
            &current,
            fixture(),
        );
        assert_eq!(
            by_operation["terminalReasonCode"],
            "recording_identity_mismatch"
        );
        assert_eq!(by_history["operationId"], "play-a");
        assert_eq!(by_history["budgetMs"], 20000);
        assert_eq!(by_history["elapsedMs"], 45);
        assert_eq!(
            by_history["candidatesTried"][0]["reasons"],
            json!(["titleConflict"])
        );
        assert_eq!(
            by_history["candidatesTried"][1]["reasons"],
            json!(["artistConflict"])
        );
        assert!(!by_history.to_string().contains("private"));
        assert!(!by_history.to_string().contains("wrong owner"));
        assert!(!by_history.to_string().contains("other-operation"));
        assert_eq!(
            explain_playback_failure(
                PlaybackFailureSelector::HistoryEntry("unbound"),
                &current,
                fixture()
            )["status"],
            "evidence_unavailable"
        );
        for invalid in [
            json!({}),
            json!({"operationId":"a","historyEntryId":"b"}),
            json!({"operationId":"/private"}),
        ] {
            assert!(playback_failure_selector(&invalid).is_err());
        }
        assert!(matches!(
            playback_failure_selector(
                &json!({"operationId":"preparation:search-result:123e4567-e89b-42d3-a456-426614174000"})
            ),
            Ok(PlaybackFailureSelector::Operation(_))
        ));
        assert!(playback_failure_selector(&json!({"historyEntryId":"a:b"})).is_err());
    }
}
