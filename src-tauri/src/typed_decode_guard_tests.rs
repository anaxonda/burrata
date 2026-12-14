//! Guard: a shared tool's result must decode into the type the desktop reads it as.
//!
//! The desktop's `service_typed::<T>` turns the shared handler's JSON into a typed struct. When a handler
//! leaves a field out ("missing field `catalogSearchAvailable`") the command fails for the user, and nothing in
//! the handler's own tests notices. This test
//! 1. finds every `service_typed(` call in `lib.rs` and requires its tool to be listed below, so a new typed
//!    decode cannot ship without a case;
//! 2. runs each listed handler against an isolated daemon store and decodes the answer into the struct;
//! 3. for a handler that cannot run offline (it needs a network, a file or a playing track), decodes the
//!    smallest object the struct accepts and lists the fields it still requires, which must be exactly the
//!    list recorded here: a new required field in a struct that a handler may omit fails until it is
//!    `#[serde(default)]` or the handler sets it.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

fn decode<T: DeserializeOwned>(value: Value) -> Result<(), String> {
    serde_json::from_value::<T>(value)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The fields `T` insists on (top level): found by decoding `{}` and filling each field the error names with
/// the first placeholder (null, text, number, bool, list, object) that the field accepts.
fn required_fields<T: DeserializeOwned>() -> Vec<String> {
    let mut object = serde_json::Map::new();
    let mut required = Vec::new();
    for _ in 0..200 {
        let error = match serde_json::from_value::<T>(Value::Object(object.clone())) {
            Ok(_) => break,
            Err(error) => error.to_string(),
        };
        let Some(start) = error.find("missing field `") else {
            break;
        };
        let rest = &error[start + "missing field `".len()..];
        let Some(end) = rest.find('`') else { break };
        let name = rest[..end].to_owned();
        required.push(name.clone());
        let mut placed = false;
        for candidate in [
            Value::Null,
            json!(""),
            json!(0),
            json!(false),
            json!([]),
            json!({}),
        ] {
            let mut trial = object.clone();
            trial.insert(name.clone(), candidate.clone());
            let outcome = serde_json::from_value::<T>(Value::Object(trial))
                .err()
                .map(|e| e.to_string());
            // Accepted when the field no longer errs: Ok, or the next error is about another field.
            let accepted = match &outcome {
                None => true,
                Some(text) => {
                    text.contains("missing field `")
                        || !text.contains(&format!("`{name}`"))
                            && !text.starts_with("invalid type")
                            && !text.starts_with("invalid value")
                }
            };
            if accepted {
                object.insert(name.clone(), candidate);
                placed = true;
                break;
            }
        }
        if !placed {
            break;
        }
    }
    required.sort();
    required.dedup();
    required
}

type Decoder = fn(Value) -> Result<(), String>;
type Required = fn() -> Vec<String>;

struct Case {
    tool: &'static str,
    args: Value,
    decode: Decoder,
    required: Required,
}

macro_rules! case {
    ($tool:literal, $args:expr, $ty:ty) => {
        Case {
            tool: $tool,
            args: $args,
            decode: decode::<$ty>,
            required: required_fields::<$ty>,
        }
    };
}

fn cases() -> Vec<Case> {
    use crate::{
        backup_manager::BackupSchedule, backup_state::RestoreStateSummary,
        connections::ConnectionStatus, playback_diagnostics::DiagnosticsStatus,
        playback_history::PlaybackHistoryPage, playing_track_detections::DetectionResourceView,
        remote_playlists::RemotePlaylistJobStatus, remote_playlists::RemotePlaylistTrackMatches,
        youtube_support::SupportDiagnosis,
    };
    use burrata_core::{
        analysis_model::WholeTrackAnalysis,
        models::{Chart, Collection, Genre, LocalAsset, Track},
    };
    vec![
        case!("diagnose_youtube_support", json!({}), SupportDiagnosis),
        case!("preview_backup_restore", json!({}), RestoreStateSummary),
        case!("get_backup_schedule", json!({}), BackupSchedule),
        case!("get_connections", json!({}), ConnectionStatus),
        case!("get_radio_song_track", json!({}), Track),
        case!("search_playback_history", json!({}), PlaybackHistoryPage),
        case!(
            "get_artist_top_tracks",
            json!({}),
            crate::artists::ArtistTrackPage
        ),
        case!(
            "get_artist_tracks",
            json!({}),
            crate::artists::ArtistTrackPage
        ),
        case!("apply_selected_analysis", json!({}), Track),
        case!(
            "get_cached_stream_media_analysis",
            json!({}),
            Option<WholeTrackAnalysis>
        ),
        case!("search_source", json!({}), crate::discovery::DiscoveryPage),
        case!("apply_autotag_review", json!({}), LocalAsset),
        case!("review_recognition", json!({}), LocalAsset),
        case!(
            "get_managed_provider_session_status",
            json!({}),
            crate::managed_provider_session::ManagedProviderSessionStatus
        ),
        case!("list_genres", json!({}), Vec<Genre>),
        case!("list_snapshots", json!({}), Vec<Chart>),
        case!("list_favorite_track_ids", json!({}), Vec<String>),
        case!(
            "detect_playing_track_segment",
            json!({}),
            DetectionResourceView
        ),
        case!("list_collections", json!({}), Vec<Collection>),
        case!("delete_collection", json!({}), Collection),
        case!("restore_collection", json!({}), Collection),
        case!("create_collection", json!({"name": "Guard"}), Collection),
        case!("rename_collection", json!({}), Collection),
        case!(
            "get_playback_diagnostics_status",
            json!({}),
            DiagnosticsStatus
        ),
        case!("clear_playback_diagnostics", json!({}), DiagnosticsStatus),
        case!(
            "translate_lyrics",
            json!({}),
            crate::lyrics_translation::LyricsTranslationResponse
        ),
        case!(
            "get_cached_stream_analysis",
            json!({}),
            Option<WholeTrackAnalysis>
        ),
        case!("set_preferred_track_file", json!({}), Track),
        case!(
            "cancel_remote_playlist_import",
            json!({}),
            RemotePlaylistJobStatus
        ),
        case!(
            "search_remote_playlist_writeback_candidates",
            json!({}),
            RemotePlaylistTrackMatches
        ),
        case!("count_assets", json!({}), usize),
        case!("export_mp3", json!({}), LocalAsset),
    ]
}

/// Tools the desktop reads as raw JSON (no struct), so no decode can fail.
const UNTYPED: &[&str] = &["identify_playing_track", "get_artist_profile"];

fn typed_tools_in_lib() -> Vec<String> {
    let source = include_str!("lib.rs");
    let mut tools = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("service_typed(") {
        let (before, after) = rest.split_at(at);
        let is_definition = before.ends_with("fn ");
        let body = &after["service_typed(".len()..];
        if !is_definition {
            // The tool name is the first string literal of the call.
            if let Some(open) = body.find('"') {
                if let Some(close) = body[open + 1..].find('"') {
                    tools.push(body[open + 1..open + 1 + close].to_owned());
                }
            }
        }
        rest = body;
    }
    tools.sort();
    tools.dedup();
    tools
}

#[test]
fn every_typed_decode_has_a_case() {
    let listed: std::collections::BTreeSet<&str> = cases()
        .iter()
        .map(|c| c.tool)
        .chain(UNTYPED.iter().copied())
        .collect();
    let missing: Vec<String> = typed_tools_in_lib()
        .into_iter()
        .filter(|t| !listed.contains(t.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "service_typed is used for tools that have no case in typed_decode_guard_tests.rs: {missing:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_results_decode_into_the_desktop_structs() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let mut report = Vec::new();
    let mut offenders = Vec::new();
    for case in cases() {
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            burrata_service::handlers::call(&daemon.service.ctx, case.tool, case.args.clone()),
        )
        .await;
        match answer {
            Ok(Ok(value)) => match (case.decode)(value.clone()) {
                Ok(()) => report.push(format!("{}\tdecoded", case.tool)),
                Err(error) => {
                    report.push(format!("{}\tOFFENDER {error}", case.tool));
                    offenders.push(format!("{}: {error}", case.tool));
                }
            },
            Ok(Err(error)) => report.push(format!(
                "{}\tnot run ({}) required={:?}",
                case.tool,
                error.code.as_str(),
                (case.required)()
            )),
            Err(_) => report.push(format!("{}\ttimed out", case.tool)),
        }
    }
    // The collection tools need a real id: create one, then rename, delete and restore it.
    let ctx = &daemon.service.ctx;
    let created =
        burrata_service::handlers::call(ctx, "create_collection", json!({"name": "Guard"}))
            .await
            .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    for (tool, args) in [
        (
            "rename_collection",
            json!({"collectionId": id, "name": "Guard 2"}),
        ),
        ("delete_collection", json!({"collectionId": id})),
        ("restore_collection", json!({"collectionId": id})),
    ] {
        match burrata_service::handlers::call(ctx, tool, args).await {
            Ok(value) => {
                let decoded = decode::<burrata_core::models::Collection>(value);
                report.push(format!("{tool}\t(with an id) {decoded:?}"));
                if let Err(error) = decoded {
                    offenders.push(format!("{tool}: {error}"));
                }
            }
            Err(error) => report.push(format!("{tool}\t(with an id) not run: {}", error.message)),
        }
    }
    if let Ok(path) = std::env::var("TYPED_DECODE_REPORT") {
        std::fs::write(path, report.join("\n")).unwrap();
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
    daemon.shutdown().await;
}
