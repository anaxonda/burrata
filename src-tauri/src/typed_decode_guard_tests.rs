//! Guard: a shared tool's result must decode into the type the desktop reads it as.
//!
//! The desktop's `service_typed::<T>` turns the shared handler's JSON into a typed struct. When a handler
//! leaves a field out ("missing field `catalogSearchAvailable`") the command fails for the user, and nothing in
//! the handler's own tests notices. This test
//! 1. finds every `service_typed(` call in `lib.rs` and requires its tool to be listed below, so a new typed
//!    decode cannot ship without a case;
//! 2. runs every reproducible handler against an isolated daemon store;
//! 3. checks fixed success payloads for handlers that need playback, external tools, or provider state.
//! Every case must decode a successful handler result or its declared fixture. Errors and timeouts fail.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

fn decode<T: DeserializeOwned>(value: Value) -> Result<(), String> {
    serde_json::from_value::<T>(value)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

const GUARD_ARTIST_ID: &str = "UC1234567890123456789012";
const FIXTURES: &str = include_str!("../tests/fixtures/typed_decode_results.json");
const SHARED_FIXTURES: &str =
    include_str!("../../crates/burrata-service/data/recorded-results.json");

/// These tools also have a frozen result to exercise fields or list items
/// absent from the isolated handler case.
const SUPPLEMENTAL: &[&str] = &[
    "cancel_remote_playlist_import",
    "diagnose_youtube_support",
    "get_artist_top_tracks",
    "get_artist_tracks",
    "get_cached_stream_analysis",
    "get_cached_stream_media_analysis",
    "get_managed_provider_session_status",
];

type Decoder = fn(Value) -> Result<(), String>;

struct Case {
    tool: &'static str,
    /// `None` selects a frozen response instead of invoking a host-dependent tool.
    args: Option<Value>,
    decode: Decoder,
}

macro_rules! case {
    ($tool:literal, $args:expr, $ty:ty) => {
        Case {
            tool: $tool,
            args: Some($args),
            decode: decode::<$ty>,
        }
    };
    ($tool:literal => $ty:ty) => {
        Case {
            tool: $tool,
            args: None,
            decode: decode::<$ty>,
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
        case!(
            "diagnose_youtube_support",
            json!({"url":"https://example.test/video"}),
            SupportDiagnosis
        ),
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
            json!({"artist":{"provider":"youtube-music","id":GUARD_ARTIST_ID}}),
            crate::artists::ArtistTrackPage
        ),
        case!(
            "get_artist_tracks",
            json!({"artist":{"provider":"discogs","id":"10001"},"query":"Fixture"}),
            crate::artists::ArtistTrackPage
        ),
        case!("apply_selected_analysis" => Track),
        case!(
            "get_cached_stream_media_analysis",
            json!({"track":{"id":"local:dl1","provider":"local","providerId":"dl1","artist":"Fixture Artist","title":"Real Title","sourcePageUrl":null,"version":null,"album":null,"albumArtist":null,"durationSeconds":10.0,"isrc":null,"catalogNumber":null},"provider":"local","sourceId":"dl1","durationSeconds":10.0}),
            Option<WholeTrackAnalysis>
        ),
        case!(
            "search_source",
            json!({"query":"fixture","sourceIds":["library"],"kinds":["track"]}),
            crate::discovery::DiscoveryPage
        ),
        case!("apply_autotag_review" => LocalAsset),
        case!("review_recognition" => LocalAsset),
        case!(
            "get_managed_provider_session_status",
            json!({}),
            crate::managed_provider_session::ManagedProviderSessionStatus
        ),
        case!("list_genres", json!({"providerId":"beatport"}), Vec<Genre>),
        case!(
            "list_snapshots",
            json!({"providerId":"youtube-music","url":"https://music.youtube.com/charts"}),
            Vec<Chart>
        ),
        case!("list_favorite_track_ids", json!({}), Vec<String>),
        case!("detect_playing_track_segment" => DetectionResourceView),
        case!(
            "list_collections",
            json!({}),
            Vec<crate::storage::device_sync::PlaylistCollectionView>
        ),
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
        case!("translate_lyrics" => crate::lyrics_translation::LyricsTranslationResponse),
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
        case!("search_remote_playlist_writeback_candidates" => RemotePlaylistTrackMatches),
        case!("count_assets", json!({}), usize),
        case!("export_mp3" => LocalAsset),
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
        let Some(default_args) = &case.args else {
            continue;
        };
        let args = overrides.get(case.tool).unwrap_or(default_args).clone();
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            burrata_service::handlers::call(ctx, case.tool, args),
        )
        .await;
        match answer {
            Ok(Ok(value)) => check_result(&case, "handler", value, &mut report, &mut offenders),
            Ok(Err(error)) => offenders.push(format!(
                "{} handler: {}: {}",
                case.tool,
                error.code.as_str(),
                error.message
            )),
            Err(_) => offenders.push(format!("{} handler timed out", case.tool)),
        }
    }
    if let Ok(path) = std::env::var("TYPED_DECODE_REPORT") {
        report.extend(check_frozen_results().0);
        std::fs::write(path, report.join("\n")).unwrap();
    }
    daemon.shutdown().await;
    assert!(offenders.is_empty(), "{offenders:#?}");
}

