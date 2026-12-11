//! Qualification helper: register local audio files as library tracks in a
//! daemon data directory, so a browser run has something to play.
//!
//! `seed_local_tracks DATA_DIR FILE:CODEC:ARTIST:TITLE:SECONDS...`
//! (CODEC is the file's codec, e.g. `flac` or `pcm_s16le`). Track ids are
//! `local:<file stem>`. Never point this at a real library.
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{start, DaemonConfig};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[tokio::main]
async fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let data_dir = PathBuf::from(
        args.next()
            .ok_or("usage: seed_local_tracks DATA_DIR SPEC...")?,
    );
    let mut config = DaemonConfig::new(data_dir);
    config.start_playback = false;
    let daemon = start(config).await?;
    let store = daemon.service.ctx.store.clone();
    for spec in args {
        let parts: Vec<&str> = spec.splitn(5, ':').collect();
        let [file, codec, artist, title, seconds] = parts[..] else {
            return Err(format!(
                "bad spec {spec:?}: FILE:CODEC:ARTIST:TITLE:SECONDS"
            ));
        };
        let path = std::fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))?;
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("track");
        let seconds: f64 = seconds.parse().map_err(|_| "SECONDS must be a number")?;
        let path = path.to_string_lossy().into_owned();
        let track = Track {
            id: format!("local:{stem}"),
            provider: "local".into(),
            provider_id: stem.into(),
            source_url: format!("local:{stem}"),
            title: title.into(),
            artist: artist.into(),
            album: Some("Qualification Album".into()),
            duration_seconds: Some(seconds),
            local_path: Some(path.clone()),
            local_availability: "available".into(),
            ..Default::default()
        };
        store.save_track(&track).map_err(|e| e.to_string())?;
        store
            .save_asset(&LocalAsset {
                id: format!("asset-{stem}"),
                recording_id: track.id.clone(),
                path,
                hash: format!("{:x}", Sha256::digest(&bytes)),
                source_codec: codec.into(),
                final_codec: codec.into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: Some(seconds),
                size_bytes: Some(bytes.len() as u64),
                bitrate_origin: None,
                processing: "none".into(),
                track,
            })
            .map_err(|e| e.to_string())?;
        println!("seeded {stem}");
    }
    daemon.shutdown().await;
    Ok(())
}
