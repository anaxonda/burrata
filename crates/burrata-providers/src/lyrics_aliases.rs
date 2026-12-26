//! Recording-scoped lyric search variants. Never transliterate names by guesswork.
use crate::{
    artist_credit_aliases,
    artists::{ArtistRef, ArtistService},
    lyrics::LyricsRequest,
    models::Track,
    Store,
};
use burrata_core::catalog_artist_proof::Proof;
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

const WORK_CACHE: &str = "lyrics.alias-work.musicbrainz.v1";
const RECORDING_CACHE: &str = "lyrics.alias-recording.musicbrainz.v1";
const PLAYBACK_RECORDING_CACHE_TTL: u64 = 24 * 60 * 60;
const RELEASE_TITLE_CACHE: &str = "playback.release-titles.musicbrainz.v1";
const RELEASE_TITLE_PAGE_LIMIT: usize = 4;
const RELEASE_TITLE_INCOMPLETE_TTL: u64 = 60 * 60;

fn recording_alias_names(raw: &Value) -> impl Iterator<Item = &str> {
    raw["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter(|alias| alias["type"].as_str() != Some("Search hint"))
        .filter_map(|alias| alias["name"].as_str())
}

/// Works the recording is a performance of (`inc=work-rels`).
fn linked_work_ids(raw: &Value) -> Vec<String> {
    raw["relations"]
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter(|relation| relation["type"].as_str() == Some("performance"))
        .filter_map(|relation| relation["work"]["id"].as_str())
        .filter(|id| artist_credit_aliases::valid_musicbrainz_recording_id(id))
        .map(str::to_owned)
        .collect()
}

/// Work title plus aliases (not search hints); only when the response is the requested work.
fn work_titles(work: &Value, id: &str) -> Vec<String> {
    if work["id"].as_str() != Some(id) {
        return Vec::new();
    }
    let mut titles = Vec::new();
    for title in work["title"]
        .as_str()
        .into_iter()
        .chain(recording_alias_names(work))
    {
        add(&mut titles, title, 6);
    }
    titles
}

fn ordered_artist_ids(raw: &Value) -> Option<Vec<&str>> {
    raw["artist-credit"]
        .as_array()?
        .iter()
        .map(|credit| credit["artist"]["id"].as_str())
        .collect()
}

fn recording_matches_occurrence(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    raw: &Value,
) -> bool {
    if occurrence.artist_ids.is_empty()
        || raw["id"].as_str() != Some(occurrence.recording_id.as_str())
        || !ordered_artist_ids(raw).is_some_and(|ids| {
            ids.into_iter()
                .eq(occurrence.artist_ids.iter().map(String::as_str))
        })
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
    let mut titles = cached_recording_titles(store, &occurrence);
    if !has_alternate_title(&occurrence, &titles) {
        if let Some(raw) = store
            .get_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id)
            .ok()
            .flatten()
        {
            if let Some(alternates) = release_track_titles(&occurrence, &raw) {
                titles = collect_playback_titles(
                    titles.iter().chain(&alternates).map(String::as_str),
                    4,
                );
            }
        }
    }
    PlaybackRecordingTitles {
        recording_id: occurrence.recording_id,
        titles,
    }
}

fn cached_recording_titles(
    store: &Store,
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
) -> Vec<String> {
    store
        .get_provider_cache(RECORDING_CACHE, &occurrence.recording_id)
        .ok()
        .flatten()
        .map_or_else(Vec::new, |raw| playback_titles(occurrence, &raw))
}

fn has_alternate_title(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    titles: &[String],
) -> bool {
    let source_key = playback_title_key(&occurrence.title);
    titles
        .iter()
        .any(|title| playback_title_key(title) != source_key)
}

