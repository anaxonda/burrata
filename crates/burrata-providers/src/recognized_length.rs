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
        .as_ref()
        .map(|isrc| format!("https://api.deezer.com/track/isrc:{isrc}"));
    let apple = identifiers.apple_music_url.as_deref().and_then(|url| {
        let url = url::Url::parse(url).ok()?;
        let id = url
            .query_pairs()
            .find(|(key, _)| key == "i")
            .map(|(_, id)| id.into_owned())
            .or_else(|| {
                let mut parts = url.path_segments()?;
                parts.any(|part| part == "song").then_some(())?;
                parts.next_back().map(str::to_owned)
            })?;
        (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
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

/// Seconds, or `None` when no catalog names this recording. A miss is asked again with the next
/// recognition; an answer is kept while the app runs.
pub async fn recognized_length(identifiers: &RecognitionIdentifiers) -> Option<f64> {
    static KNOWN: OnceLock<Mutex<HashMap<String, f64>>> = OnceLock::new();
    let known = || {
        KNOWN
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    let urls = catalog_urls(identifiers);
    if let Some(seconds) = urls.first().and_then(|url| known().get(url).copied()) {
        return Some(seconds);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    for url in &urls {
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
            let mut known = known();
            if known.len() >= CACHE_LIMIT {
                known.clear();
            }
            known.insert(urls[0].clone(), seconds);
            return Some(seconds);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
