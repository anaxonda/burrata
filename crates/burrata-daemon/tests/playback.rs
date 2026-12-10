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
    config.start_playback = playback;
    start(config).await.unwrap()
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
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playback_tools_are_unsupported_without_the_engine() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_daemon(dir.path(), false).await;
    let t = target(&daemon);
    for (tool, arguments) in [
        ("playback_state", json!({})),
        ("pause_playback", json!({})),
        ("queue_tracks", json!({"trackIds":["x"]})),
    ] {
        let outcome = t.call(&t.full_token, tool, arguments).await;
        assert_eq!(outcome.unwrap_err(), "UNSUPPORTED", "{tool}");
    }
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
