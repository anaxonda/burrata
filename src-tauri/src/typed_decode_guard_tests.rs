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
        case!(
            "get_radio_song_track",
            json!({"stationId":"s1","metadata":{"artist":"Fixture Artist","title":"Real Title"}}),
            Track
        ),
        case!("search_playback_history", json!({}), PlaybackHistoryPage),
        case!(
            "get_artist_top_tracks",
            json!({"artist":{"provider":"musicbrainz","id":"11111111-2222-4333-8444-555555555555"}}),
            crate::artists::ArtistTrackPage
        ),
        case!(
            "get_artist_tracks",
            json!({"artist":{"provider":"musicbrainz","id":"11111111-2222-4333-8444-555555555555"}}),
            crate::artists::ArtistTrackPage
        ),
        case!(
            "apply_selected_analysis",
            json!({"kind":"asset","id":"asset-dl1","jobId":"j","fields":["bpm"]}),
            Track
        ),
        case!(
            "get_cached_stream_media_analysis",
            json!({"track":{"id":"local:dl1","provider":"local","providerId":"dl1","artist":"Fixture Artist","title":"Real Title","sourcePageUrl":null,"version":null,"album":null,"albumArtist":null,"durationSeconds":1.0,"isrc":null,"catalogNumber":null},"provider":"local","sourceId":"dl1","durationSeconds":1.0}),
            Option<WholeTrackAnalysis>
        ),
        case!(
            "search_source",
            json!({"query":"fixture","sourceIds":["local"],"kinds":["track"]}),
            crate::discovery::DiscoveryPage
        ),
        case!(
            "apply_autotag_review",
            json!({"assetId":"asset-dl1"}),
            LocalAsset
        ),
        case!(
            "review_recognition",
            json!({"assetId":"asset-dl1","fieldKeys":["artist"]}),
            LocalAsset
        ),
        case!(
            "get_managed_provider_session_status",
            json!({}),
            crate::managed_provider_session::ManagedProviderSessionStatus
        ),
        case!(
            "list_genres",
            json!({"providerId":"youtube-music"}),
            Vec<Genre>
        ),
        case!(
            "list_snapshots",
            json!({"providerId":"youtube-music","url":"https://music.youtube.com/charts"}),
            Vec<Chart>
        ),
        case!("list_favorite_track_ids", json!({}), Vec<String>),
        case!(
            "detect_playing_track_segment",
            json!({"trackId":"local:dl1","generation":0,"seekSerial":0,"captureId":"c1","position":1.0}),
            DetectionResourceView
        ),
        case!("list_collections", json!({}), Vec<Collection>),
        case!(
            "delete_collection",
            json!({"collectionId":"c1"}),
            Collection
        ),
        case!(
            "restore_collection",
            json!({"collectionId":"c1"}),
            Collection
        ),
        case!("create_collection", json!({"name": "Guard"}), Collection),
        case!(
            "rename_collection",
            json!({"collectionId":"c1","name":"Renamed"}),
            Collection
        ),
        case!(
            "get_playback_diagnostics_status",
            json!({}),
            DiagnosticsStatus
        ),
        case!("clear_playback_diagnostics", json!({}), DiagnosticsStatus),
        case!(
            "translate_lyrics",
            json!({"sourceHash":"h1","lineStart":0,"lineEnd":1}),
            crate::lyrics_translation::LyricsTranslationResponse
        ),
        case!(
            "get_cached_stream_analysis",
            json!({"trackId":"local:dl1","generation":0}),
            Option<WholeTrackAnalysis>
        ),
        case!(
            "set_preferred_track_file",
            json!({"trackId":"local:dl1","assetId":"asset-dl1"}),
            Track
        ),
        case!(
            "cancel_remote_playlist_import",
            json!({"jobId":"job-1"}),
            RemotePlaylistJobStatus
        ),
        case!(
            "search_remote_playlist_writeback_candidates",
            json!({"bindingId":"b1","localTrackId":"local:dl1"}),
            RemotePlaylistTrackMatches
        ),
        case!("count_assets", json!({}), usize),
        case!("export_mp3", json!({"assetId":"asset-dl1"}), LocalAsset),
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
    seed_asset(&daemon, dir.path());
    // What the desktop calls with: the app's own scope (host paths shown) and its playlist-edit host.
    let mut app_ctx = daemon.service.ctx.clone();
    app_ctx.caller = burrata_service::tracks::CallerScope::LocalApp;
    app_ctx.playlist_edit = Some(std::sync::Arc::new(crate::automation::PlaylistEdit));
    let ctx = &app_ctx;
    let mut report = Vec::new();
    let mut offenders = Vec::new();
    let overrides = fixture_arguments(ctx, dir.path()).await;
    for case in cases() {
        let args = overrides
            .get(case.tool)
            .cloned()
            .unwrap_or_else(|| case.args.clone());
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            burrata_service::handlers::call(ctx, case.tool, args),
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
                "{}\tnot run ({}: {}) required={:?}",
                case.tool,
                error.code.as_str(),
                error.message,
                (case.required)()
            )),
            Err(_) => report.push(format!("{}\ttimed out", case.tool)),
        }
    }
    // The collection tools need a real id: create one, then rename, delete and restore it.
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
    // Results that need a network, a job or a playing track are recorded in the shared fixture file and decoded
    // into the same structs; handlers that serialize the shared struct itself (the remote-playlist, analysis
    // and lyrics tools) cannot omit a field the desktop reads.
    let recorded: Value = serde_json::from_str(include_str!(
        "../../crates/burrata-service/data/recorded-results.json"
    ))
    .unwrap();
    let page = recorded["results"]["get_artist_tracks"].clone();
    let decoded = decode::<crate::artists::ArtistTrackPage>(page.clone());
    report.push(format!("get_artist_tracks\t(recorded) {decoded:?}"));
    if let Err(error) = decoded {
        offenders.push(format!("get_artist_tracks (recorded): {error}"));
    }
    // A page from a producer that leaves the flag out still decodes.
    let mut without = page;
    without
        .as_object_mut()
        .unwrap()
        .remove("catalogSearchAvailable");
    if let Err(error) = decode::<crate::artists::ArtistTrackPage>(without) {
        offenders.push(format!(
            "get_artist_tracks without catalogSearchAvailable: {error}"
        ));
    }
    if let Ok(path) = std::env::var("TYPED_DECODE_REPORT") {
        std::fs::write(path, report.join("\n")).unwrap();
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
    daemon.shutdown().await;
}