fn release_track_titles(
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    raw: &Value,
) -> Option<Vec<String>> {
    let releases = raw["releases"].as_array()?;
    if releases.is_empty()
        || releases.len() > RELEASE_TITLE_PAGE_LIMIT
        || raw["release-offset"].as_u64() != Some(0)
        || raw["release-count"].as_u64() != Some(releases.len() as u64)
    {
        return None;
    }
    let source_key = playback_title_key(&occurrence.title)?;
    let mut release_ids = HashSet::new();
    let mut track_ids = HashSet::new();
    let mut source_found = false;
    let mut alternates = Vec::new();
    for release in releases {
        let release_id = release["id"]
            .as_str()
            .filter(|id| artist_credit_aliases::valid_musicbrainz_recording_id(id))?;
        if !release_ids.insert(release_id) {
            return None;
        }
        for medium in release["media"].as_array()? {
            for track in medium["tracks"].as_array().into_iter().flatten() {
                let recording = &track["recording"];
                if recording["id"].as_str() != Some(occurrence.recording_id.as_str()) {
                    continue;
                }
                let track_id = track["id"]
                    .as_str()
                    .filter(|id| artist_credit_aliases::valid_musicbrainz_recording_id(id))?;
                if !track_ids.insert(track_id) {
                    return None;
                }
                if !recording_matches_occurrence(occurrence, recording)
                    || !ordered_artist_ids(track).is_some_and(|ids| {
                        ids.into_iter()
                            .eq(occurrence.artist_ids.iter().map(String::as_str))
                    })
                    || !track["length"].as_u64().is_some_and(|length| {
                        (1..=86_400_000).contains(&length)
                            && (length as f64 / 1000.0 - occurrence.duration_seconds).abs() <= 2.0
                    })
                {
                    continue;
                }
                let Some(title) = track["title"].as_str() else {
                    continue;
                };
                if release_id == occurrence.release_id && track_id == occurrence.track_guid {
                    source_found =
                        playback_title_key(title).as_deref() == Some(source_key.as_str());
                } else if release_id != occurrence.release_id && release["status"] == "Official" {
                    alternates.push(title);
                }
            }
        }
    }
    source_found.then(|| {
        collect_playback_titles(
            alternates
                .into_iter()
                .filter(|title| playback_title_key(title).as_deref() != Some(source_key.as_str())),
            4,
        )
    })
}

fn release_title_page_is_over_limit(raw: &Value) -> bool {
    let Some(releases) = raw["releases"].as_array() else {
        return false;
    };
    let mut ids = HashSet::new();
    raw["release-offset"].as_u64() == Some(0)
        && releases.len() == RELEASE_TITLE_PAGE_LIMIT
        && raw["release-count"]
            .as_u64()
            .is_some_and(|count| count > releases.len() as u64)
        && releases.iter().all(|release| {
            release["media"].is_array()
                && release["id"].as_str().is_some_and(|id| {
                    artist_credit_aliases::valid_musicbrainz_recording_id(id) && ids.insert(id)
                })
        })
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
                    ("inc", "aliases+artist-credits+isrcs+work-rels".into()),
                ],
            )
            .await
        }),
    )
    .await
    .unwrap_or(Ok(()))?;
    if track.provenance["manualFields"]["title"] == true {
        return Ok(());
    }
    let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track)
    else {
        return Ok(());
    };
    // This is optional evidence under the existing discovery worker deadline.
    // Never fan out to individual releases or paginate a partial response.
    tokio::time::timeout(
        Duration::from_secs(2),
        cache_playback_release_titles_with(store, &occurrence, |recording_id| async move {
            crate::artist_alias_discovery::fetch(
                "https://musicbrainz.org/ws/2/release",
                &[
                    ("fmt", "json".into()),
                    ("recording", recording_id),
                    ("inc", "recordings+artist-credits+isrcs".into()),
                    ("limit", RELEASE_TITLE_PAGE_LIMIT.to_string()),
                ],
            )
            .await
        }),
    )
    .await
    .unwrap_or(Ok(()))
}

async fn cache_playback_release_titles_with<F>(
    store: &Store,
    occurrence: &artist_credit_aliases::VerifiedMusicBrainzOccurrence,
    fetch: impl FnOnce(String) -> F,
) -> Result<(), String>
where
    F: std::future::Future<Output = Result<Value, String>>,
{
    if has_alternate_title(occurrence, &cached_recording_titles(store, occurrence))
        || store
            .get_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id)?
            .is_some()
    {
        return Ok(());
    }
    let mut raw = fetch(occurrence.recording_id.clone()).await?;
    let ttl = if release_title_page_is_over_limit(&raw) {
        raw = serde_json::json!({"overLimit": true});
        RELEASE_TITLE_INCOMPLETE_TTL
    } else if release_track_titles(occurrence, &raw).is_some() {
        // Keep the complete page and exact matching rows for revalidation,
        // but discard the rest of each album's track listing.
        for release in raw["releases"].as_array_mut().into_iter().flatten() {
            for medium in release["media"].as_array_mut().into_iter().flatten() {
                if let Some(tracks) = medium["tracks"].as_array_mut() {
                    tracks.retain(|track| {
                        track["recording"]["id"].as_str() == Some(occurrence.recording_id.as_str())
                    });
                }
            }
        }
        PLAYBACK_RECORDING_CACHE_TTL
    } else {
        return Ok(());
    };
    store.set_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id, &raw, ttl)?;
    Ok(())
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

