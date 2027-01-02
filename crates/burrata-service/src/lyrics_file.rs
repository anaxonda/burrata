//! Lyrics saved into the audio file of the song they belong to. One path for the desktop app,
//! the window's tool and `export_lyrics` in embed mode.
use burrata_core::models::{LocalAsset, Settings};
use burrata_providers::{artists::ArtistService, lyrics, lyrics_discovery};
use burrata_store::storage::Store;
use serde_json::{json, Value};

/// The registered file that holds the whole of this song: the one playing natively,
/// else the one named by the window, else the saved one.
pub fn target_file(
    store: &Store,
    snapshot: &Value,
    id: &str,
    visible_path: Option<&str>,
) -> Result<LocalAsset, String> {
    let track = store.get_track(id)?.ok_or("Current track unavailable")?;
    let path = snapshot["track"]["localPath"]
        .as_str()
        .filter(|_| {
            snapshot["engine"] == "native"
                && matches!(
                    snapshot["status"].as_str(),
                    Some("playing" | "paused" | "buffering")
                )
        })
        .or(visible_path)
        .or(track.local_path.as_deref())
        .ok_or("Download this song before saving lyrics")?;
    let asset = store
        .get_asset_by_path(path)?
        .ok_or("Registered local file unavailable")?;
    if asset.recording_id != id || track.playback_range.is_some() {
        return Err("Lyrics must belong to the full selected audio file".into());
    }
    Ok(asset)
}

/// Rewrite the file with the lyrics in it. A failure leaves the file as it was.
pub async fn write_into_file(
    store: &Store,
    asset: &LocalAsset,
    text: &str,
    source: Value,
) -> Result<LocalAsset, String> {
    let settings: Settings = store.settings()?;
    let _writer_lease = store.try_library_write()?;
    let updated = burrata_providers::media::embed_lyrics(asset, &settings, text, source).await?;
    store.save_lyric_asset(&updated, &asset.hash)?;
    if let Some(id) = updated.track.provenance["retagJournalId"].as_str() {
        burrata_providers::media::acknowledge_retag_journal(&settings, id)?;
    }
    Ok(updated)
}

/// Save the lyrics the window is showing (`source_hash` names them) into the song's file.
pub async fn save_shown_lyrics(
    store: &Store,
    artists: &ArtistService,
    playing: &(dyn Fn() -> Value + Send + Sync),
    visible: Option<lyrics::LyricsRequestInput>,
    source_hash: &str,
) -> Result<Value, String> {
    if lyrics::detected_request(visible.as_ref()).is_some()
        || visible.as_ref().is_some_and(|v| v.detection.is_some())
    {
        return Err(
            "Export detected song lyrics as text; they do not belong to the full recording file"
                .into(),
        );
    }
    let snapshot = playing();
    let (scope, _, id) =
        lyrics_discovery::context(&snapshot, visible.clone()).ok_or("No current lyrics scope")?;
    let visible_path = visible.as_ref().and_then(|t| t.local_path.clone());
    let current = lyrics_discovery::current(&snapshot, visible.clone(), store, artists).await;
    if lyrics_discovery::context(&playing(), visible)
        .map(|v| v.0)
        .as_deref()
        != Some(scope.as_str())
    {
        return Err("Playback changed before saving lyrics".into());
    }
    if current.document.source_hash.as_deref() != Some(source_hash)
        || !matches!(current.document.status.as_str(), "synced" | "unsynced")
    {
        return Err("Displayed lyrics changed; reload before saving".into());
    }
    let id = id.ok_or("No current track")?;
    let asset = target_file(store, &snapshot, &id, visible_path.as_deref())?;
    let text =
        lyrics::embedding_text(&current.document).ok_or("No source lyrics available to embed")?;
    let updated = write_into_file(
        store,
        &asset,
        &text,
        json!({"sourceHash":source_hash,"provider":current.document.provider,"credit":current.document.matched,"selectionNotice":current.selection_notice}),
    )
    .await?;
    Ok(json!({"saved":true,"assetId":updated.id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A short silent mono WAV.
    fn wav() -> Vec<u8> {
        let samples = 800_u32;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + samples * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        for field in [1_u16, 1] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        for field in [2_u16, 16] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.extend(b"data");
        bytes.extend((samples * 2).to_le_bytes());
        bytes.resize(bytes.len() + samples as usize * 2, 0);
        bytes
    }

    fn files(directory: &std::path::Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Registers `bytes` as a managed file and asks for lyrics to be written into it.
    async fn failed_write(name: &str, bytes: &[u8], ffprobe: Option<&str>) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let music = root.join("music");
        std::fs::create_dir(&music).unwrap();
        let path = music.join(name);
        std::fs::write(&path, bytes).unwrap();
        let store = burrata_engine::storage_open::open_store(&root.join("library.sqlite")).unwrap();
        let mut settings = store.settings().unwrap();
        settings.music_directory = music.to_string_lossy().into_owned();
        if let Some(ffprobe) = ffprobe {
            settings.ffprobe_path = root.join(ffprobe).to_string_lossy().into_owned();
        }
        store.save_settings(&settings).unwrap();
        let track = burrata_core::models::Track {
            id: "local:made-up".into(),
            provider: "local".into(),
            provider_id: "made-up".into(),
            source_url: "local:made-up".into(),
            artist: "Made Up Artist".into(),
            title: "Made Up Song".into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let asset = crate::local_import::imported_asset(
            &path,
            format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes)),
            track,
        );
        store.save_asset(&asset).unwrap();

        let written = write_into_file(&store, &asset, "[00:00.01]Made up line", json!({})).await;

        assert!(written.is_err(), "{name}: the write was meant to fail");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
        assert_eq!(
            files(&music)
                .iter()
                .filter(|f| *f != ".burrata-staging")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_file_no_tag_can_be_written_to_stays_as_it_was() {
        failed_write("broken.mp3", b"not audio at all", None).await;
    }

    #[tokio::test]
    async fn a_failure_after_the_tag_is_written_leaves_the_original() {
        failed_write("song.wav", &wav(), Some("no-such-ffprobe")).await;
    }
}
