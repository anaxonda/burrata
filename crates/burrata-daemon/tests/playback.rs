//! Headless playback control over the wire: a seeded local fixture (generated
//! silent WAV files, no network), transport, queue order, persistence across
//! a restart and state events over SSE.
//!
//! Tests that make sound go through the engine's real output path and are
//! skipped when the host has no audio output device (CI runners); they play
//! silence at volume 0 either way.
// Windows: this test binary crashes with STATUS_ACCESS_VIOLATION on GitHub's
// windows-2022 runners (no audio device) after the device-guarded tests; the
// daemon is not packaged for Windows yet. Tracked as plan item 51.
#![cfg(not(windows))]
mod contract;

use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use contract::Target;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

fn write_silent_wav(path: &Path, seconds: u32) {
    let rate = 8_000u32;
    let samples = rate * seconds;
    let data_len = samples * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).unwrap();
}

/// Register a local fixture file as a library track.
fn seed(daemon: &RunningDaemon, dir: &Path, name: &str, seconds: u32) -> String {
    let path = dir.join(format!("{name}.wav"));
    write_silent_wav(&path, seconds);
    let id = format!("local:{name}");
    let track = Track {
        id: id.clone(),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(f64::from(seconds)),
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
        ..Default::default()
    };
    daemon
        .service
        .ctx
        .store
        .save_asset(&LocalAsset {
            id: format!("asset-{name}"),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: format!("hash-{name}"),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(f64::from(seconds)),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
    id
}

fn target(daemon: &RunningDaemon) -> Target {
    Target {
        base: format!("http://{}", daemon.addr),
        full_token: daemon.tokens.full.clone(),
        read_token: daemon.tokens.read_only.clone(),
        headless: true,
    }
}

fn queue_ids(state: &Value) -> Vec<String> {
    state["queue"]
        .as_array()
        .map(|queue| {
            queue
                .iter()
                .map(|track| track["id"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn no_private_fields(value: &Value) {
    let text = value.to_string();
    assert!(!text.contains("localPath"), "private field leaked: {text}");
    assert!(!text.contains(".wav"), "local path leaked: {text}");
}

/// Daemons own audio-output workers and (on Windows) per-thread COM state, so the
/// tests in this file take turns instead of tearing engines down concurrently.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn start_daemon(dir: &Path, playback: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = playback;
    let daemon = start(config).await.unwrap();
    // The user's own manage switch is off by default (headless_setup pins that); these tests
    // exercise the manage-scope output-delay tools, so turn it on for their private data dir.
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            burrata_daemon::service::PERMISSIONS_KEY,
            &json!({"read": true, "control": true, "manage": true}),
        )
        .unwrap();
    daemon
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_order_snapshots_and_persistence_need_no_device() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (a, b, c);
    {
        let daemon = start_daemon(dir.path(), true).await;
        a = seed(&daemon, dir.path(), "a", 3);
        b = seed(&daemon, dir.path(), "b", 3);
        c = seed(&daemon, dir.path(), "c", 3);
        let t = target(&daemon);
        let idle = t
            .call(&t.read_token, "playback_state", json!({}))
            .await
            .unwrap();
        assert_eq!(idle["status"], "idle", "{idle}");

        // Unknown ids are refused; nothing changes.
        let missing = t
            .call(
                &t.full_token,
                "queue_tracks",
                json!({"trackIds":["local:nope"]}),
            )
            .await;
        assert_eq!(missing.unwrap_err(), "NOT_FOUND");

        let state = t
            .call(
                &t.full_token,
                "queue_tracks",
                json!({"trackIds":[a, b],"mode":"append"}),
            )
            .await
            .unwrap();
        assert_eq!(queue_ids(&state), vec![a.clone(), b.clone()], "{state}");
        no_private_fields(&state);
        let state = t
            .call(
                &t.full_token,
                "queue_tracks",
                json!({"trackIds":[c],"mode":"next"}),
            )
            .await
            .unwrap();
        let order = queue_ids(&state);
        assert_eq!(order.len(), 3, "{state}");
        assert!(order.contains(&c));

        let snapshot = t
            .call(&t.full_token, "snapshot_queue", json!({}))
            .await
            .unwrap();
        let snapshot_id = snapshot["snapshotId"]
            .as_str()
            .expect("snapshot id")
            .to_owned();
        let replaced = t
            .call(
                &t.full_token,
                "queue_tracks",
                json!({"trackIds":[b],"mode":"replace"}),
            )
            .await
            .unwrap();
        assert_eq!(queue_ids(&replaced).len(), 1, "{replaced}");
        let restored = t
            .call(
                &t.full_token,
                "restore_queue_snapshot",
                json!({"snapshotId":snapshot_id,"resume":false}),
            )
            .await
            .unwrap();
        assert_eq!(queue_ids(&restored), order, "{restored}");
        no_private_fields(&restored);
        daemon.shutdown().await;
    }
    // A restarted daemon resumes with the same queue from its own store.
    let daemon = start_daemon(dir.path(), true).await;
    let t = target(&daemon);
    let resumed = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(queue_ids(&resumed).len(), 3, "{resumed}");
    assert_ne!(resumed["status"], "playing");
    no_private_fields(&resumed);
    // The Android media service needs the current item and transport state.
    let media_session = t
        .call(&t.full_token, "playback_state", json!({"limit": 1}))
        .await
        .unwrap();
    assert_eq!(queue_ids(&media_session).len(), 1, "{media_session}");
    assert_eq!(media_session["queueTotal"], 3);
    assert!(media_session["track"].is_object(), "{media_session}");
    for field in [
        "track", "trackId", "entryId", "status", "paused", "position", "duration",
    ] {
        assert_eq!(media_session[field], resumed[field], "{field}");
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_for_another_generation_changes_nothing() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), true).await;
    let a = seed(&daemon, dir.path(), "a", 3);
    let t = target(&daemon);
    t.call(&t.full_token, "queue_tracks", json!({"trackIds":[a]}))
        .await
        .unwrap();
    let queued = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_ne!(queued["status"], "paused", "{queued}");
    let generation = queued["generation"].as_u64().expect("generation");
    let command = |command: Value| t.call(&t.full_token, "playback_command", command);

    let newer = json!({"command":{"action":"pause","expectedGeneration":generation + 1}});
    let state = command(newer).await.unwrap();
    assert_eq!(state["status"], queued["status"], "{state}");
    assert_eq!(state["generation"], generation, "{state}");
    // Only a pause takes the condition; nothing else silently ignores it.
    let stop = json!({"command":{"action":"stop","expectedGeneration":generation}});
    assert!(command(stop).await.is_err());

    let same = json!({"command":{"action":"pause","expectedGeneration":generation}});
    let state = command(same).await.unwrap();
    assert_eq!(state["status"], "paused", "{state}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playback_tools_are_unsupported_without_the_engine() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), false).await;
    let t = target(&daemon);
    // Without an engine the state is an idle snapshot that says why.
    let state = t
        .call(&t.full_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(state["outputAvailable"], false, "{state}");
    assert_eq!(state["queueLength"], 0);
    for (tool, arguments) in [
        ("measure_output_delay", json!({})),
        ("measure_output_delay", json!({"method":"music"})),
        ("pause_playback", json!({})),
        ("set_pause_after", json!({"target":"clear"})),
        ("queue_tracks", json!({"trackIds":["x"]})),
    ] {
        let outcome = t.call(&t.full_token, tool, arguments).await;
        assert_eq!(outcome.unwrap_err(), "UNSUPPORTED", "{tool}");
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn output_delay_round_trips_long_routes_without_opening_the_mic() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), false).await;
    let t = target(&daemon);
    for ms in [3800, 4000] {
        let args = json!({"deviceKey":"test-route","measuredDelayMs":ms});
        t.call(&t.full_token, "set_output_delay", args)
            .await
            .unwrap();
        let saved = t
            .call(
                &t.read_token,
                "get_output_delay",
                json!({"deviceKey":"test-route"}),
            )
            .await
            .unwrap();
        assert_eq!(saved["measuredDelayMs"].as_f64(), Some(ms as f64));
    }
    assert!(t
        .call(
            &t.full_token,
            "set_output_delay",
            json!({"deviceKey":"test-route","measuredDelayMs":4001})
        )
        .await
        .is_err());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plays_a_fixture_pauses_seeks_and_streams_state_events() {
    let _serial = SERIAL.lock().await;
    if !burrata_engine::native_output::output_device_available() {
        eprintln!("skipped: no audio output device on this host");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), true).await;
    let a = seed(&daemon, dir.path(), "a", 30);
    let b = seed(&daemon, dir.path(), "b", 30);
    let t = target(&daemon);

    let events = reqwest::Client::new()
        .get(format!("{}/v1/events?names=native-playback-state", t.base))
        .bearer_auth(&t.read_token)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status().as_u16(), 200);
    let mut stream = events.bytes_stream();

    t.call(&t.full_token, "set_volume", json!({"volume":0.0}))
        .await
        .unwrap();
    let started = t
        .call(
            &t.full_token,
            "play_tracks",
            json!({"trackIds":[a, b],"mode":"replace"}),
        )
        .await
        .unwrap();
    assert_eq!(started["status"], "playing", "{started}");
    no_private_fields(&started);
    let state = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(queue_ids(&state), vec![a.clone(), b.clone()], "{state}");
    assert_eq!(state["trackId"], json!(a));

    // pause_playback / resume_playback; wait_for sees the transitions.
    let paused = t
        .call(&t.full_token, "pause_playback", json!({}))
        .await
        .unwrap();
    assert_eq!(paused["status"], "paused", "{paused}");
    let marked = t
        .call(
            &t.full_token,
            "set_pause_after",
            json!({"target":"current"}),
        )
        .await
        .unwrap();
    assert!(marked["entryId"].is_string());
    assert_eq!(marked["pauseAfterEntryId"], marked["entryId"]);
    assert_eq!(marked["status"], "paused");
    assert!(t
        .call(&t.read_token, "set_pause_after", json!({"target":"clear"}))
        .await
        .is_err());
    let state = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(state["pauseAfterEntryId"], marked["entryId"]);
    let cleared = t
        .call(&t.full_token, "set_pause_after", json!({"target":"clear"}))
        .await
        .unwrap();
    assert!(cleared["pauseAfterEntryId"].is_null());
    assert_eq!(cleared["status"], "paused");
    let waited = t
        .call(
            &t.read_token,
            "wait_for",
            json!({"condition":{"type":"playbackState","state":"paused"},"timeoutMs":2000}),
        )
        .await
        .unwrap();
    assert_eq!(waited["matched"], true, "{waited}");
    let wait_playing = {
        let t = target(&daemon);
        tokio::spawn(async move {
            t.call(
                &t.read_token,
                "wait_for",
                json!({"condition":{"type":"playbackState","state":"playing"},"timeoutMs":10000}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let resumed = t
        .call(&t.full_token, "resume_playback", json!({}))
        .await
        .unwrap();
    assert_eq!(resumed["status"], "playing", "{resumed}");
    assert_eq!(wait_playing.await.unwrap().unwrap()["matched"], true);

    // seek
    let sought = t
        .call(&t.full_token, "seek_playback", json!({"position":10.0}))
        .await
        .unwrap();
    let position = sought["position"].as_f64().unwrap_or(0.0);
    assert!(position >= 9.0, "seek position {sought}");

    // The bus carried playback state, without private fields.
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !seen.contains("native-playback-state") {
        let chunk = tokio::time::timeout_at(deadline, stream.next())
            .await
            .expect("state event within 10 s")
            .expect("stream open")
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(
        !seen.contains("localPath") && !seen.contains(".wav"),
        "{seen}"
    );

    daemon.shutdown().await;
}

fn session_json(ids: &[&String], index: usize, position: f64) -> Value {
    json!({
        "queue": ids.iter().map(|id| json!({"id": id, "title": "x", "artist": "y"})).collect::<Vec<_>>(),
        "index": index, "position": position, "repeat": "off", "shuffle": false, "volume": 1.0,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn speakers_are_refused_when_disabled_or_when_there_is_no_engine() {
    let _serial = SERIAL.lock().await;
    // --no-speakers: the status says why and a hand-over is refused.
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.speakers = false;
    let daemon = start(config).await.unwrap();
    let t = target(&daemon);
    let status = t
        .call(&t.full_token, "speakers_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["available"], false, "{status}");
    assert!(status["reason"].as_str().unwrap().contains("turned off"));
    assert_eq!(
        t.call(&t.full_token, "speakers_take", json!({"deviceId":"d"}))
            .await
            .unwrap_err(),
        "UNSUPPORTED"
    );
    // B0: no engine exists, so nothing can open the server's audio output.
    assert!(daemon.service.ctx.playback.is_none());
    for (tool, args) in [
        ("play_tracks", json!({"trackIds":["missing"]})),
        ("queue_tracks", json!({"trackIds":["missing"]})),
        ("resume_playback", json!({})),
        ("next_track", json!({})),
        ("seek_playback", json!({"position":1})),
        ("inspect_native_output", json!({})),
    ] {
        let error = t.call(&t.full_token, tool, args).await.unwrap_err();
        assert!(
            error == "UNSUPPORTED"
                || error == "UNKNOWN_TOOL"
                || (tool == "inspect_native_output" && error == "OPERATION_FAILED"),
            "{tool} must be refused without an output, got {error}"
        );
    }
    daemon.shutdown().await;
    // --no-playback: no engine, so no speakers either.
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), false).await;
    let t = target(&daemon);
    let status = t
        .call(&t.full_token, "speakers_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["available"], false, "{status}");
    daemon.shutdown().await;
}

#[test]
fn no_daemon_json_keeps_the_speakers_on_by_default() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        burrata_daemon::FileConfig::load(dir.path())
            .unwrap()
            .speakers
    );
    std::fs::write(dir.path().join("daemon.json"), r#"{"speakers": false}"#).unwrap();
    assert!(
        !burrata_daemon::FileConfig::load(dir.path())
            .unwrap()
            .speakers
    );
}

#[test]
fn speaker_availability_explains_why_the_option_is_hidden() {
    use burrata_daemon::playback::speaker_availability;
    assert!(speaker_availability(true, true, "studio").available);
    let off = speaker_availability(false, true, "studio");
    assert!(!off.available && off.reason.unwrap().contains("turned off"));
    let no_device = speaker_availability(true, false, "studio");
    assert!(!no_device.available && no_device.reason.unwrap().contains("no audio output device"));
}

#[tokio::test(flavor = "multi_thread")]
async fn speakers_take_a_client_session_at_its_position_and_hand_it_back_paused() {
    let _serial = SERIAL.lock().await;
    if !burrata_engine::native_output::output_device_available() {
        eprintln!("skipped: no audio output device on this host");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), true).await;
    let a = seed(&daemon, dir.path(), "a", 60);
    let b = seed(&daemon, dir.path(), "b", 60);
    let c = seed(&daemon, dir.path(), "c", 60);
    let t = target(&daemon);
    // Silent fixtures, and no sound even if they were not.
    t.call(&t.full_token, "set_volume", json!({"volume":0.0}))
        .await
        .unwrap();

    let status = t
        .call(&t.full_token, "speakers_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["available"], true, "{status}");
    assert!(status["owner"].is_null());

    // Guests (read tier) can neither see nor use the speakers.
    for tool in ["speakers_status", "speakers_take", "speakers_release"] {
        assert_eq!(
            t.call(&t.read_token, tool, json!({"deviceId":"dev-1"}))
                .await
                .unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    // A hand-over needs the client's saved session.
    assert_eq!(
        t.call(&t.full_token, "speakers_take", json!({"deviceId":"nobody"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );

    // The client was on track 2 of 3, 10 s in.
    t.call(
        &t.full_token,
        "session_save",
        json!({"deviceId":"dev-1","deviceName":"Chrome on Linux","session":session_json(&[&a,&b,&c],1,10.0)}),
    )
    .await
    .unwrap();
    // Another session than the one named never starts.
    let save = json!({"deviceId":"dev-1","session":{"queue":[{"id":c}],"index":0,"revision":7}});
    let saved = t.call(&t.full_token, "session_save", save).await.unwrap();
    assert_eq!(saved["revision"], 7, "{saved}");
    let mut newer = session_json(&[&a, &b, &c], 1, 10.0);
    newer["revision"] = json!(8);
    let saved = t
        .call(
            &t.full_token,
            "session_save",
            json!({"deviceId":"dev-1","deviceName":"Chrome on Linux","session":newer}),
        )
        .await
        .unwrap();
    assert_eq!(saved["revision"], 8, "{saved}");
    let other = json!({"deviceId":"dev-1","play":true,"expectedRevision":7});
    assert_eq!(
        t.call(&t.full_token, "speakers_take", other)
            .await
            .unwrap_err(),
        "BUSY"
    );
    let state = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(state["status"], "idle", "{state}");
    let taken = t
        .call(
            &t.full_token,
            "speakers_take",
            json!({"deviceId":"dev-1","play":true,"expectedRevision":8}),
        )
        .await
        .unwrap();
    assert_eq!(taken["skipped"], 0, "{taken}");
    no_private_fields(&taken);
    // The take returns once the engine has accepted the queue; audio follows.
    let waited = t
        .call(
            &t.read_token,
            "wait_for",
            json!({"condition":{"type":"playbackState","state":"playing"},"timeoutMs":15000}),
        )
        .await
        .unwrap();
    assert_eq!(waited["matched"], true, "{waited}");
    let state = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(
        queue_ids(&state),
        vec![a.clone(), b.clone(), c.clone()],
        "{state}"
    );
    assert_eq!(state["trackId"], json!(b), "{state}");
    assert_eq!(state["status"], "playing", "{state}");
    assert!(state["position"].as_f64().unwrap() >= 10.0, "{state}");
    let status = t
        .call(&t.full_token, "speakers_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["owner"]["deviceId"], "dev-1");

    // The remote control: the daemon seeks, then the device takes the session back.
    t.call(&t.full_token, "seek_playback", json!({"position":25.0}))
        .await
        .unwrap();
    // Another device cannot release it.
    assert_eq!(
        t.call(
            &t.full_token,
            "speakers_release",
            json!({"deviceId":"dev-2"})
        )
        .await
        .unwrap_err(),
        "BUSY"
    );
    let released = t
        .call(
            &t.full_token,
            "speakers_release",
            json!({"deviceId":"dev-1"}),
        )
        .await
        .unwrap();
    assert_eq!(released["wasPlaying"], true, "{released}");
    assert_eq!(released["session"]["index"], 1, "{released}");
    assert!(
        released["session"]["position"].as_f64().unwrap() >= 25.0,
        "{released}"
    );
    assert_eq!(
        released["session"]["volume"], 1.0,
        "the client keeps its own volume"
    );
    no_private_fields(&released);
    let paused = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_ne!(
        paused["status"], "playing",
        "the daemon pauses on take-back: {paused}"
    );
    let saved = t
        .call(&t.full_token, "session_get", json!({"deviceId":"dev-1"}))
        .await
        .unwrap();
    assert!(
        saved["session"]["position"].as_f64().unwrap() >= 25.0,
        "{saved}"
    );
    let status = t
        .call(&t.full_token, "speakers_status", json!({}))
        .await
        .unwrap();
    assert!(status["owner"].is_null(), "{status}");
    // Releasing again is refused (the device no longer owns the speakers).
    assert_eq!(
        t.call(
            &t.full_token,
            "speakers_release",
            json!({"deviceId":"dev-1"})
        )
        .await
        .unwrap_err(),
        "BUSY"
    );
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speakers_hand_over_skips_tracks_the_server_does_not_have() {
    let _serial = SERIAL.lock().await;
    if !burrata_engine::native_output::output_device_available() {
        eprintln!("skipped: no audio output device on this host");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), true).await;
    let a = seed(&daemon, dir.path(), "a", 30);
    let b = seed(&daemon, dir.path(), "b", 30);
    let ghost = "local:ghost".to_owned();
    let t = target(&daemon);
    t.call(&t.full_token, "set_volume", json!({"volume":0.0}))
        .await
        .unwrap();
    // The current track (index 1) is not on the server: continue with the next one that is.
    t.call(
        &t.full_token,
        "session_save",
        json!({"deviceId":"d","session":session_json(&[&a,&ghost,&b],1,9.0)}),
    )
    .await
    .unwrap();
    let taken = t
        .call(
            &t.full_token,
            "speakers_take",
            json!({"deviceId":"d","play":false}),
        )
        .await
        .unwrap();
    assert_eq!(taken["skipped"], 1, "{taken}");
    let state = t
        .call(&t.read_token, "playback_state", json!({}))
        .await
        .unwrap();
    assert_eq!(queue_ids(&state), vec![a, b.clone()], "{state}");
    assert_eq!(state["trackId"], json!(b), "{state}");
    assert_ne!(
        state["status"], "playing",
        "play:false hands over paused: {state}"
    );
    assert!(
        state["position"].as_f64().unwrap() < 1.0,
        "a different track starts from its beginning: {state}"
    );
    daemon.shutdown().await;
}