/// Verified title and artist-name variants for one track (credited spelling first). Shared by the
/// lyric request builder and native-title discovery.
pub struct Variants {
    pub titles: Vec<String>,
    pub artists: Vec<String>,
}

/// The MusicBrainz artist this track's single provider credit is linked to, when the link was
/// chosen by the user or proven by more than a unique name (matching releases, recordings,
/// direct references). More than one linked artist gives none.
fn linked_musicbrainz_artist(store: &Store, track: &Track) -> Option<String> {
    if track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
    {
        return None;
    }
    let [credit] = track.provenance["artistCredits"].as_array()?.as_slice() else {
        return None;
    };
    let source = ArtistRef {
        provider: credit["artist"]["provider"].as_str()?.to_owned(),
        id: credit["artist"]["id"].as_str()?.to_owned(),
    };
    if source.provider == "musicbrainz" {
        return None;
    }
    let ids = store
        .direct_artist_links(&source, "musicbrainz")
        .ok()?
        .into_iter()
        .filter(|(_, record)| {
            record
                .as_ref()
                .is_none_or(|record| !matches!(record.evidence, Proof::U { .. }))
        })
        .map(|(artist, _)| artist.id)
        .filter(|id| artist_credit_aliases::valid_musicbrainz_recording_id(id))
        .collect::<HashSet<_>>();
    let mut ids = ids.into_iter();
    let id = ids.next()?;
    ids.next().is_none().then_some(id)
}

pub async fn requests(
    store: &Store,
    service: &ArtistService,
    track: &Track,
    request: &LyricsRequest,
) -> Vec<LyricsRequest> {
    let variants = variants(store, service, track, request).await;
    combine(request, variants)
}

