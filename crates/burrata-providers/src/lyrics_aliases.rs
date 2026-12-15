//! Recording-scoped lyric search variants. Never transliterate names by guesswork.
use crate::{
    artist_credit_aliases, artists::ArtistService, lyrics::LyricsRequest, models::Track, Store,
};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
}

fn add(values: &mut Vec<String>, text: &str, limit: usize) {
    if values.len() < limit
        && valid(text)
        && !values
            .iter()
            .any(|old| crate::matching::normalize(old) == crate::matching::normalize(text))
    {
        values.push(text.to_owned());
    }
}

const RECORDING_CACHE: &str = "lyrics.alias-recording.musicbrainz.v1";
const PLAYBACK_RECORDING_CACHE_TTL: u64 = 24 * 60 * 60;

fn recording_alias_names(raw: &Value) -> impl Iterator<Item = &str> {
    raw["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter(|alias| alias["type"].as_str() != Some("Search hint"))
        .filter_map(|alias| alias["name"].as_str())
}

fn recording_matches_occurrence(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    raw: &Value,
) -> bool {
    let ids = raw["artist-credit"].as_array().and_then(|credits| {
        credits
            .iter()
            .map(|credit| credit["artist"]["id"].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
    });
    if occurrence.artist_ids.is_empty()
        || raw["id"].as_str() != Some(occurrence.recording_id.as_str())
        || ids.as_ref() != Some(&occurrence.artist_ids)
        || raw["length"].as_f64().is_none_or(|milliseconds| {
            !milliseconds.is_finite()
                || (milliseconds / 1000.0 - occurrence.duration_seconds).abs() > 2.0
        })
    {
        return false;
    }
    if !occurrence.isrcs.is_empty()
        && !raw["isrcs"].as_array().is_some_and(|codes| {
            codes
                .iter()
                .filter_map(Value::as_str)
                .filter_map(crate::recording_identity::normalize_isrc)
                .any(|code| occurrence.isrcs.contains(&code))
        })
    {
        return false;
    }
    true
}

fn recording_titles(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    raw: &Value,
) -> Vec<String> {
    if !recording_matches_occurrence(occurrence, raw) {
        return Vec::new();
    }
    let mut titles = Vec::new();
    for title in raw["title"]
        .as_str()
        .into_iter()
        .chain(recording_alias_names(raw))
    {
        add(&mut titles, title, 4);
    }
    titles
}

#[derive(Default)]
pub(crate) struct PlaybackRecordingTitles {
    pub(crate) recording_id: String,
    pub(crate) titles: Vec<String>,
}

impl PlaybackRecordingTitles {
    pub(crate) fn titles(&self) -> &[String] {
        &self.titles
    }

    pub(crate) fn matches(&self, recording_id: &str, candidate: &str) -> bool {
        self.recording_id == recording_id && contains_playback_title(&self.titles, candidate)
    }
}

/// Playback may reuse titles from the retained exact recording lookup. This
/// works only for a source anchored independently to the release occurrence.
pub(crate) fn cached_playback_titles(store: &Store, track: &Track) -> PlaybackRecordingTitles {
    if track.provenance["manualFields"]["title"] == true {
        return PlaybackRecordingTitles::default();
    }
    if track.provider == "spotify" {
        return crate::artist_alias_discovery::cached_spotify_playback_titles(store, track)
            .unwrap_or_default();
    }
    let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track)
    else {
        return PlaybackRecordingTitles::default();
    };
    let Some(raw) = store
        .get_provider_cache(RECORDING_CACHE, &occurrence.recording_id)
        .ok()
        .flatten()
    else {
        return PlaybackRecordingTitles::default();
    };
    let titles = playback_titles(&occurrence, &raw);
    PlaybackRecordingTitles {
        recording_id: occurrence.recording_id,
        titles,
    }
}

/// Prepare the same raw recording evidence used by lyrics during an exact
/// MusicBrainz occurrence's demand lookup. Use the discovery request budget
/// and leave time for the other playback evidence.
pub(crate) async fn discover_playback_titles(store: &Store, track: &Track) -> Result<(), String> {
    tokio::time::timeout(
        Duration::from_secs(2),
        cache_playback_recording_with(store, track, |recording_id| async move {
            let url = format!("https://musicbrainz.org/ws/2/recording/{recording_id}");
            crate::artist_alias_discovery::fetch(
                &url,
                &[
                    ("fmt", "json".into()),
                    ("inc", "aliases+artist-credits+isrcs".into()),
                ],
            )
            .await
        }),
    )
    .await
    .unwrap_or(Ok(()))
}

pub(crate) async fn cache_playback_recording_with<F>(
    store: &Store,
    track: &Track,
    fetch_recording: impl FnOnce(String) -> F,
) -> Result<(), String>
where
    F: std::future::Future<Output = Result<Value, String>>,
{
    if track.provenance["manualFields"]["title"] == true {
        return Ok(());
    }
    let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track)
    else {
        return Ok(());
    };
    if store
        .get_provider_cache(RECORDING_CACHE, &occurrence.recording_id)?
        .is_some()
    {
        return Ok(());
    }
    let raw = fetch_recording(occurrence.recording_id.clone()).await?;
    if !recording_titles(&occurrence, &raw).is_empty() {
        store.set_provider_cache(
            RECORDING_CACHE,
            &occurrence.recording_id,
            &raw,
            PLAYBACK_RECORDING_CACHE_TTL,
        )?;
    }
    Ok(())
}