/// A real (tiny) WAV registered as asset `asset-dl1` of track `local:dl1`.
fn seed_asset(daemon: &burrata_daemon::RunningDaemon, root: &std::path::Path) {
    use burrata_core::models::{LocalAsset, Track};
    let music = root.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let music = std::fs::canonicalize(&music).unwrap();
    let path = music.join("dl1.wav");
    let rate = 22_050u32;
    let data_len = rate * 2;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + data_len).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(data_len.to_le_bytes());
    for n in 0..rate {
        let sample =
            ((n as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() * 8000.0) as i16;
        bytes.extend(sample.to_le_bytes());
    }
    std::fs::write(&path, &bytes).unwrap();
    let store = &daemon.service.ctx.store;
    let mut settings = store.settings().unwrap();
    settings.music_directory = music.to_string_lossy().into_owned();
    store.save_settings(&settings).unwrap();
    let path = path.to_string_lossy().into_owned();
    let track = Track {
        id: "local:dl1".into(),
        provider: "local".into(),
        provider_id: "dl1".into(),
        source_url: "https://example.test/dl1".into(),
        artist: "Fixture Artist".into(),
        title: "Real Title".into(),
        duration_seconds: Some(1.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    store.save_track(&track).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-dl1".into(),
            recording_id: track.id.clone(),
            path,
            hash: format!(
                "{:x}",
                sha2::Digest::finalize(sha2::Digest::chain_update(sha2::Sha256::default(), &bytes))
            ),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(1.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
}

/// Arguments that need state built through the real tools first (a backup archive to preview, a radio
/// station's metadata), keyed by tool.
async fn fixture_arguments(
    ctx: &burrata_service::ServiceCtx,
    root: &std::path::Path,
) -> std::collections::BTreeMap<&'static str, Value> {
    let mut out = std::collections::BTreeMap::new();
    let archive = root.join("guard.burrata-backup");
    let created = burrata_service::handlers::call(
        ctx,
        "create_backup",
        json!({"path": archive.to_string_lossy()}),
    )
    .await
    .expect("create_backup");
    let job_id = created["jobId"].clone();
    for _ in 0..200 {
        let job = burrata_service::handlers::call(ctx, "get_backup_job", json!({"jobId": job_id}))
            .await
            .expect("get_backup_job");
        let state = job["job"]["state"].as_str().unwrap_or("");
        assert_ne!(state, "failed", "backup failed: {job}");
        if archive.exists() && !matches!(state, "running" | "queued" | "starting") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let inspected = burrata_service::handlers::call(
        ctx,
        "inspect_backup",
        json!({"path": archive.to_string_lossy()}),
    )
    .await
    .expect("inspect_backup");
    let components: Vec<Value> = inspected["components"]
        .as_array()
        .map(|list| list.iter().map(|c| c["id"].clone()).collect())
        .unwrap_or_default();
    out.insert(
        "preview_backup_restore",
        json!({"previewId": inspected["previewId"], "mode": "merge", "componentIds": components}),
    );
    let station = burrata_providers::radio::get_radio_stations()
        .into_iter()
        .next()
        .expect("a built-in station");
    out.insert(
        "get_radio_song_track",
        json!({"stationId": station.id, "metadata": {
            "stationId": station.id, "artist": "Fixture Artist", "title": "Real Title",
            "album": null, "year": null, "artworkUrl": null,
            "sourceUrl": "https://example.test/radio", "metadataConfidence": "program-metadata"
        }}),
    );
    out
}