pub async fn variants(
    store: &Store,
    service: &ArtistService,
    track: &Track,
    request: &LyricsRequest,
) -> Variants {
    let mut titles = vec![request.track_name.clone()];
    let mut artists = vec![request.artist_name.clone()];
    let known = crate::search_names::cached_track_artist_names(store, track, &request.artist_name);
    for artist in crate::search_names::name_strings(&known) {
        add(&mut artists, &artist, 8);
    }
    // A verified single-artist identity whose profile is not cached yet: one bounded fetch of
    // its aliases, so native-script names are searched even without a verified recording.
    for id in crate::search_names::verified_artist_ids(store, track) {
        if crate::search_names::cached_profile(store, &id).is_some() {
            continue;
        }
        if let Ok(Ok(profile)) = tokio::time::timeout(
            Duration::from_secs(2),
            service.json_for_metadata(
                "musicbrainz",
                &format!("artist/{id}?inc=aliases"),
                "lyrics.alias-artist.musicbrainz.v1",
                &id,
                None,
            ),
        )
        .await
        {
            if profile["id"].as_str() != Some(id.as_str()) {
                continue;
            }
            for name in crate::search_names::musicbrainz_artist_names(
                &request.artist_name,
                &profile,
                crate::search_names::Identity::Verified,
            ) {
                add(&mut artists, &name.name, 8);
            }
        }
    }
    // An artist identity already linked to the track's provider artist: its MusicBrainz names.
    if let Some(id) = linked_musicbrainz_artist(store, track) {
        let profile = match crate::search_names::cached_profile(store, &id) {
            Some(profile) => Some(profile),
            None => tokio::time::timeout(
                Duration::from_secs(2),
                service.json_for_metadata(
                    "musicbrainz",
                    &format!("artist/{id}?inc=aliases"),
                    "lyrics.alias-artist.musicbrainz.v1",
                    &id,
                    None,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok),
        };
        if let Some(profile) = profile.filter(|profile| profile["id"].as_str() == Some(&id)) {
            for name in crate::search_names::musicbrainz_artist_names(
                &request.artist_name,
                &profile,
                crate::search_names::Identity::Verified,
            ) {
                add(&mut artists, &name.name, 8);
            }
        }
    }
    // Alternate-release titles already retained for playback matching (cache only).
    for title in cached_playback_titles(store, track).titles() {
        add(&mut titles, title, 4);
    }
    // The track's own MusicBrainz artist credit (album or catalog row): one bounded, cached
    // alias fetch, so aliases do not depend on earlier discovery.
    if let Some((id, _)) = crate::search_names::requested_artist(track) {
        let profile = match crate::search_names::cached_profile(store, &id) {
            Some(profile) => Some(profile),
            None => tokio::time::timeout(
                Duration::from_secs(2),
                service.json_for_metadata(
                    "musicbrainz",
                    &format!("artist/{id}?inc=aliases"),
                    "lyrics.alias-artist.musicbrainz.v1",
                    &id,
                    None,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok),
        };
        if let Some(profile) = profile {
            for name in
                crate::search_names::requested_artist_names(track, &request.artist_name, &profile)
            {
                add(&mut artists, &name.name, 8);
            }
        }
    }
    if let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track) {
        if let Ok(Ok(raw)) = tokio::time::timeout(
            Duration::from_secs(3),
            service.json_for_metadata(
                "musicbrainz",
                &format!(
                    "recording/{}?inc=aliases+artist-credits+isrcs+work-rels",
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
                for work_id in linked_work_ids(&raw).into_iter().take(2) {
                    if let Ok(Ok(work)) = tokio::time::timeout(
                        Duration::from_secs(2),
                        service.json_for_metadata(
                            "musicbrainz",
                            &format!("work/{work_id}?inc=aliases"),
                            WORK_CACHE,
                            &work_id,
                            None,
                        ),
                    )
                    .await
                    {
                        for title in work_titles(&work, &work_id) {
                            add(&mut titles, &title, 6);
                        }
                    }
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
    Variants { titles, artists }
}

pub fn combine(request: &LyricsRequest, variants: Variants) -> Vec<LyricsRequest> {
    let Variants { titles, artists } = variants;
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

    fn japanese_release_title_page() -> (artist_credit_aliases::VerifiedMusicBrainzOccurrence, Value)
    {
        let occurrence = artist_credit_aliases::VerifiedMusicBrainzOccurrence {
            release_id: "6094de4d-b21c-4afb-a933-8aff1cf2a332".into(),
            recording_id: "75a1156e-6612-48cb-840a-6503f8a24451".into(),
            track_guid: "413cbe03-9f9e-30f2-a9d7-caa33187b35b".into(),
            title: "上を向いて歩こう".into(),
            duration_seconds: 185.0,
            artist_ids: vec!["ec79fc88-5258-48c5-8a58-c06419911e01".into()],
            isrcs: vec![],
        };
        let release = |id: &str, track_id: &str, title: &str, status: &str| {
            let credits = json!([{"artist": {"id": occurrence.artist_ids[0]}}]);
            json!({"id": id, "status": status, "media": [{"tracks": [{
                "id": track_id, "title": title, "length": 185000, "artist-credit": credits,
                "recording": {"id": occurrence.recording_id, "title": occurrence.title,
                    "artist-credit": credits, "length": 185000, "isrcs": []}
            }]}]})
        };
        let page = json!({"release-offset": 0, "release-count": 3, "releases": [
            release(&occurrence.release_id, &occurrence.track_guid, &occurrence.title, "Official"),
            release("0c97ce63-edd3-3335-8765-e554510f4ce5", "ef9cb64d-4460-316f-8ebb-3a4c11ea1256", "Sukiyaki", "Official"),
            release("03ba6323-fdec-490d-bc1a-78e9c7f9d489", "15e7765e-fa6a-3951-8a83-7d193cc7d657", "Ue o muite arukō", "Pseudo-Release"),
        ]});
        (occurrence, page)
    }

    #[test]
    fn official_release_title_requires_complete_exact_recording_browse() {
        let (occurrence, page) = japanese_release_title_page();
        assert_eq!(
            release_track_titles(&occurrence, &page),
            Some(vec!["Sukiyaki".into()])
        );
        for (pointer, replacement) in [
            ("/release-count", json!(4)),
            ("/release-offset", json!(1)),
            (
                "/releases/0/media/0/tracks/0/id",
                json!("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
            ),
        ] {
            let mut changed = page.clone();
            *changed.pointer_mut(pointer).unwrap() = replacement;
            assert_eq!(
                release_track_titles(&occurrence, &changed),
                None,
                "{pointer}"
            );
        }
        for (pointer, replacement) in [
            ("/recording/id", Value::Null),
            (
                "/recording/id",
                json!("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
            ),
            ("/recording/artist-credit/0/artist/id", json!("other")),
            ("/artist-credit/0/artist/id", json!("other")),
            ("/length", json!(188000)),
            ("/recording/length", json!(182000)),
            ("/title", json!("Sukiyaki (Live)")),
        ] {
            let mut changed = page.clone();
            *changed["releases"][1]["media"][0]["tracks"][0]
                .pointer_mut(pointer)
                .unwrap() = replacement;
            assert_eq!(
                release_track_titles(&occurrence, &changed),
                Some(vec![]),
                "{pointer}"
            );
        }
    }

    #[tokio::test]
    async fn release_title_browse_reuses_complete_evidence_and_does_not_retry() {
        let (occurrence, page) = japanese_release_title_page();
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&dir.path().join("release-titles.sqlite")).unwrap();
        let requests = std::cell::Cell::new(0);
        let result = cache_playback_release_titles_with(&store, &occurrence, |_| async {
            requests.set(requests.get() + 1);
            Err("unavailable".into())
        })
        .await;
        assert!(result.is_err());
        assert_eq!(requests.get(), 1);
        assert!(store
            .get_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id)
            .unwrap()
            .is_none());

        let mut page = page;
        page["releases"][1]["media"][0]["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"title": "Unrelated album track", "recording": {"id": "other"}}));
        let expected_id = occurrence.recording_id.clone();
        cache_playback_release_titles_with(&store, &occurrence, |id| async move {
            assert_eq!(id, expected_id);
            Ok(page)
        })
        .await
        .unwrap();
        let cached = store
            .get_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            cached["releases"][1]["media"][0]["tracks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            release_track_titles(&occurrence, &cached),
            Some(vec!["Sukiyaki".into()])
        );
        cache_playback_release_titles_with(&store, &occurrence, |_| async {
            panic!("a cached complete page must avoid another request")
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn over_limit_release_page_is_negative_cached_without_refetching() {
        let (occurrence, mut page) = japanese_release_title_page();
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("incomplete.sqlite")).unwrap();
        page["release-count"] = json!(5);
        page["releases"].as_array_mut().unwrap().push(json!({
            "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "media": []
        }));
        cache_playback_release_titles_with(&store, &occurrence, |_| async move { Ok(page) })
            .await
            .unwrap();
        let cached = store
            .get_provider_cache(RELEASE_TITLE_CACHE, &occurrence.recording_id)
            .unwrap()
            .unwrap();
        assert_eq!(cached, json!({"overLimit": true}));
        assert_eq!(release_track_titles(&occurrence, &cached), None);
        cache_playback_release_titles_with(&store, &occurrence, |_| async {
            panic!("a structurally valid over-limit page must not trigger another request")
        })
        .await
        .unwrap();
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

    #[test]
    fn work_titles_come_from_performance_relations_of_the_requested_work_only() {
        let id = "11111111-2222-3333-4444-555555555555";
        let raw = json!({"relations":[
            {"type":"performance","work":{"id": id}},
            {"type":"producer","work":{"id":"99999999-2222-3333-4444-555555555555"}}]});
        assert_eq!(linked_work_ids(&raw), vec![id.to_owned()]);
        let work = json!({"id": id, "title":"Red Dragonfly", "aliases":[
            {"name":"고추잠자리","locale":"ko"},{"name":"hint","type":"Search hint"}]});
        assert_eq!(work_titles(&work, id), vec!["Red Dragonfly", "고추잠자리"]);
        assert!(work_titles(&work, "99999999-2222-3333-4444-555555555555").is_empty());
    }

    #[test]
    fn only_a_proven_or_chosen_link_lends_another_artists_names() {
        use crate::storage::artist_links::Decision;
        let temp = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&temp.path().join("linked-lyrics.sqlite")).unwrap();
        let spotify = |id: &str| ArtistRef {
            provider: "spotify".into(),
            id: id.into(),
        };
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: "f1fa5a60-33f7-42fb-8c59-de7a0765e6d0".into(),
        };
        let mut track = Track::default();
        track.provenance = serde_json::json!({"artistCredits":[
            {"artist":{"provider":"spotify","id":"chosen"}}]});
        assert_eq!(linked_musicbrainz_artist(&store, &track), None);
        store
            .set_artist_override(&spotify("chosen"), &mb, Decision::Link)
            .unwrap();
        assert_eq!(
            linked_musicbrainz_artist(&store, &track).as_deref(),
            Some(mb.id.as_str())
        );
        // A link that rests on a unique name only lends nothing.
        let unique = Proof::U {
            reason: "unique_name_and_mb_anchor".into(),
        };
        let other = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        assert!(store
            .save_auto_artist_link(&spotify("nameonly"), &other, &unique, "test")
            .unwrap());
        track.provenance["artistCredits"][0]["artist"]["id"] = "nameonly".into();
        assert_eq!(linked_musicbrainz_artist(&store, &track), None);
        track.provenance["artistCredits"][0]["artist"]["id"] = "chosen".into();
        track.provenance["manualFields"]["artist"] = true.into();
        assert_eq!(linked_musicbrainz_artist(&store, &track), None);
    }
}
