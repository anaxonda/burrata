//! Shared fixtures: a real (tiny) WAV file registered as a managed asset.
#![allow(dead_code)]
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::RunningDaemon;
use sha2::{Digest, Sha256};
use std::path::Path;

/// 4 s of a 440 Hz tone, mono 16-bit 22.05 kHz.
pub fn wav() -> Vec<u8> {
    let rate = 22_050u32;
    let samples: Vec<i16> = (0..rate * 4)
        .map(|n| ((n as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() * 8000.0) as i16)
        .collect();
    let data_len = samples.len() as u32 * 2;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for sample in samples {
        out.extend(sample.to_le_bytes());
    }
    out
}

/// Writes `music/<file>` under `root`, points the daemon's music directory at
/// `music` and registers the file as a freshly published download (the shape
/// the autotagger accepts). Returns the asset id.
pub fn register_download(
    daemon: &RunningDaemon,
    root: &Path,
    id: &str,
    artist: &str,
    title: &str,
) -> LocalAsset {
    let music = root.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let music = std::fs::canonicalize(&music).unwrap();
    let path = music.join(format!("{id}.wav"));
    let bytes = wav();
    std::fs::write(&path, &bytes).unwrap();
    let store = &daemon.service.ctx.store;
    let mut settings = store.settings().unwrap();
    settings.music_directory = music.to_string_lossy().into_owned();
    store.save_settings(&settings).unwrap();
    let path = path.to_string_lossy().into_owned();
    let track = Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        source_url: format!("https://example.test/{id}"),
        artist: artist.into(),
        title: title.into(),
        duration_seconds: Some(4.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        provenance: serde_json::json!({"publicationJobId": format!("job-{id}")}),
        ..Default::default()
    };
    store.save_track(&track).unwrap();
    let asset = LocalAsset {
        id: format!("asset-{id}"),
        recording_id: track.id.clone(),
        path,
        hash: format!("{:x}", Sha256::digest(&bytes)),
        source_codec: "wav".into(),
        final_codec: "wav".into(),
        source_bitrate: None,
        final_bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        duration_seconds: Some(4.0),
        size_bytes: Some(bytes.len() as u64),
        bitrate_origin: None,
        processing: "none".into(),
        track,
    };
    store.save_asset(&asset).unwrap();
    asset
}
