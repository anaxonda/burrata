//! Saving from a public archive (a concert tape song or a 78 rpm side): that recording and no
//! other, fetched under the archive-only rule.

use super::{playback, Relisten};
use crate::archive78;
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

/// Whether songs of this provider are saved only from their own archive file.
pub fn own_source(provider: &str) -> bool {
    provider == playback::PROVIDER || provider == archive78::PROVIDER
}

/// The only source such a song can be saved from: itself.
pub fn candidate(track: &Track) -> Candidate {
    let record = track.provider == archive78::PROVIDER;
    let url = if record {
        // Each side has a page of its own.
        track.source_url.clone()
    } else {
        // The tape's page, with the song, so that no two songs share an address.
        let song = track.provider_id.rsplit('.').next().unwrap_or_default();
        url::Url::parse(&track.source_url)
            .ok()
            .map(|mut url| {
                url.query_pairs_mut().append_pair("track", song);
                url.to_string()
            })
            .unwrap_or_default()
    };
    Candidate {
        id: track.id.clone(),
        provider: track.provider.clone(),
        url,
        title: track.title.clone(),
        duration_seconds: track.duration_seconds,
        confidence: "exact".into(),
        score: 1.0,
        reasons: vec![if record {
            "This record's own transfer".into()
        } else {
            "This concert recording".into()
        }],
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

/// The song's own file, lossless when the archive has it, as the archive stores it.
pub async fn fetch(
    provider: &str,
    provider_id: &str,
    staging: &Path,
    mut cancel: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    if provider == archive78::PROVIDER {
        let lookup = archive78::default_fetch();
        let hop = playback::default_hop();
        let audio = tokio::select! {
            audio = archive78::audio(&lookup, &hop, provider_id, true) => audio?,
            _ = cancel.changed() => return Err("Cancelled".into()),
        };
        return save(audio.url, audio.codec, staging, cancel)
            .await
            .map_err(record_wording);
    }
    let relisten = Relisten::shared().map_err(|_| playback::UNREACHABLE)?;
    let audio = tokio::select! {
        audio = playback::original(relisten, provider_id) => audio.map_err(refusal)?,
        _ = cancel.changed() => return Err("Cancelled".into()),
    };
    save(audio.url, audio.codec, staging, cancel).await
}

/// The concert wording for the same refusal, said about a record.
fn record_wording(error: String) -> String {
    match error.as_str() {
        playback::NO_AUDIO => archive78::GONE.into(),
        playback::AUDIO_UNREACHABLE => archive78::UNREACHABLE.into(),
        playback::AUDIO_REFUSED => {
            "The record's audio address is not a trusted archive.org address.".into()
        }
        _ => error,
    }
}

async fn save(
    url: url::Url,
    codec: &str,
    staging: &Path,
    mut cancel: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let client = client()?;
    let mut response = tokio::select! {
        response = client.get(url).send() => response.map_err(|error| {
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
    let path = staging.join(format!("source.{codec}"));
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