fn playback_titles(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    raw: &Value,
) -> Vec<String> {
    if !recording_matches_occurrence(occurrence, raw) {
        return Vec::new();
    }
    collect_playback_titles(
        raw["title"]
            .as_str()
            .into_iter()
            .chain(recording_alias_names(raw)),
        4,
    )
}

pub(crate) fn explicit_playback_titles(raw: &Value) -> Vec<String> {
    collect_playback_titles(recording_alias_names(raw), 8)
}

fn collect_playback_titles<'a>(
    candidates: impl Iterator<Item = &'a str>,
    limit: usize,
) -> Vec<String> {
    let mut seen = HashSet::new();
    candidates
        .filter(|title| playback_title_key(title).is_some_and(|key| seen.insert(key)))
        .take(limit)
        .map(str::to_owned)
        .collect()
}

pub(crate) fn add_playback_title(titles: &mut Vec<String>, title: &str) {
    if titles.len() < 9
        && playback_title_key(title).is_some_and(|key| {
            !titles.iter().any(|previous| {
                crate::matching::normalize_title_ignoring_intraword_apostrophes(previous) == key
            })
        })
    {
        titles.push(title.to_owned());
    }
}

fn playback_title_key(title: &str) -> Option<String> {
    if !valid(title) || !safe_playback_title(title) {
        return None;
    }
    let key = crate::matching::normalize_title_ignoring_intraword_apostrophes(title);
    (!key.is_empty()).then_some(key)
}

pub(crate) fn safe_playback_title(title: &str) -> bool {
    let parsed = crate::recording_identity::parse_recording_text(title);
    !parsed.parsing_incomplete && parsed.annotations.is_empty()
}

pub(crate) fn contains_playback_title(titles: &[String], candidate: &str) -> bool {
    if !safe_playback_title(candidate) {
        return false;
    }
    let normalized = crate::matching::normalize_title_ignoring_intraword_apostrophes(candidate);
    !normalized.is_empty()
        && titles.iter().any(|title| {
            crate::matching::normalize_title_ignoring_intraword_apostrophes(title) == normalized
        })
}

