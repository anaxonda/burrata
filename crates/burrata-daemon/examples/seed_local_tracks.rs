//! Qualification helper: register local audio files as library tracks in a
//! daemon data directory, so a browser run has something to play.
//!
//! `seed_local_tracks DATA_DIR FILE:CODEC:ARTIST:TITLE:SECONDS...`
//! (CODEC is the file's codec, e.g. `flac` or `pcm_s16le`). Track ids are
//! `local:<file stem>`. Never point this at a real library.
//!
//! `--music=DIR` sets the music folder (and makes slskd the download source,
//! without fallbacks).
//!
//! `--allow-manage` turns the user's manage-permission switch on in this data
//! directory, so a run can configure it through the tools.
//!
//! `--catalog=ARTIST:ALBUM:NUMBER:TITLE` saves a library track that has no file
//! yet (a wanted track, id `local:wanted-<number>`), for download runs.
//!
//! `--catalog=ARTIST:ALBUM:NUMBER:TITLE` saves a library track that has no file
//! yet (a wanted track, id `local:wanted-<number>`), for download runs.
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
    let mut specs = Vec::new();
    for arg in args {
        if let Some(dir) = arg.strip_prefix("--music=") {
            // The music folder cannot be set through automation (host paths are app-only).
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let mut settings = store.settings().map_err(|e| e.to_string())?;
            settings.music_directory = dir.into();
            settings.preferred_download_source = "slskd".into();
            settings.download_fallback_enabled = false;
            store.save_settings(&settings).map_err(|e| e.to_string())?;
        } else if arg == "--allow-manage" {
            store
                .set_json_preference(
                    burrata_daemon::service::PERMISSIONS_KEY,
                    &serde_json::json!({"read": true, "control": true, "manage": true}),
                )
                .map_err(|e| e.to_string())?;
        } else if let Some(wanted) = arg.strip_prefix("--catalog=") {
            let parts: Vec<&str> = wanted.splitn(4, ':').collect();
            let [artist, album, number, title] = parts[..] else {
                return Err("--catalog=ARTIST:ALBUM:NUMBER:TITLE".into());
            };
            let number: u32 = number.parse().map_err(|_| "NUMBER must be a number")?;
            let track = Track {
                id: format!("local:wanted-{number}"),
                provider: "local".into(),
                provider_id: format!("wanted-{number}"),
                source_url: format!("https://example.test/wanted-{number}"),
                title: title.into(),
                artist: artist.into(),
                album: Some(album.into()),
                track_number: Some(number),
                duration_seconds: Some(2.0),
                ..Default::default()
            };
            store.save_track(&track).map_err(|e| e.to_string())?;
            println!("seeded wanted track {title}");
        } else {
            specs.push(arg);
        }
    }
    for spec in specs {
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