#[test]
fn frozen_results_decode_into_the_desktop_structs() {
    let (_, offenders) = check_frozen_results();
    assert!(offenders.is_empty(), "{offenders:#?}");
}

fn check_frozen_results() -> (Vec<String>, Vec<String>) {
    let mut report = Vec::new();
    let mut offenders = Vec::new();
    let shared: Value = serde_json::from_str(SHARED_FIXTURES).unwrap();
    let mut fixtures: serde_json::Map<String, Value> = serde_json::from_str(FIXTURES).unwrap();
    fixtures.insert(
        "get_artist_tracks".to_owned(),
        shared["results"]["get_artist_tracks"].clone(),
    );
    for case in cases() {
        if (case.args.is_none() || SUPPLEMENTAL.contains(&case.tool))
            && !fixtures.contains_key(case.tool)
        {
            offenders.push(format!("{}: missing frozen success fixture", case.tool));
        }
        if let Some(value) = fixtures.remove(case.tool) {
            check_result(&case, "fixture", value.clone(), &mut report, &mut offenders);
            if case.tool == "get_artist_tracks" {
                // An older producer can omit this field and still decode.
                let mut legacy = value;
                if let Some(page) = legacy.as_object_mut() {
                    page.remove("catalogSearchAvailable");
                }
                check_result(&case, "legacy fixture", legacy, &mut report, &mut offenders);
            }
        }
    }
    assert!(
        fixtures.is_empty(),
        "unused decode fixtures: {:?}",
        fixtures.keys()
    );
    (report, offenders)
}

fn check_result(
    case: &Case,
    source: &str,
    value: Value,
    report: &mut Vec<String>,
    offenders: &mut Vec<String>,
) {
    match (case.decode)(value) {
        Ok(()) => report.push(format!("{}\t{source} decoded", case.tool)),
        Err(error) => offenders.push(format!("{} {source}: {error}", case.tool)),
    }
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
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let mut top_tracks = fixtures["get_artist_top_tracks"].clone();
    top_tracks["nextCursor"] = Value::Null;
    decode::<crate::artists::ArtistTrackPage>(top_tracks.clone())
        .expect("cached artist page fixture");
    ctx.store
        .set_provider_cache(
            "youtube-music.top-track-page.v2",
            &format!("{GUARD_ARTIST_ID}:first"),
            &top_tracks,
            300,
        )
        .unwrap();
    ctx.store
        .save_chart(&burrata_core::models::Chart {
            id: String::new(),
            provider: "youtube-music".into(),
            title: "Fixture Chart".into(),
            source_url: "https://music.youtube.com/charts".into(),
            fetched_at: "2026-12-14T00:00:00Z".into(),
            tracks: vec![ctx.store.get_track("local:dl1").unwrap().unwrap()],
            stale: false,
            warning: None,
        })
        .unwrap();
    for (tool, deleted) in [
        ("delete_collection", false),
        ("restore_collection", true),
        ("rename_collection", false),
    ] {
        let collection = ctx.store.create_collection("Guard fixture").unwrap();
        if deleted {
            ctx.store.delete_collection(&collection.id).unwrap();
        }
        let args = if tool == "rename_collection" {
            json!({"collectionId": collection.id, "name": "Renamed"})
        } else {
            json!({"collectionId": collection.id})
        };
        out.insert(tool, args);
    }
    let remote_playlists = ctx
        .remote_playlists
        .as_ref()
        .expect("daemon remote playlists");
    // Keep the job queued so cancellation is exercised without contacting a provider.
    remote_playlists.set_task_spawner(std::sync::Arc::new(|_task| {}));
    let started = burrata_service::handlers::call(
        ctx,
        "import_remote_playlists",
        json!({"provider":"spotify", "playlistIds":["fixtureManualImport1"]}),
    )
    .await
    .expect("start queued fixture import");
    out.insert(
        "cancel_remote_playlist_import",
        json!({"jobId": started["jobId"]}),
    );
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

async fn replay_tool(ctx: &burrata_service::ServiceCtx, tool: &str, args: Value) -> Value {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        burrata_service::handlers::call(ctx, tool, args),
    )
    .await
    .unwrap_or_else(|_| panic!("{tool} timed out"))
    .unwrap_or_else(|error| panic!("{tool}: {}", error.code.as_str()))
}