fn artist_renderings(raw: &Value, profiles: &[Value]) -> Vec<String> {
    let Some(credits) = raw["artist-credit"].as_array() else {
        return Vec::new();
    };
    if credits.is_empty() || credits.len() > 16 {
        return Vec::new();
    }
    let mut choices = Vec::new();
    for (index, credit) in credits.iter().enumerate() {
        let Some(id) = credit["artist"]["id"].as_str() else {
            return Vec::new();
        };
        let Some(name) = credit["name"]
            .as_str()
            .or(credit["artist"]["name"].as_str())
            .filter(|name| valid(name))
        else {
            return Vec::new();
        };
        let Some(join) = artist_credit_aliases::verified_musicbrainz_joinphrase(
            credit,
            index + 1 == credits.len(),
        ) else {
            return Vec::new();
        };
        let mut names = vec![name.to_owned()];
        for profile in profiles
            .iter()
            .filter(|profile| profile["id"].as_str() == Some(id))
        {
            if let Some(canonical) = profile["name"].as_str() {
                add(&mut names, canonical, 8);
            }
            for alias in profile["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .filter(|alias| alias["type"].as_str() != Some("Search hint"))
            {
                if let Some(name) = alias["name"].as_str() {
                    add(&mut names, name, 8);
                }
            }
        }
        choices.push((names, join.to_owned()));
    }
    let mut result = Vec::new();
    let render = |replace: Option<(usize, &str)>| {
        choices
            .iter()
            .enumerate()
            .map(|(i, (names, join))| {
                format!(
                    "{}{}",
                    replace
                        .filter(|(index, _)| *index == i)
                        .map(|(_, name)| name)
                        .unwrap_or(&names[0]),
                    join
                )
            })
            .collect::<String>()
    };
    add(&mut result, &render(None), 8);
    for (index, (names, _)) in choices.iter().enumerate() {
        for name in names.iter().skip(1) {
            add(&mut result, &render(Some((index, name))), 8);
        }
    }
    result
}

pub async fn requests(
    store: &Store,
    service: &ArtistService,
    track: &Track,
    request: &LyricsRequest,
) -> Vec<LyricsRequest> {
    let mut titles = vec![request.track_name.clone()];
    let mut artists = vec![request.artist_name.clone()];
    for artist in artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
        .search_artist_candidates()
    {
        add(&mut artists, &artist, 8);
    }
    if let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track) {
        if let Ok(Ok(raw)) = tokio::time::timeout(
            Duration::from_secs(3),
            service.json_for_metadata(
                "musicbrainz",
                &format!(
                    "recording/{}?inc=aliases+artist-credits+isrcs",
                    occurrence.recording_id
                ),
                RECORDING_CACHE,
                &occurrence.recording_id,
                None,
            ),
        )
        .await
        {
            let verified_titles = recording_titles(&occurrence, &raw);
            if !verified_titles.is_empty() {
                for title in verified_titles {
                    add(&mut titles, &title, 4);
                }
                let mut profiles = Vec::new();
                for id in occurrence.artist_ids.iter().take(2) {
                    if let Ok(Ok(profile)) = tokio::time::timeout(
                        Duration::from_secs(2),
                        service.json_for_metadata(
                            "musicbrainz",
                            &format!("artist/{id}?inc=aliases"),
                            "lyrics.alias-artist.musicbrainz.v1",
                            id,
                            None,
                        ),
                    )
                    .await
                    {
                        profiles.push(profile);
                    }
                }
                for artist in artist_renderings(&raw, &profiles) {
                    add(&mut artists, &artist, 8);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for title in titles {
        for artist in &artists {
            if seen.insert((
                crate::matching::normalize(&title),
                crate::matching::normalize(artist),
            )) {
                result.push(LyricsRequest {
                    track_name: title.clone(),
                    artist_name: artist.clone(),
                    album_name: request.album_name.clone(),
                    duration_seconds: request.duration_seconds,
                });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recording_aliases_require_the_same_recording_credits_and_runtime() {
        let occurrence = artist_credit_aliases::VerifiedMusicBrainzOccurrence {
            release_id: "release".into(),
            recording_id: "recording".into(),
            track_guid: "track".into(),
            title: "Kalimankou Denkou".into(),
            duration_seconds: 310.0,
            artist_ids: vec!["choir".into()],
            isrcs: vec!["BGABC1234567".into()],
        };
        let raw = json!({"id":"recording", "title":"Kalimankou Denkou", "length":310000,
            "artist-credit":[{"artist":{"id":"choir"}}], "isrcs":["BGABC1234567"],
            "aliases":[{"name":"Калиманку Денку"},{"name":"ignore me","type":"Search hint"}]});
        assert_eq!(
            recording_titles(&occurrence, &raw),
            vec!["Kalimankou Denkou", "Калиманку Денку"]
        );
        for (field, value) in [
            ("id", json!("other")),
            ("length", json!(320000)),
            ("isrcs", json!(["BGABC1234568"])),
            (
                "artist-credit",
                json!([{"artist":{"id":"choir"}}, {"artist":{}}]),
            ),
        ] {
            let mut changed = raw.clone();
            changed[field] = value;
            assert!(
                recording_titles(&occurrence, &changed).is_empty(),
                "{field}"
            );
        }
    }

    #[test]
    fn playback_requires_explicit_cross_script_titles_from_the_bound_recording() {
        for (title, alias, near) in [
            ("Kalimankou Denkou", "Калиманку Денку", "Калиманку Денко"),
            ("Sakura", "さくら", "サクラ"),
            ("El Hob", "الحُب", "الحب"),
            ("Bam Haneul", "밤하늘", "밤바다"),
            ("Neela Aasman", "नीला आसमान", "निला आसमान"),
        ] {
            let mut occurrence = artist_credit_aliases::VerifiedMusicBrainzOccurrence {
                release_id: "release".into(),
                recording_id: "recording".into(),
                track_guid: "track".into(),
                title: title.into(),
                duration_seconds: 90.0,
                artist_ids: vec!["artist".into()],
                isrcs: vec!["BGABC1234567".into()],
            };
            let raw = json!({
                "id":"recording", "title":title, "length":90000,
                "artist-credit":[{"artist":{"id":"artist"}}],
                "isrcs":["BGABC1234567"],
                "aliases":[
                    {"name":alias},
                    {"name":near,"type":"Search hint"},
                    {"name":format!("{alias} (Live)")},
                ],
            });
            let titles = PlaybackRecordingTitles {
                recording_id: occurrence.recording_id.clone(),
                titles: playback_titles(&occurrence, &raw),
            };
            assert!(titles.matches("recording", alias));
            assert!(!titles.matches("recording", near));
            assert!(!titles.matches("recording", &format!("{alias} (Live)")));
            assert!(!titles.matches("different-occurrence-recording", alias));
            occurrence.recording_id = "different-occurrence-recording".into();
            assert!(playback_titles(&occurrence, &raw).is_empty());
        }
    }

    #[test]
    fn playback_filters_and_compares_thai_aliases_before_the_title_limit() {
        let occurrence = artist_credit_aliases::VerifiedMusicBrainzOccurrence {
            release_id: "release".into(),
            recording_id: "recording".into(),
            track_guid: "track".into(),
            title: "Khuen Fon Tok".into(),
            duration_seconds: 180.0,
            artist_ids: vec!["artist".into()],
            isrcs: vec!["THABC1234567".into()],
        };
        let raw = json!({
            "id":"recording", "title":"Khuen Fon Tok", "length":180000,
            "artist-credit":[{"artist":{"id":"artist"}}], "isrcs":["THABC1234567"],
            "aliases":[
                {"name":"Khuen Fon Tok (Live)"},
                {"name":"Khuen Fon Tok (Cover)"},
                {"name":"Khuen Fon Tok (Radio Edit)"},
                {"name":"คืนฝนพรำ","type":"Search hint"},
                {"name":"คืนฝนตก"},
                {"name":"คืนฝนตก ★"},
                {"name":"คืนฝนตก ☆"},
                {"name":"คืนฝันตก","type":"Search hint"},
            ],
        });
        assert_eq!(
            recording_titles(&occurrence, &raw),
            [
                "Khuen Fon Tok",
                "Khuen Fon Tok (Live)",
                "Khuen Fon Tok (Cover)",
                "Khuen Fon Tok (Radio Edit)"
            ]
        );
        let titles = playback_titles(&occurrence, &raw);
        assert_eq!(titles, ["Khuen Fon Tok", "คืนฝนตก", "คืนฝนตก ★", "คืนฝนตก ☆"]);
        assert!(contains_playback_title(&titles, "คืนฝนตก"));
        assert!(!contains_playback_title(&titles, "คืนฝนพรำ"));
        assert!(!contains_playback_title(&titles, "คืนฝันตก"));
        assert!(!contains_playback_title(&titles, "คืนฝนต๊ก"));
        assert!(!contains_playback_title(&titles, "คืนฝนตก (Live)"));
        assert_eq!(explicit_playback_titles(&raw).as_slice(), &titles[1..]);
    }

    #[test]
    fn artist_aliases_keep_guests_and_ignore_other_artist_profiles() {
        let raw = json!({"artist-credit":[
            {"name":"Choir","artist":{"id":"choir"},"joinphrase":" feat. "},
            {"name":"Guest","artist":{"id":"guest"},"joinphrase":""}]});
        let profiles = vec![
            json!({"id":"choir","aliases":[{"name":"Хор"}]}),
            json!({"id":"other","aliases":[{"name":"Wrong choir"}]}),
        ];
        let variants = artist_renderings(&raw, &profiles);
        assert!(variants.contains(&"Хор feat. Guest".to_owned()));
        assert!(variants.iter().all(|name| name.ends_with(" feat. Guest")));
        assert!(!variants.iter().any(|name| name.contains("Wrong")));
    }
}
