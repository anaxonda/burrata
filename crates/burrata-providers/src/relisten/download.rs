//! Saving a tape song: that recording and no other, fetched under the archive-only rule.

use super::{playback, Relisten};
use burrata_core::{
    audio_source::TransportPolicy,
    models::{Candidate, Track},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, sync::watch};

const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The only source a concert song can be saved from: itself.
pub fn candidate(track: &Track) -> Candidate {
    // The tape's page, with the song, so that no two songs share an address.
    let song = track.provider_id.rsplit('.').next().unwrap_or_default();
    let url = url::Url::parse(&track.source_url)
        .ok()
        .map(|mut url| {
            url.query_pairs_mut().append_pair("track", song);
            url.to_string()
        })
        .unwrap_or_default();
    Candidate {
        id: track.id.clone(),
        provider: playback::PROVIDER.into(),
        url,
        title: track.title.clone(),
        duration_seconds: track.duration_seconds,
        confidence: "exact".into(),
        score: 1.0,
        reasons: vec!["This concert recording".into()],
        ..Default::default()
    }
}

#[cfg(any(test, feature = "test-support"))]
static TEST_ARCHIVE: std::sync::Mutex<Option<(std::net::SocketAddr, Vec<u8>)>> =
    std::sync::Mutex::new(None);

/// A synthetic archive server for tests: its address and certificate. The address rule and
/// the redirect rule stay in force.
#[cfg(any(test, feature = "test-support"))]
pub fn set_test_archive(address: std::net::SocketAddr, certificate: Vec<u8>) {
    *TEST_ARCHIVE.lock().unwrap() = Some((address, certificate));
}

fn client() -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder()
        .user_agent(concat!("Burrata/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30));
    #[allow(unused_mut)]
    let mut builder = crate::restrict_client!(reqwest, TransportPolicy::ArchiveOnly, builder);
    #[cfg(any(test, feature = "test-support"))]
    if let Some((address, certificate)) = TEST_ARCHIVE.lock().unwrap().clone() {
        builder = builder
            .resolve("archive.org", address)
            .resolve("ia801.us.archive.org", address)
            .add_root_certificate(
                reqwest::Certificate::from_pem(&certificate).map_err(|e| e.to_string())?,
            );
    }
    builder
        .build()
        .map_err(|_| playback::AUDIO_UNREACHABLE.into())
}

/// The tape's own file, lossless when the tape has it, as the archive stores it.
pub async fn fetch(
    provider_id: &str,
    staging: &Path,
    mut cancel: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let relisten = Relisten::shared().map_err(|_| playback::UNREACHABLE)?;
    let audio = tokio::select! {
        audio = playback::original(relisten, provider_id) => audio.map_err(refusal)?,
        _ = cancel.changed() => return Err("Cancelled".into()),
    };
    let client = client()?;
    let mut response = tokio::select! {
        response = client.get(audio.url).send() => response.map_err(|error| {
            if error.is_redirect() {
                playback::AUDIO_REFUSED
            } else {
                playback::AUDIO_UNREACHABLE
            }
        })?,
        _ = cancel.changed() => return Err("Cancelled".into()),
    };
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(playback::ARCHIVE_REFUSED.into()),
        404 | 410 => return Err(playback::NO_AUDIO.into()),
        _ => return Err(playback::AUDIO_UNREACHABLE.into()),
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_BYTES)
    {
        return Err("Audio file exceeds 2 GB limit".into());
    }
    let path = staging.join(format!("source.{}", audio.codec));
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| e.to_string())?;
    let mut size = 0;
    loop {
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk.map_err(|_| playback::AUDIO_UNREACHABLE)?,
            _ = cancel.changed() => return Err("Cancelled".into()),
        };
        let Some(bytes) = chunk else { break };
        size += bytes.len() as u64;
        if size > MAX_BYTES {
            return Err("Audio file exceeds 2 GB limit".into());
        }
        file.write_all(&bytes).await.map_err(|e| e.to_string())?;
    }
    file.sync_all().await.map_err(|e| e.to_string())?;
    Ok(path)
}

fn refusal(error: &str) -> String {
    if error == playback::AUDIO_FORBIDDEN {
        playback::ARCHIVE_REFUSED.into()
    } else {
        error.into()
    }
}
