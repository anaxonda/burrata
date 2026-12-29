//! The length of a recognized recording, from the catalog entry the recognition itself names.
//! Never guessed from artist and title: another version has another length.
use burrata_core::recording_identity::RecognitionIdentifiers;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};

const CACHE_LIMIT: usize = 256;

fn catalog_urls(identifiers: &RecognitionIdentifiers) -> Vec<String> {
    let deezer = identifiers
        .isrc
        .as_deref()
        .and_then(burrata_core::recording_identity::normalize_isrc)
        .map(|isrc| format!("https://api.deezer.com/track/isrc:{isrc}"));
    let apple = identifiers.apple_music_url.as_deref().and_then(|url| {
        let url = url::Url::parse(url).ok()?;
        if url.scheme() != "https" || url.host_str() != Some("music.apple.com") {
            return None;
        }
        let id = url
            .query_pairs()
            .find(|(key, _)| key == "i")
            .map(|(_, id)| id.into_owned())
            .or_else(|| {
                let mut parts = url.path_segments()?;
                parts.any(|part| part == "song").then_some(())?;
                parts.next_back().map(str::to_owned)
            })?;
        (!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()))
            .then(|| format!("https://itunes.apple.com/lookup?id={id}"))
    });
    deezer.into_iter().chain(apple).collect()
}

fn length(body: &Value) -> Option<f64> {
    body["duration"]
        .as_f64()
        .or_else(|| {
            body["results"][0]["trackTimeMillis"]
                .as_f64()
                .map(|ms| ms / 1000.0)
        })
        .filter(|seconds| (1.0..=3600.0).contains(seconds))
}

type Entry = (Option<f64>, std::time::Instant);
fn cache() -> std::sync::MutexGuard<'static, HashMap<String, Entry>> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    KNOWN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn cached(identifiers: &RecognitionIdentifiers) -> Option<f64> {
    cache().get(catalog_urls(identifiers).first()?)?.0
}

pub(crate) type Lookup =
    futures_util::future::Shared<futures_util::future::BoxFuture<'static, Option<f64>>>;

pub(crate) fn lookup(track: &crate::models::Track) -> Option<Lookup> {
    use futures_util::FutureExt;
    if track.provider != "radio_song"
        || track
            .duration_seconds
            .is_some_and(|d| d.is_finite() && d > 0.)
    {
        return None;
    }
    let mut ids: RecognitionIdentifiers =
        serde_json::from_value(track.provenance["recognitionIdentifiers"].clone())
            .unwrap_or_default();
    if let Some(isrc) = track
        .isrc
        .as_deref()
        .and_then(burrata_core::recording_identity::normalize_isrc)
    {
        if ids
            .isrc
            .as_deref()
            .and_then(burrata_core::recording_identity::normalize_isrc)
            .is_some_and(|other| other != isrc)
        {
            return None;
        }
        ids.isrc = Some(isrc);
    }
    catalog_urls(&ids).first()?;
    Some(
        async move { recognized_length(&ids).await }
            .boxed()
            .shared(),
    )
}

/// Share the radio clock's answer. Briefly cache misses across startup retries.
pub async fn recognized_length(identifiers: &RecognitionIdentifiers) -> Option<f64> {
    let urls = catalog_urls(identifiers);
    let key = urls.first()?;
    let read = || {
        cache()
            .get(key)
            .copied()
            .filter(|(d, at)| d.is_some() || at.elapsed() < Duration::from_secs(60))
            .map(|entry| entry.0)
    };
    if let Some(answer) = read() {
        return answer;
    }
    static TURNS: OnceLock<Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let turn = {
        let mut turns = TURNS.get_or_init(Default::default).lock().ok()?;
        turns.retain(|_, v| std::sync::Arc::strong_count(v) > 1);
        turns.entry(key.clone()).or_default().clone()
    };
    let _guard = tokio::time::timeout(Duration::from_secs(2), turn.lock())
        .await
        .ok()?;
    if let Some(answer) = read() {
        return answer;
    }
    let answer = tokio::time::timeout(Duration::from_secs(2), fetch(&urls))
        .await
        .ok()
        .flatten();
    let mut known = cache();
    if known.len() >= CACHE_LIMIT {
        known.clear();
    }
    known.insert(key.clone(), (answer, std::time::Instant::now()));
    answer
}

async fn fetch(urls: &[String]) -> Option<f64> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(1))
        .build()
        .ok()?;
    for url in urls {
        let Ok(response) = client.get(url).send().await else {
            continue;
        };
        if !response.status().is_success()
            || response.content_length().is_some_and(|n| n > 512 * 1024)
        {
            continue;
        }
        let Ok(body) = response.json::<Value>().await else {
            continue;
        };
        if let Some(seconds) = length(&body) {
            return Some(seconds);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn radio_saves_and_replays_the_clock_length_by_recording_code() {
        let station = crate::radio::get_radio_stations().remove(0);
        let ids = RecognitionIdentifiers {
            isrc: Some("GBXYZ2600099".into()),
            ..Default::default()
        };
        let metadata = crate::radio::RadioTrackMetadata {
            identifiers: Some(ids.clone()),
            station_id: station.id.clone(),
            artist: "A".into(),
            title: "Song".into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: String::new(),
            observed_at: None,
            metadata_confidence: "SongRec".into(),
        };
        let mut old = crate::radio::radio_song_track(&station, &metadata);
        assert_eq!(old.duration_seconds, None);
        cache().insert(
            catalog_urls(&ids).remove(0),
            (Some(213.), std::time::Instant::now()),
        );
        let answer = lookup(&old).unwrap();
        assert_eq!(
            tokio::join!(answer.clone(), answer),
            (Some(213.), Some(213.))
        );
        old.isrc = None;
        assert_eq!(lookup(&old).unwrap().await, Some(213.));
        old.isrc = Some("GBXYZ2600098".into());
        assert!(lookup(&old).is_none());
        let new = crate::radio::radio_song_track(&station, &metadata);
        assert_eq!(new.duration_seconds, Some(213.));
        assert!(lookup(&new).is_none());
    }

    #[test]
    fn only_the_named_recording_is_looked_up() {
        let ids = |isrc: Option<&str>, apple: Option<&str>| RecognitionIdentifiers {
            isrc: isrc.map(str::to_owned),
            shazam_id: Some("1".into()),
            apple_music_url: apple.map(str::to_owned),
        };
        assert_eq!(
            catalog_urls(&ids(
                Some("GBAAA0000001"),
                Some("https://music.apple.com/fr/album/x/12?i=34")
            )),
            [
                "https://api.deezer.com/track/isrc:GBAAA0000001",
                "https://itunes.apple.com/lookup?id=34"
            ]
        );
        assert_eq!(
            catalog_urls(&ids(None, Some("https://music.apple.com/us/song/x/56"))),
            ["https://itunes.apple.com/lookup?id=56"]
        );
        assert!(catalog_urls(&ids(None, None)).is_empty());
        assert_eq!(length(&json!({"duration": 231})), Some(231.0));
        assert_eq!(
            length(&json!({"results":[{"trackTimeMillis": 200_500}]})),
            Some(200.5)
        );
        assert_eq!(length(&json!({"error":{"code":800}})), None);
        assert_eq!(length(&json!({"duration": 0})), None);
    }
}
