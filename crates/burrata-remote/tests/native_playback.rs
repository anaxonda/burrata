//! The native engine plays a remote daemon's stream through the loopback proxy
//! (pass-through FLAC with ranges, and the daemon's Opus/WebM transcode decoded
//! through ffmpeg). Sources are generated silence, so nothing is audible.
//! Skipped without an audio output device or ffmpeg.
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{start, DaemonConfig};
use burrata_engine::remote_player::{RemoteAudioEvent, RemotePlayer, RemoteSource};
use burrata_remote::{proxy::AudioProxy, Connection, Fingerprint, RemoteClient};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command, sync::Arc, time::Duration};

fn ffmpeg_encoders() -> Option<String> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn silence(path: &Path, codec: &str) -> bool {
    Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=44100:cl=mono",
            "-t",
            "2",
            "-c:a",
            codec,
        ])
        .arg(path)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn audio_device_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "pollerr",
        "alsa",
        "audio device",
        "output device",
        "no default",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

struct Played {
    /// `started` seen before the (paused) load was resumed.
    started_while_paused: bool,
    started: bool,
    furthest: f64,
    ended: bool,
    failure: Option<String>,
}

async fn play(codec: &str, file: &str, library_codec: &str, paused: bool) -> Option<Played> {
    if !burrata_engine::native_output::output_device_available() {
        eprintln!("skipped: no audio output device");
        return None;
    }
    let encoders = ffmpeg_encoders()?;
    if codec == "libopus" && !encoders.contains("libopus") {
        eprintln!("skipped: ffmpeg has no libopus");
        return None;
    }
    burrata_core::rt::set_handle(tokio::runtime::Handle::current());
    let dir = tempfile::tempdir().unwrap();
    let source_file = dir.path().join(file);
    if !silence(
        &source_file,
        if codec == "libopus" {
            "pcm_s16le"
        } else {
            codec
        },
    ) {
        eprintln!("skipped: ffmpeg could not make the fixture");
        return None;
    }
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    let daemon = start(config).await.unwrap();
    let address = format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port());
    let fingerprint = Fingerprint::parse(daemon.tls_fingerprint.as_ref().unwrap()).unwrap();
    let bytes = std::fs::read(&source_file).unwrap();
    let path = source_file.to_string_lossy().into_owned();
    let track = Track {
        id: "local:s1".into(),
        provider: "local".into(),
        provider_id: "s1".into(),
        source_url: "local:s1".into(),
        title: "Silence".into(),
        artist: "Nobody".into(),
        duration_seconds: Some(2.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    let store = &daemon.service.ctx.store;
    store.save_track(&track).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-s1".into(),
            recording_id: track.id.clone(),
            path,
            hash: format!("{:x}", Sha256::digest(&bytes)),
            source_codec: library_codec.into(),
            final_codec: library_codec.into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(2.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
    // Pair like the app does, then play what the daemon serves.
    let reply = reqwest::Client::new()
        .post(format!("http://{}/v1/web/invitations", daemon.addr))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"role": "owner"}))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let device = RemoteClient::pair(
        &address,
        Some(fingerprint),
        reply["code"].as_str().unwrap(),
        "native test",
    )
    .await
    .unwrap();
    let client = Arc::new(
        RemoteClient::new(&Connection {
            address,
            fingerprint: Some(fingerprint),
            token: device.token,
        })
        .unwrap(),
    );
    let proxy = AudioProxy::start(client.clone()).await.unwrap();
    let target = "/v1/stream/local:s1";
    let head = client.fetch("HEAD", target, None).await.unwrap();
    assert_eq!(head.status, 200);
    let header = |name: &str| {
        head.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let source = RemoteSource {
        url: proxy.url_for(target).unwrap(),
        mime_type: header("content-type").map(|v| v.split(';').next().unwrap().trim().to_owned()),
        duration_seconds: header("x-burrata-duration").and_then(|v| v.parse().ok()),
        content_length: header("content-length").and_then(|v| v.parse().ok()),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let player = RemotePlayer::new(
        "ffmpeg".into(),
        Arc::new(move |event| {
            let _ = tx.send(event);
        }),
    )
    .unwrap();
    let generation = player.load(&source, 0.0, paused).unwrap();
    let mut played = Played {
        started_while_paused: false,
        started: false,
        furthest: 0.0,
        ended: false,
        failure: None,
    };
    if paused {
        // Nothing is pulled while paused, so the engine has no first PCM to report.
        let quiet = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < quiet {
            if let Ok(RemoteAudioEvent::Started { generation: g, .. }) =
                rx.recv_timeout(Duration::from_millis(200))
            {
                played.started_while_paused |= g == generation;
            }
        }
        player.resume().unwrap();
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    while std::time::Instant::now() < deadline && !played.ended && played.failure.is_none() {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(RemoteAudioEvent::Started { generation: g, .. }) if g == generation => {
                played.started = true
            }
            Ok(RemoteAudioEvent::Position {
                generation: g,
                seconds,
            }) if g == generation => played.furthest = played.furthest.max(seconds),
            Ok(RemoteAudioEvent::Ended { generation: g }) if g == generation => played.ended = true,
            Ok(RemoteAudioEvent::Failed { message, .. }) => played.failure = Some(message),
            _ => {}
        }
    }
    if let Some(message) = &played.failure {
        // A default device that opens but cannot stream (ALSA POLLERR on machines without an
        // output) is "no audio output", not a regression in the remote player.
        if audio_device_error(message) {
            eprintln!("skipped: audio output device cannot stream ({message})");
            let _ = player.stop();
            drop(player);
            drop(proxy);
            daemon.shutdown().await;
            return None;
        }
    }
    let _ = player.stop();
    drop(player);
    drop(proxy);
    daemon.shutdown().await;
    Some(played)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_engine_plays_a_remote_flac_through_the_proxy() {
    let Some(played) = play("flac", "silence.flac", "flac", false).await else {
        return;
    };
    assert_eq!(played.failure, None);
    assert!(played.started, "playback never started");
    assert!(
        played.furthest > 0.5,
        "position stayed at {}",
        played.furthest
    );
    assert!(
        played.ended,
        "the stream never ended (furthest {})",
        played.furthest
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn native_engine_plays_the_daemons_opus_transcode_through_the_proxy() {
    let Some(played) = play("libopus", "silence.wav", "wav", false).await else {
        return;
    };
    assert_eq!(played.failure, None);
    assert!(played.started, "playback never started");
    assert!(
        played.furthest > 0.5,
        "position stayed at {}",
        played.furthest
    );
    assert!(
        played.ended,
        "the stream never ended (furthest {})",
        played.furthest
    );
}

/// Why the desktop's `NativeAudio` loads unpaused: `started` is only reported once playback pulls the
/// first PCM, so a paused load stays silent and silent about it until it is resumed.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_load_reports_started_only_after_resume() {
    let Some(played) = play("flac", "silence.flac", "flac", true).await else {
        return;
    };
    assert_eq!(played.failure, None);
    assert!(
        !played.started_while_paused,
        "a paused load reported started"
    );
    assert!(played.started, "resuming never started playback");
}