#[tokio::test(flavor = "multi_thread")]
async fn populated_library_and_history_results_decode() {
    use burrata_core::models::Track;

    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    let mut ctx = daemon.service.ctx.clone();
    ctx.caller = burrata_service::tracks::CallerScope::LocalApp;

    // Use the existing catalog fixture as input and decode the actual handler outputs.
    let track_json: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/playback/poso-main-catalog.json"
    ))
    .unwrap();
    let track: Track = serde_json::from_value(track_json.clone()).unwrap();
    ctx.store.save_track(&track).unwrap();
    let session_id = "typed-contract-history";
    let recorded = replay_tool(
        &ctx,
        "record_playback",
        json!({"sessionId": session_id, "provider": track.provider, "track": track_json}),
    )
    .await;
    assert_eq!(recorded["recorded"], true);

    let page = replay_tool(&ctx, "search_playback_history", json!({})).await;
    let history: crate::playback_history::PlaybackHistoryPage =
        serde_json::from_value(page).expect("search_playback_history result must decode");
    assert_eq!(history.total, 1);
    assert_eq!(history.items[0].session_id, session_id);
    assert_eq!(history.items[0].track.id, track.id);

    let mut page = replay_tool(
        &ctx,
        "search_tracks",
        json!({"query": "Poso", "providers": ["library"]}),
    )
    .await;
    let items: Vec<Track> =
        serde_json::from_value(page["items"].take()).expect("search_tracks items must decode");
    assert!(items.iter().any(|item| item.id == track.id));
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn captured_playlist_and_album_import_results_decode() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    let mut ctx = daemon.service.ctx.clone();
    ctx.caller = burrata_service::tracks::CallerScope::LocalApp;
    // These inputs are extension parser outputs, verified by host-snapshots.test.mjs.
    for fixture in [
        include_str!(
            "../../crates/burrata-daemon/tests/fixtures/browser_snapshots/spotify-playlist.json"
        ),
        include_str!(
            "../../crates/burrata-daemon/tests/fixtures/browser_snapshots/bandcamp-album.json"
        ),
    ] {
        let snapshot: Value = serde_json::from_str(fixture).unwrap();
        let preview = replay_tool(
            &ctx,
            "preview_browser_snapshot",
            json!({"snapshot": snapshot}),
        )
        .await;
        let applied = replay_tool(
            &ctx,
            "apply_collection_import",
            json!({"previewId": preview["previewId"]}),
        )
        .await;
        let result: crate::browser_bridge::BrowserImportResult =
            serde_json::from_value(applied).expect("apply_collection_import result must decode");
        assert_eq!(snapshot["kind"], result.kind);
        assert!(result.captured_count > 0);
        assert!(result.imported_count > 0);
    }
    daemon.shutdown().await;
}

#[cfg(not(windows))]
#[path = "../../crates/burrata-daemon/tests/fixtures/spotify_session_http.rs"]
mod spotify_session_http;

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn signed_in_provider_status_and_remote_playlist_results_decode() {
    use spotify_session_http::{Spotify, COOKIE};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.use_memory_credentials();
    config.remote_manage = true;
    // Use the daemon test's stubbed provider HTTP. Every result below comes from a real handler.
    config.provider_http = Some(Arc::new(Spotify {
        token_status: Mutex::new(200),
        calls: Mutex::new(Vec::new()),
    }));
    let daemon = start(config).await.unwrap();
    let mut ctx = daemon.service.ctx.clone();
    ctx.caller = burrata_service::tracks::CallerScope::LocalApp;
    replay_tool(
        &ctx,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": COOKIE}),
    )
    .await;

    let status = replay_tool(&ctx, "get_managed_provider_session_status", json!({})).await;
    let status: crate::managed_provider_session::ManagedProviderSessionStatus =
        serde_json::from_value(status).expect("get_managed_provider_session_status must decode");
    assert_eq!(status.mode, "native-ready");
    assert_eq!(status.spotify_account_id.as_deref(), Some("31abcdefg"));

    let listed = replay_tool(
        &ctx,
        "list_remote_playlists",
        json!({"provider": "spotify"}),
    )
    .await;
    let listed: crate::remote_playlists::RemotePlaylistPage =
        serde_json::from_value(listed).expect("list_remote_playlists result must decode");
    assert_eq!(listed.account_id, status.spotify_account_id);
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].title, "Concertos");
    daemon.shutdown().await;
}
