//! Gather retained recording evidence for every consumer of the policy evaluator.
//! These scoped variants are inputs to one evaluator, never independent gates.
use crate::{
    models::{Candidate, Track},
    recording_match::{
        self, Comparison, MatchAction, MatchAssessment, MatchLevel, MatchRelationship, MatchStage,
    },
    storage::Store,
};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

/// Reusable only within one matching operation. Cache profile query rows, not
/// inferred aliases or assessment decisions; the Store lookup still applies
/// the persisted profile expiry when each distinct name is first requested.
#[derive(Default)]
pub struct AssessmentContext {
    flexible_options: recording_match::FlexibleMatchingOptions,
    primary_credit_override: Option<Vec<String>>,
    /// Set for playback only: see [`names_only_assessment`].
    playback: bool,
    occurrence_titles: Option<(Track, crate::lyrics_aliases::PlaybackRecordingTitles)>,
    artist_profiles: ArtistProfileLookupMemo,
    search_identity: Option<(String, Arc<(Vec<String>, Vec<String>)>)>,
    verified_artist_aliases:
        HashMap<(String, String), crate::artist_credit_aliases::VerifiedPlaybackArtistAliases>,
}

#[derive(Default)]
struct ArtistProfileLookupMemo {
    by_query: HashMap<String, Arc<[Value]>>,
}

impl ArtistProfileLookupMemo {
    fn get_or_load(&mut self, name: &str, load: impl FnOnce() -> Vec<Value>) -> Arc<[Value]> {
        // Match the input-side semantics of cached_musicbrainz_artist_profiles_for_name:
        // Rust trims the query, and SQLite lower() folds ASCII only. Do not use
        // matching::normalize_single_artist_name here: it has broader semantics.
        let key = name.trim().to_ascii_lowercase();
        self.by_query
            .entry(key)
            .or_insert_with(|| load().into())
            .clone()
    }
}

/// (artist, title) pairs a candidate presents, plus its combined title text.
fn candidate_name_pairs(candidate: &Candidate) -> (Vec<(String, String)>, Vec<String>) {
    let mut artists = Vec::new();
    let mut titles = Vec::new();
    if let Some(metadata) = candidate.source_metadata.as_ref() {
        for key in ["artist", "catalogArtist"] {
            if let Some(value) = metadata[key].as_str() {
                artists.push(value.trim_end().trim_end_matches(" - Topic").to_owned());
            }
        }
        // An opened upload lists its performers. Only a single one can stand for the credit.
        if let Some([Value::String(only)]) = metadata["artists"].as_array().map(Vec::as_slice) {
            if artists.is_empty() {
                artists.push(only.trim_end().trim_end_matches(" - Topic").to_owned());
            }
        }
        for key in ["track", "catalogTitle", "title"] {
            if let Some(value) = metadata[key].as_str() {
                titles.push(value.to_owned());
            }
        }
    }
    let mut pairs = Vec::new();
    for artist in &artists {
        for title in &titles {
            pairs.push((artist.clone(), title.clone()));
        }
    }
    (pairs, vec![candidate.title.clone()])
}

/// The name in "Name - Topic", "NameVEVO" and "Name Official".
fn channel_artist(channel: &str) -> &str {
    let name = channel.trim();
    ["- Topic", "VEVO", "Official"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .map(str::trim_end)
        .filter(|name| !name.is_empty())
        .unwrap_or(name)
}

/// Title and album agree and only the Latin accents of the title differ ("Bembé dè plena",
/// "Bembe De Plena").
fn same_release_title_without_accents(
    track: &Track,
    candidate: &Candidate,
    pairs: &[(String, String)],
) -> Option<(String, String)> {
    use burrata_core::recording_identity::title_search_fold;
    if track.provenance["manualFields"]["title"] == true || !same_album(track, candidate) {
        return None;
    }
    let artist = crate::matching::normalize_single_artist_name(&track.artist);
    let title = title_search_fold(&track.title);
    pairs
        .iter()
        .find(|(found_artist, found_title)| {
            !artist.is_empty()
                && !title.is_empty()
                && crate::matching::normalize_single_artist_name(found_artist) == artist
                && title_search_fold(found_title) == title
        })
        .cloned()
}

fn same_album(track: &Track, candidate: &Candidate) -> bool {
    let requested = crate::matching::normalize(track.album.as_deref().unwrap_or_default());
    !requested.is_empty()
        && candidate
            .source_metadata
            .as_ref()
            .and_then(|metadata| metadata["album"].as_str())
            .is_some_and(|album| crate::matching::normalize(album) == requested)
}

/// Words between the names of an ensemble that spellings leave out or replace by a comma.
const CONNECTING_WORDS: &[&str] = &[
    "of", "the", "and", "und", "et", "e", "y", "di", "del", "dello", "della", "dei", "degli",
    "delle", "al", "alla", "alle", "il", "la", "le", "les", "de", "des", "du", "der", "die", "das",
    "den", "van", "von",
];

/// The words that identify a performer, in order.
fn significant_words(name: &str) -> Vec<String> {
    burrata_core::recording_identity::artist_search_fold(name)
        .split_whitespace()
        .filter(|word| !CONNECTING_WORDS.contains(word))
        .map(str::to_owned)
        .collect()
}

/// The upload's performers when the same album has the same title and at least two of the same
/// people, and the only difference is how one of them is spelled ("Orchestra del Teatro alla
/// Scala, Milano" / "… di Milano") or the composer named before the title ("Mozart: …").
fn same_release_performers(track: &Track, candidate: &Candidate) -> Option<(Vec<String>, String)> {
    let manual = &track.provenance["manualFields"];
    if manual["artist"] == true || manual["artistCredits"] == true || manual["title"] == true {
        return None;
    }
    let metadata = candidate.source_metadata.as_ref()?;
    // Full Topic extraction keeps the release corroborated by the generated
    // description under topicAlbum. Never substitute a search catalog album.
    let topic_release = !same_album(track, candidate);
    if topic_release {
        let album = crate::matching::normalize(track.album.as_deref()?);
        if !metadata["album"].is_null()
            || candidate.provider != "youtube"
            || metadata["provider"] != "youtube"
            || metadata["identityMetadataUncertain"] == true
            || metadata["sourceMetadataOrigin"] != "ytDlpFullInfo"
            || metadata["resolvedProviderId"].as_str()? != candidate.id.strip_prefix("youtube:")?
            || album.is_empty()
            || crate::matching::normalize(metadata["topicAlbum"].as_str()?) != album
        {
            return None;
        }
    }
    let fold = burrata_core::recording_identity::artist_search_fold;
    let words = |name: &str| {
        fold(name)
            .split_whitespace()
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let requested: Vec<String> =
        burrata_core::recording_identity::RecordingIdentity::from_track(track)
            .credits
            .into_iter()
            .map(|credit| credit.name)
            .collect();
    let found: Vec<String> = ["artists", "artistNames"]
        .iter()
        .find_map(|key| metadata[*key].as_array().filter(|rows| !rows.is_empty()))?
        .iter()
        .map(|row| row.as_str().map(str::trim).map(str::to_owned))
        .collect::<Option<_>>()?;
    if requested.len() > 12 || found.len() > 12 {
        return None;
    }
    let composer_title = |title: &str| {
        if topic_release {
            // A soloist in the caption cannot excuse a missing soloist.
            let composer = requested.first()?;
            let matches = crate::spotify_catalog_identity::name_matches_caption_prefix;
            let (album_prefix, _) = track.album.as_deref()?.split_once(": ")?;
            if !matches(album_prefix, composer)
                || metadata["topicComposer"]
                    .as_str()
                    .is_some_and(|name| fold(name) != fold(composer))
            {
                return None;
            }
            return [": ", " - "]
                .into_iter()
                .filter_map(|separator| title.split_once(separator))
                .find(|(prefix, _)| matches(prefix, composer))
                .map(|(_, rest)| (fold(composer), rest.to_owned()));
        }
        let (prefix, rest) = title.split_once(": ")?;
        let prefix = words(prefix);
        requested
            .iter()
            .find(|name| !prefix.is_empty() && prefix.is_subset(&words(name)))
            .map(|name| (fold(name), rest.to_owned()))
    };
    let mut composer = None;
    let mut bare = |title: &str| match composer_title(title) {
        Some((name, rest)) => {
            composer = Some(name);
            crate::matching::normalize(&rest)
        }
        None => crate::matching::normalize(title),
    };
    let wanted = bare(&track.title);
    if wanted.is_empty() {
        return None;
    }
    let title = if topic_release {
        let track_title = metadata["track"].as_str()?;
        if bare(track_title) != wanted || bare(&candidate.title) != wanted || composer.is_none() {
            return None;
        }
        track_title.to_owned()
    } else {
        ["track", "catalogTitle", "title"]
            .iter()
            .filter_map(|key| metadata[*key].as_str())
            .chain([candidate.title.as_str()])
            .find(|title| bare(title) == wanted)?
            .to_owned()
    };
    let mut missing: Vec<&String> = requested
        .iter()
        .filter(|name| !found.iter().any(|other| fold(other) == fold(name)))
        .collect();
    let mut shared = std::collections::BTreeSet::new();
    let mut respelled = false;
    for name in &found {
        if requested.iter().any(|other| fold(other) == fold(name)) {
            shared.insert(fold(name));
            continue;
        }
        // One performer spelled differently, never a similar name and never a second one.
        let own = significant_words(name);
        let at = missing
            .iter()
            .position(|other| own.len() >= 2 && significant_words(other) == own)?;
        if std::mem::replace(&mut respelled, true) {
            return None;
        }
        missing.remove(at);
    }
    (shared.len() >= 2 && missing.iter().all(|name| composer == Some(fold(name))))
        .then_some((found, title))
}

/// The request with its performers named as `performers`. Every identifier stays, so evidence of
/// another recording still refuses the candidate.
pub(crate) fn with_performers(track: &Track, performers: &[String]) -> Track {
    let fold = burrata_core::recording_identity::artist_search_fold;
    let mut request = track.clone();
    request.artist = performers.join(", ");
    if !request.provenance.is_object() {
        request.provenance = serde_json::json!({});
    }
    let renamed = |known: &[Value]| -> Value {
        performers
            .iter()
            .map(|name| {
                // A respelled performer is still the one the request identified.
                let own = significant_words(name);
                let called = |row: &&Value, same: &dyn Fn(&str) -> bool| {
                    row["name"].as_str().is_some_and(|other| same(other))
                };
                let same = known
                    .iter()
                    .find(|row| called(row, &|other| fold(other) == fold(name)))
                    .or_else(|| {
                        known.iter().find(|row| {
                            called(row, &|other| {
                                own.len() >= 2 && significant_words(other) == own
                            })
                        })
                    })
                    .or_else(|| {
                        known
                            .first()
                            .filter(|_| known.len() == 1 && performers.len() == 1)
                    });
                let mut row = same.cloned().unwrap_or_else(|| serde_json::json!({}));
                row["name"] = serde_json::json!(name);
                row
            })
            .collect()
    };
    let provenance = &mut request.provenance;
    let mut credited = false;
    for (source, list) in [("catalog", "artists"), ("remoteCatalog", "artistRefs")] {
        let known = provenance[source][list].as_array().cloned();
        if let Some(known) = known.filter(|rows| !rows.is_empty()) {
            provenance[source][list] = renamed(&known);
            if !provenance[source]["artistCount"].is_null() {
                provenance[source]["artistCount"] = serde_json::json!(performers.len());
            }
            credited = true;
        }
    }
    let known = provenance["artistCredits"].as_array().cloned();
    if known.is_some() || !credited {
        provenance["artistCredits"] = renamed(&known.unwrap_or_default());
    }
    request
}

/// The candidate's own artist and title (or its "Artist - Title" text) when they equal a verified
/// name and title variant of the requested track.
fn verified_name_pair(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    context: &mut AssessmentContext,
) -> Option<(String, String)> {
    let identity = context.search_identity(store, track);
    let (artists, titles) = &*identity;
    if artists.len() < 2 && titles.len() < 2 {
        return None;
    }
    let (pairs, combined) = candidate_name_pairs(candidate);
    pairs
        .iter()
        .find(|(artist, title)| crate::search_names::pair_matches(artists, titles, artist, title))
        .cloned()
        .or_else(|| {
            combined
                .iter()
                .find_map(|text| crate::search_names::combined_text_pair(artists, titles, text))
        })
}

/// Nothing to gain when the candidate already uses the requested spelling.
fn same_spelling(track: &Track, artist: &str, title: &str) -> bool {
    crate::matching::normalize_single_artist_name(artist)
        == crate::matching::normalize_single_artist_name(&track.artist)
        && crate::matching::normalize(title) == crate::matching::normalize(&track.title)
}

/// Replace only the string-equality step: when the candidate's own artist and title (or its
/// "Artist - Title" text) equal a verified name and title variant of the requested track, the
/// request is rewritten to that spelling and assessed by the unchanged evaluator, so duration,
/// version and identity gates all still apply. Cache only, no network.
fn search_name_variant_request(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    context: &mut AssessmentContext,
) -> Option<Track> {
    if !crate::lyrics_aliases::safe_playback_title(&track.title) {
        return None;
    }
    let (artist, title) = verified_name_pair(store, track, candidate, context)?;
    if same_spelling(track, &artist, &title) {
        return None;
    }
    let mut variant = track.clone();
    variant.artist = artist;
    variant.title = title;
    Some(variant)
}

/// The request in the candidate's spelling when only the upload's own text, its release or an
/// original-name lookup says that the names are the same. Cache only, no network.
fn names_only_request(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    stage: MatchStage,
    context: &mut AssessmentContext,
) -> Option<Track> {
    // Another performance with the same names hardly ever has the same length.
    let same_length = track
        .duration_seconds
        .zip(candidate.duration_seconds)
        .is_some_and(|(wanted, found)| (wanted - found).abs() <= 3.0);
    if !same_length
        || !crate::lyrics_aliases::safe_playback_title(&track.title)
        || verified_name_pair(store, track, candidate, context).is_some()
    {
        return None;
    }
    if let Some((performers, title)) = same_release_performers(track, candidate) {
        let mut request = with_performers(track, &performers);
        request.title = title;
        return Some(request);
    }
    let identity = context.search_identity(store, track);
    let native = crate::native_names::cached(store, track);
    let artists = [identity.0.as_slice(), &native.artists].concat();
    let titles = [identity.1.as_slice(), &native.titles].concat();
    let (mut pairs, _) = candidate_name_pairs(candidate);
    // A plain search row names its artist only as the channel. That is enough to open the upload;
    // what is opened has to name the artist itself.
    if stage == MatchStage::Search && pairs.is_empty() && candidate.provider == "youtube" {
        if let Some(channel) = candidate.uploader.as_deref() {
            pairs.push((channel_artist(channel).to_owned(), candidate.title.clone()));
        }
    }
    let (artist, title) = pairs
        .iter()
        .find(|(artist, title)| {
            crate::search_names::spelled_pair_matches(&artists, &titles, artist, title)
        })
        .cloned()
        .or_else(|| same_release_title_without_accents(track, candidate, &pairs))?;
    if same_spelling(track, &artist, &title) {
        return None;
    }
    let one_credit = burrata_core::recording_identity::RecordingIdentity::from_track(track)
        .credits
        .len()
        <= 1;
    let mut request = if one_credit {
        with_performers(track, &[artist])
    } else {
        Track {
            artist,
            ..track.clone()
        }
    };
    request.title = title;
    Some(request)
}

/// Assess a candidate that matches by name only. The result is marked `playback_only`: it may be
/// played now, but it is not evidence of the requested recording and nothing may remember it.
fn names_only_assessment(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    known_isrc: Option<&str>,
    ordinary: &MatchAssessment,
    context: &mut AssessmentContext,
) -> Option<MatchAssessment> {
    let contradicted = ordinary.dimensions.isrc == Comparison::Conflict
        || ordinary.dimensions.work == Comparison::Conflict
        || ordinary
            .reasons
            .contains(&recording_match::MatchReason::ConflictingRequestIdentifiers)
        || ordinary
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.identifier_conflict);
    if contradicted {
        return None;
    }
    let mut request = names_only_request(store, track, candidate, stage, context)?;
    if request.isrc.is_none() && track.provenance["manualFields"]["isrc"] != true {
        request.isrc = known_isrc.map(str::to_owned);
    }
    let mut found = recording_match::assess_with_options(
        &request,
        candidate,
        level,
        stage,
        &context.flexible_options,
    );
    found.playback_only = true;
    Some(found)
}

/// Return an artist rendering from the authority appropriate to this stage.
/// Flat playback-catalog rows may contribute only their dedicated
/// `catalogArtist` field for inspection. Resolved evidence must come from a
/// fresh extractor record bound to the selected provider ID; stale catalog
/// fields, channel names, and uploader text cannot establish resolved artist
/// identity.
fn candidate_credit_rendering(candidate: &Candidate, stage: MatchStage) -> Option<String> {
    let metadata = candidate.source_metadata.as_ref()?;
    match stage {
        MatchStage::Search => {
            if candidate.provider != "youtube"
                || metadata["provider"].as_str() != Some("youtube")
                || metadata["playbackMusicCatalogCandidate"].as_bool() != Some(true)
            {
                return None;
            }
            metadata["catalogArtist"]
                .as_str()
                .map(str::trim)
                .filter(|artist| !artist.is_empty() && artist.len() <= 1024)
                .map(str::to_owned)
        }
        MatchStage::Resolved => {
            let provider_id = candidate.id.strip_prefix("youtube:")?;
            if candidate.provider != "youtube"
                || provider_id.is_empty()
                || metadata["provider"].as_str() != Some("youtube")
                || metadata["resolvedProviderId"].as_str() != Some(provider_id)
                || !matches!(
                    metadata["sourceMetadataOrigin"].as_str(),
                    Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
                )
            {
                return None;
            }

            let mut structured: Option<Vec<String>> = None;
            for key in ["artists", "artistNames"] {
                let Some(value) = metadata.get(key).filter(|value| !value.is_null()) else {
                    continue;
                };
                let values = value.as_array()?;
                if values.is_empty() {
                    continue;
                }
                if values.len() > 32 {
                    return None;
                }
                let names = values
                    .iter()
                    .map(|value| {
                        let name = value.as_str()?.trim();
                        (!name.is_empty() && name.len() <= 512).then(|| name.to_owned())
                    })
                    .collect::<Option<Vec<_>>>()?;
                if let Some(previous) = &structured {
                    let mut previous_keys = previous
                        .iter()
                        .map(|name| crate::matching::normalize_single_artist_name(name))
                        .collect::<Vec<_>>();
                    let mut current_keys = names
                        .iter()
                        .map(|name| crate::matching::normalize_single_artist_name(name))
                        .collect::<Vec<_>>();
                    previous_keys.sort();
                    current_keys.sort();
                    if previous_keys != current_keys {
                        return None;
                    }
                } else {
                    structured = Some(names);
                }
            }
            let rendering = structured
                .filter(|names| !names.is_empty())
                .map(|names| names.join(", "))
                .or_else(|| metadata["artist"].as_str().map(str::to_owned))?;
            let rendering = rendering.trim();
            (!rendering.is_empty() && rendering.len() <= 4096).then(|| rendering.to_owned())
        }
    }
}

fn fresh_artist_scalar_conflicts_with_array(
    candidate: &Candidate,
    track: &Track,
    verified_credits: &crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
) -> bool {
    let Some(metadata) = candidate.source_metadata.as_ref() else {
        return false;
    };
    let Some(artist_value) = metadata.get("artist") else {
        return false;
    };
    if artist_value.is_null() {
        return false;
    }
    let Some(artist) = artist_value.as_str().map(str::trim) else {
        return true;
    };
    if artist.is_empty() {
        return false;
    }
    let mut array_sets = Vec::<Vec<String>>::new();
    for key in ["artists", "artistNames"] {
        let Some(value) = metadata.get(key).filter(|value| !value.is_null()) else {
            continue;
        };
        let Some(values) = value.as_array() else {
            return true;
        };
        let Some(names) = values
            .iter()
            .map(|value| {
                let name = value.as_str()?.trim();
                (!name.is_empty() && name.len() <= 512).then(|| name.to_owned())
            })
            .collect::<Option<Vec<_>>>()
        else {
            return true;
        };
        if names.len() > 32 {
            return true;
        }
        if names.is_empty() {
            continue;
        }
        array_sets.push(names);
    }
    if array_sets.len() > 1 {
        let mut expected = array_sets[0]
            .iter()
            .map(|name| crate::matching::normalize_single_artist_name(name))
            .collect::<Vec<_>>();
        expected.sort();
        if array_sets.iter().skip(1).any(|names| {
            let mut actual = names
                .iter()
                .map(|name| crate::matching::normalize_single_artist_name(name))
                .collect::<Vec<_>>();
            actual.sort();
            actual != expected
        }) {
            return true;
        }
    }
    let array_names = array_sets
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if array_names.iter().any(|name| {
        crate::matching::normalize_single_artist_name(name)
            == crate::matching::normalize_single_artist_name(artist)
    }) || verified_credits
        .musicbrainz_credit_variant(track, artist)
        .is_some()
        || verified_credits.musicbrainz_credit_name_member(track, artist)
    {
        return false;
    }
    true
}

impl AssessmentContext {
    pub fn with_flexible_options(options: recording_match::FlexibleMatchingOptions) -> Self {
        Self {
            flexible_options: options,
            ..Self::default()
        }
    }
    /// Also accept uploads whose names only look like the request. Such a match may be played, but
    /// it proves nothing: downloads and metadata never ask for it.
    pub fn for_playback(mut self) -> Self {
        self.playback = true;
        self
    }
    pub fn with_primary_credit_override(mut self, credits: Vec<String>) -> Self {
        self.primary_credit_override = Some(credits);
        self
    }
    fn search_identity(&mut self, store: &Store, track: &Track) -> Arc<(Vec<String>, Vec<String>)> {
        let key = format!("{}\0{}\0{}", track.id, track.artist, track.title);
        if let Some((cached, identity)) = &self.search_identity {
            if *cached == key {
                return identity.clone();
            }
        }
        let identity = Arc::new(crate::search_names::cached_scoring_identity(store, track));
        self.search_identity = Some((key, identity.clone()));
        identity
    }

    fn artist_profiles_for_name(&mut self, store: &Store, name: &str) -> Arc<[Value]> {
        self.artist_profiles.get_or_load(name, || {
            store
                .cached_musicbrainz_artist_profiles_for_name(name)
                .unwrap_or_default()
        })
    }

    fn musicbrainz_credit_variant(
        &mut self,
        store: &Store,
        track: &Track,
        candidate_artist: &str,
    ) -> Option<crate::recording_identity::VerifiedArtistCreditSetVariant> {
        // The verified credit object is bound to the full request Track, not
        // just its ID. Candidate-specific identity variants can share an ID;
        // caching by ID alone can retain an alias object for the wrong Track.
        let serialized_track =
            serde_json::to_vec(track).unwrap_or_else(|_| format!("{track:?}").into_bytes());
        use sha2::Digest;
        let fingerprint = format!("{:x}", sha2::Sha256::digest(serialized_track));
        let key = (track.id.clone(), fingerprint);
        self.verified_artist_aliases
            .entry(key)
            .or_insert_with(|| {
                crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
            })
            .musicbrainz_credit_variant(track, candidate_artist)
    }
}

fn candidate_isrc(candidate: &Candidate) -> Option<String> {
    let metadata = candidate.source_metadata.as_ref()?;
    if metadata["provider"].as_str()? != candidate.provider {
        return None;
    }
    let provider_id = candidate
        .id
        .strip_prefix(&format!("{}:", candidate.provider))?;
    if metadata["trackId"].as_str()? != provider_id {
        return None;
    }
    metadata["isrc"]
        .as_str()
        .and_then(crate::recording_identity::normalize_isrc)
}

fn candidate_runtime(candidate: &Candidate) -> Option<f64> {
    candidate
        .duration_seconds
        .or_else(|| {
            candidate
                .source_metadata
                .as_ref()?
                .get("duration")?
                .as_f64()
        })
        .filter(|value| value.is_finite() && *value > 0.0 && *value <= 86_400.0)
}

fn close_to_release_runtime(candidate: f64, release: f64) -> bool {
    (candidate - release).abs() <= 2.0_f64.max(candidate.min(release) * 0.02)
}

fn scoped_occurrence_title_alias(
    track: &Track,
    explicit_recording_titles: &crate::lyrics_aliases::PlaybackRecordingTitles,
    candidate: &Candidate,
    variant: &crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant,
) -> Option<String> {
    let candidate_title = candidate
        .source_metadata
        .as_ref()
        .and_then(|metadata| {
            metadata["catalogTitle"]
                .as_str()
                .or(metadata["track"].as_str())
        })
        .unwrap_or(&candidate.title);
    if explicit_recording_titles.matches(&variant.recording_id, candidate_title)
        && candidate
            .source_metadata
            .as_ref()
            .and_then(|metadata| metadata["track"].as_str())
            .is_none_or(|title| explicit_recording_titles.matches(&variant.recording_id, title))
    {
        return Some(candidate_title.to_owned());
    }
    (crate::artist_alias_discovery::recording_title_variant_compatible(
        &track.title,
        &variant.recording_title,
    ) && crate::artist_alias_discovery::occurrence_bound_title_rendering_compatible(
        candidate_title,
        &variant.release_track_title,
    ))
    .then(|| candidate_title.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_lookup_memo_caches_successes_empty_results_and_ambiguity_by_query() {
        let mut memo = ArtistProfileLookupMemo::default();
        let mut calls = 0;
        let ambiguous = vec![json!({"id":"one"}), json!({"id":"two"})];
        let first = memo.get_or_load(" Stage Name ", || {
            calls += 1;
            ambiguous.clone()
        });
        let second = memo.get_or_load("stage name", || {
            calls += 1;
            Vec::new()
        });
        assert_eq!(calls, 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(second.len(), 2); // Ambiguity is retained, never collapsed to a guessed match.

        let empty = memo.get_or_load("No Cached Artist", || {
            calls += 1;
            Vec::new()
        });
        let empty_again = memo.get_or_load(" no cached artist ", || {
            calls += 1;
            vec![json!({"id":"unexpected"})]
        });
        assert!(empty.is_empty());
        assert!(Arc::ptr_eq(&empty, &empty_again));
        assert_eq!(calls, 2);

        // SQLite lower() is ASCII-only; do not merge Unicode query spellings
        // that the underlying exact-name SQL would keep distinct.
        memo.get_or_load("École", || {
            calls += 1;
            Vec::new()
        });
        memo.get_or_load("école", || {
            calls += 1;
            Vec::new()
        });
        assert_eq!(calls, 4);
    }

    #[test]
    fn verified_artist_credit_alias_cache_is_scoped_to_full_track_input() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("credit-alias-context.sqlite"))
                .unwrap();
        let artist_id = "80fb9c75-af15-4a6b-9528-715f9ef4ebea";
        let release_id = "1f602996-f661-3611-b25a-93c3337fd76e";
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                artist_id,
                &json!({
                    "id":artist_id,
                    "name":"Bulgarian State Radio and Television Female Vocal Choir",
                    "aliases":[{"name":"Bulgarian State Radio & Television Female Vocal Choir","type":"Artist name"}],
                }),
            )
            .unwrap();
        let source_url = format!("https://musicbrainz.org/release/{release_id}");
        let track = Track {
            id: "catalog:musicbrainz:context-track".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:context-track".into(),
            source_url: source_url.clone(),
            artist: "The Bulgarian State Radio and Television Female Vocal Choir".into(),
            title: "Pilentze Pee".into(),
            album: Some("Le Mystère des voix bulgares".into()),
            duration_seconds: Some(146.666),
            provenance: json!({
                "artistCredits":[{
                    "artist":{"provider":"musicbrainz","id":artist_id},
                    "creditedAs":"The Bulgarian State Radio and Television Female Vocal Choir",
                    "joinPhrase":"",
                    "name":"The Bulgarian State Radio and Television Female Vocal Choir",
                    "role":"artist credit",
                    "sourceUrl":source_url,
                }],
                "catalogProvider":"musicbrainz",
                "manualFields":{},
                "releaseId":release_id,
                "sourceKind":"catalog",
                "sourceUrl":source_url,
            }),
            ..Track::default()
        };
        let mut candidate_specific = track.clone();
        candidate_specific.duration_seconds = Some(145.0);
        candidate_specific.isrc = Some("USNO18716501".into());
        let folder_artist = "Bulgarian State Radio & Television Female Vocal Choir";
        let mut context = AssessmentContext::default();

        assert!(context
            .musicbrainz_credit_variant(&store, &candidate_specific, folder_artist)
            .is_some());
        assert!(context
            .musicbrainz_credit_variant(&store, &track, folder_artist)
            .is_some());
        assert!(context
            .musicbrainz_credit_variant(&store, &candidate_specific, folder_artist)
            .is_some());
    }

    #[test]
    fn typed_folder_credit_fast_path_matches_full_variant_search_for_metadata_only_album_track() {
        use crate::{models::CandidateSource, recording_match::MatchStage};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(
            &directory.path().join("folder-credit-fast-path.sqlite"),
        )
        .unwrap();
        let artist_id = "80fb9c75-af15-4a6b-9528-715f9ef4ebea";
        let release_id = "1f602996-f661-3611-b25a-93c3337fd76e";
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                artist_id,
                &json!({
                    "id":artist_id,
                    "name":"Bulgarian State Radio and Television Female Vocal Choir",
                    "aliases":[{"name":"Bulgarian State Radio & Television Female Vocal Choir","type":"Artist name"}],
                }),
            )
            .unwrap();
        let source_url = format!("https://musicbrainz.org/release/{release_id}");
        let requested = Track {
            id: "catalog:musicbrainz:fast-path-track".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:fast-path-track".into(),
            source_url: source_url.clone(),
            artist: "The Bulgarian State Radio and Television Female Vocal Choir".into(),
            title: "Pilentze Pee".into(),
            album: Some("Le Mystère des voix bulgares".into()),
            isrc: Some("USNO18716501".into()),
            duration_seconds: Some(146.666),
            provenance: json!({
                "artistCredits":[{
                    "artist":{"provider":"musicbrainz","id":artist_id},
                    "creditedAs":"The Bulgarian State Radio and Television Female Vocal Choir",
                    "joinPhrase":"",
                    "name":"The Bulgarian State Radio and Television Female Vocal Choir",
                    "role":"artist credit",
                    "sourceUrl":source_url,
                }],
                "catalogProvider":"musicbrainz",
                "manualFields":{},
                "releaseId":release_id,
                "sourceKind":"catalog",
                "sourceUrl":source_url,
            }),
            ..Track::default()
        };
        let folder_artist = "Bulgarian State Radio & Television Female Vocal Choir";
        let filename =
            format!("Root/{folder_artist}/Le Mystère des voix bulgares/01 Pilentze Pee.flac");
        let basename = "01 Pilentze Pee";
        let candidate = Candidate {
            id: "slskd:fixture:bulgarian-pilentze".into(),
            provider: "slskd".into(),
            title: basename.into(),
            duration_seconds: Some(146.666),
            permission: "unknown".into(),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"slskdFilename",
                "filenameObservations":crate::recording_filename::filename_observations(&filename, basename),
            })),
            source: Some(CandidateSource::Soulseek {
                username: "fixture-peer".into(),
                filename,
                size_bytes: 1_000_000,
                bitrate_kbps: Some(900),
                search_id: None,
                batch_id: None,
                transfer_id: None,
            }),
            ..Candidate::default()
        };
        let aliases = (0..24)
            .map(|index| {
                let mut alias = requested.clone();
                alias.artist = format!("Unrelated Retained Alias {index}");
                alias
            })
            .collect::<Vec<_>>();
        let runtime_variants = (0..10)
            .map(
                |index| crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant {
                    recording_id: format!("00000000-0000-4000-8000-{index:012x}"),
                    release_id: release_id.into(),
                    isrc: "USNO18716501".into(),
                    source_isrcs: vec!["USNO18716501".into()],
                    recording_title: "Pilentze Pee".into(),
                    release_track_title: "Pilentze Pee".into(),
                    release_artist_credit: requested.artist.clone(),
                    release_artist_names: vec![
                        "Bulgarian State Radio and Television Female Vocal Choir".into(),
                    ],
                    release_artist_ids: vec![artist_id.into()],
                    duration_seconds: 146.666,
                },
            )
            .collect::<Vec<_>>();
        let slow = assess_with_aliases_and_context_impl(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &aliases,
            &[],
            requested.isrc.as_deref(),
            &runtime_variants,
            &mut AssessmentContext::default(),
            false,
        );
        let fast = assess_with_aliases_and_context_impl(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &aliases,
            &[],
            requested.isrc.as_deref(),
            &runtime_variants,
            &mut AssessmentContext::default(),
            true,
        );
        assert_eq!(slow, fast);
        assert_eq!(fast.action, MatchAction::Accept);
        assert_eq!(fast.relationship, MatchRelationship::Probable);
        assert_eq!(
            fast.proof_strength,
            crate::recording_match::ProofStrength::MetadataOnly
        );
        assert!(fast
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.scoped_artist_credit_set_alias.is_some()));

        // Exact matching remains non-accepting for metadata-only proof, so
        // the optimization must leave it on the full path. This fixture's
        // richer catalog input may request enrichment rather than inspection.
        let exact = assess_with_aliases_and_context_impl(
            &store,
            &requested,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
            &aliases,
            &[],
            requested.isrc.as_deref(),
            &runtime_variants,
            &mut AssessmentContext::default(),
            true,
        );
        assert_ne!(exact.action, MatchAction::Accept);
        assert_eq!(
            exact.proof_strength,
            crate::recording_match::ProofStrength::MetadataOnly
        );
        assert!(!safe_metadata_only_folder_credit_accept(&exact));

        let live_filename = format!(
            "Root/{folder_artist}/Le Mystère des voix bulgares/01 Pilentze Pee (Live).flac"
        );
        let live_basename = "01 Pilentze Pee (Live)";
        let mut explicit_live = candidate.clone();
        explicit_live.title = live_basename.into();
        if let Some(CandidateSource::Soulseek { filename, .. }) = explicit_live.source.as_mut() {
            *filename = live_filename.clone();
        }
        explicit_live.source_metadata.as_mut().unwrap()["filenameObservations"] =
            crate::recording_filename::filename_observations(&live_filename, live_basename);
        let mut requested_studio = requested.clone();
        requested_studio.version = Some("Studio".into());
        let slow_live = assess_with_aliases_and_context_impl(
            &store,
            &requested_studio,
            &explicit_live,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &aliases,
            &[],
            requested_studio.isrc.as_deref(),
            &runtime_variants,
            &mut AssessmentContext::default(),
            false,
        );
        let fast_live = assess_with_aliases_and_context_impl(
            &store,
            &requested_studio,
            &explicit_live,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &aliases,
            &[],
            requested_studio.isrc.as_deref(),
            &runtime_variants,
            &mut AssessmentContext::default(),
            true,
        );
        assert_eq!(slow_live, fast_live);
        assert_ne!(fast_live.action, MatchAction::Accept);

        let mut unresolved = fast.clone();
        unresolved
            .evidence
            .as_mut()
            .unwrap()
            .unresolved_annotations
            .push(crate::recording_identity::AnnotationObservation {
                origin: crate::recording_identity::EvidenceOrigin {
                    field: "sourceMetadata.catalogTitle".into(),
                    source_group: "slskd:fixture".into(),
                    authority: crate::recording_identity::EvidenceAuthority::UploaderCaption,
                },
                annotation: crate::recording_identity::TextAnnotation {
                    span: crate::recording_identity::TextSpan { start: 0, end: 1 },
                    content_span: crate::recording_identity::TextSpan { start: 0, end: 1 },
                    kind: crate::recording_identity::AnnotationKind::Unresolved,
                    value: "unknown edition".into(),
                },
            });
        assert!(!safe_metadata_only_folder_credit_accept(&unresolved));
    }

    #[test]
    fn exact_isrc_and_runtime_allow_scoped_alias_check_under_unknown_title_gloss() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("alias-gloss.sqlite")).unwrap();
        let artist_id = "612d1573-bdea-4657-bfc9-f78593c9ab09";
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                artist_id,
                &json!({
                    "id":artist_id,
                    "name":"Lakis Halkias",
                    "aliases":[{"name":"Lakis Chalkias"}]
                }),
            )
            .unwrap();
        let requested = Track {
            provider: "musicbrainz".into(),
            provider_id: "recording-request".into(),
            artist: "Lakis Chalkias".into(),
            title: "To Miroloi Tis Manas".into(),
            isrc: Some("USABC2600001".into()),
            duration_seconds: Some(128.0),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:gloss-row".into(),
            title: "Lakis Halkias - To Miroloi Tis Manas (The Mother's Lament)".into(),
            duration_seconds: Some(128.0),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"gloss-row",
                "catalogTitle":"To Miroloi Tis Manas (The Mother's Lament)",
                "artistNames":["Lakis Halkias"],
                "duration":128.0,
                "isrc":"USABC2600001"
            })),
            ..Candidate::default()
        };
        let assessment = assess_with_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &mut AssessmentContext::default(),
        );
        assert_eq!(assessment.dimensions.title, Comparison::Unknown);
        assert_eq!(assessment.dimensions.artists, Comparison::Agree);
        assert_eq!(assessment.action, MatchAction::Accept);
        assert_eq!(
            assessment
                .evidence
                .as_ref()
                .unwrap()
                .scoped_artist_name_alias
                .as_ref()
                .map(|alias| alias.musicbrainz_artist_id.as_str()),
            Some(artist_id)
        );

        let mut without_identifier = requested;
        without_identifier.isrc = None;
        let unbound = assess_with_context(
            &store,
            &without_identifier,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &mut AssessmentContext::default(),
        );
        assert!(unbound
            .evidence
            .as_ref()
            .unwrap()
            .scoped_artist_name_alias
            .is_none());
        assert_ne!(unbound.action, MatchAction::Accept);
    }

    #[test]
    fn verified_alias_covers_requested_credit_while_open_ensemble_credit_stays_uncertain() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("open-credit-alias.sqlite"))
                .unwrap();
        let artist_id = "612d1573-bdea-4657-bfc9-f78593c9ab09";
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                artist_id,
                &json!({
                    "id":artist_id,
                    "name":"Lakis Halkias",
                    "aliases":[{"name":"Lakis Chalkias"}]
                }),
            )
            .unwrap();
        let requested = Track {
            provider: "spotify".into(),
            provider_id: "spotify:2Q9DpDilWFbnGzEbX5AIBS".into(),
            artist: "Lakis Chalkias".into(),
            title: "To Miroloi Tis Manas".into(),
            album: Some("36 Tragoudia Tis Ipirou Me Ton Laki Chalkia".into()),
            duration_seconds: Some(127.626),
            provenance: json!({"artistCredits":[{
                "name":"Lakis Chalkias",
                "role":"artist credit",
                "artist":{"id":artist_id}
            }]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:264536741330165760".into(),
            title: "Lakis Halkias, Dimotiko Paradosiako Sygrotima Elatos - To Miroloi Tis Manas"
                .into(),
            duration_seconds: Some(127.626),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"264536741330165760",
                "catalogTitle":"To Miroloi Tis Manas",
                "artistNames":["Lakis Halkias","Dimotiko Paradosiako Sygrotima Elatos"],
                "duration":127.626,
                "isrc":"USA371646567"
            })),
            ..Candidate::default()
        };
        let balanced = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        assert_eq!(balanced.action, MatchAction::Enrich);
        let evidence = balanced.evidence.as_ref().unwrap();
        assert_eq!(evidence.dimensions.title, Comparison::Agree);
        assert_eq!(evidence.dimensions.artists, Comparison::Agree);
        assert_eq!(evidence.dimensions.runtime, Comparison::Agree);
        assert_eq!(
            evidence.proof_strength,
            recording_match::ProofStrength::MetadataOnly
        );
        assert_eq!(
            evidence
                .scoped_artist_name_alias
                .as_ref()
                .unwrap()
                .musicbrainz_artist_id,
            artist_id
        );
        assert_eq!(
            evidence.extra_performers,
            vec!["dimotiko paradosiako sygrotima elatos"]
        );
        assert!(!evidence.requested_performer_credits_complete);
        assert_eq!(requested.artist, "Lakis Chalkias");

        let exact = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(
            exact.relationship,
            MatchRelationship::Probable,
            "{exact:#?}"
        );
        assert_eq!(exact.action, MatchAction::Inspect, "{exact:#?}");
        let exact_evidence = exact.evidence.as_ref().unwrap();
        assert!(exact_evidence.scoped_artist_name_alias.is_some());
        assert_eq!(exact.dimensions.artists, Comparison::Agree, "{exact:#?}");
        assert_eq!(
            exact_evidence.extra_performers,
            vec!["dimotiko paradosiako sygrotima elatos"]
        );

        let mut closed = requested.clone();
        closed.provenance = json!({
            "artistCredits":[{"name":"Lakis Chalkias","role":"artist credit"}],
            "performerCreditsComplete":true,
            "manualFields":{"performerCreditsComplete":true}
        });
        let closed = assess_with_aliases_and_context(
            &store,
            &closed,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(closed.action, MatchAction::Reject);

        let mut replaced = candidate.clone();
        replaced.source_metadata.as_mut().unwrap()["artistNames"] = json!(["Another Singer"]);
        replaced.title = "Another Singer - To Miroloi Tis Manas".into();
        let replaced = assess_with_aliases_and_context(
            &store,
            &requested,
            &replaced,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(replaced.action, MatchAction::Reject);

        let mut wrong_isrc_request = requested.clone();
        wrong_isrc_request.isrc = Some("USABC2600001".into());
        let wrong_isrc = assess_with_aliases_and_context(
            &store,
            &wrong_isrc_request,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(wrong_isrc.action, MatchAction::Reject);

        let mut wrong_version = candidate.clone();
        wrong_version.title = "Lakis Halkias - To Miroloi Tis Manas (Live)".into();
        wrong_version.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!("To Miroloi Tis Manas (Live)");
        wrong_version.source_metadata.as_mut().unwrap()["track"] =
            json!("To Miroloi Tis Manas (Live)");
        let wrong_version = assess_with_aliases_and_context(
            &store,
            &requested,
            &wrong_version,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(wrong_version.action, MatchAction::Reject);
    }

    #[test]
    fn soulseek_caption_uses_cached_mb_artist_id_name_variant_without_article_heuristic() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("mb-folder-credit.sqlite"))
                .unwrap();
        let release_id = "4f7f6950-29cc-448d-a25b-445e383612f1";
        let artist_id = "80fb9c75-af15-4a6b-9528-715f9ef4ebea";
        let source_url = format!("https://musicbrainz.org/release/{release_id}");
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                artist_id,
                &json!({"id":artist_id,"name":"Bulgarian State Radio and Television Female Vocal Choir"}),
            )
            .unwrap();
        let requested = Track {
            id: "musicbrainz:album-track".into(),
            provider: "catalog".into(),
            provider_id: "album-track".into(),
            source_url: source_url.clone(),
            title: "Pilentze Pee".into(),
            artist: "The Bulgarian State Radio and Television Female Vocal Choir".into(),
            duration_seconds: Some(141.506),
            provenance: json!({
                "sourceKind":"catalog",
                "catalogProvider":"musicbrainz",
                "sourceUrl":source_url,
                "releaseId":release_id,
                "artistCredits":[{
                    "name":"The Bulgarian State Radio and Television Female Vocal Choir",
                    "role":"artist credit",
                    "artist":{"provider":"musicbrainz","id":artist_id},
                    "sourceUrl":source_url,
                    "joinPhrase":""
                }]
            }),
            ..Track::default()
        };
        let filename = "Music/Bulgarian State Radio and Television Female Vocal Choir/Album/01 - Pilentze Pee.flac";
        let raw_basename = "01 - Pilentze Pee";
        let observations =
            crate::recording_filename::verified_filename_observations(filename, raw_basename)
                .unwrap();
        assert_eq!(
            observations["folderArtist"],
            "Bulgarian State Radio and Television Female Vocal Choir"
        );
        let candidate = Candidate {
            provider: "slskd".into(),
            id: "slskd:bulgarian-fixture".into(),
            title: raw_basename.into(),
            duration_seconds: Some(141.506),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"slskdFilename",
                "filenameObservations":observations
            })),
            source: Some(crate::models::CandidateSource::Soulseek {
                username: "peer".into(),
                filename: filename.into(),
                size_bytes: 1_000_000,
                bitrate_kbps: None,
                search_id: None,
                batch_id: None,
                transfer_id: None,
            }),
            ..Candidate::default()
        };
        let assessment = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(
            assessment.relationship,
            MatchRelationship::Probable,
            "{assessment:#?}"
        );
        assert_eq!(assessment.action, MatchAction::Accept, "{assessment:#?}");
        assert_eq!(assessment.dimensions.artists, Comparison::Agree);
        let evidence = assessment.evidence.unwrap();
        assert_eq!(
            evidence.proof_strength,
            recording_match::ProofStrength::MetadataOnly
        );
        let credit_alias = evidence.scoped_artist_credit_set_alias.unwrap();
        assert_eq!(credit_alias.provider, "musicbrainz");
        assert_eq!(credit_alias.artist_ids, vec![artist_id]);
        assert_eq!(
            credit_alias.evidence_scope,
            "musicBrainzArtistProfileNameEquivalenceOnly"
        );

        let exact = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_ne!(exact.action, MatchAction::Accept);
        assert_eq!(
            exact.proof_strength,
            recording_match::ProofStrength::MetadataOnly
        );

        let wrong_artist = "Music/Unrelated Choir/Album/01 - Pilentze Pee.flac";
        let mut wrong_candidate = candidate.clone();
        wrong_candidate.source_metadata.as_mut().unwrap()["filenameObservations"] =
            crate::recording_filename::verified_filename_observations(wrong_artist, raw_basename)
                .unwrap();
        wrong_candidate.source = Some(crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: wrong_artist.into(),
            size_bytes: 1_000_000,
            bitrate_kbps: None,
            search_id: None,
            batch_id: None,
            transfer_id: None,
        });
        let no_alias = assess_with_aliases_and_context(
            &store,
            &requested,
            &wrong_candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(no_alias.action, MatchAction::Reject);

        let mut manual = requested.clone();
        manual.provenance["manualFields"] = json!({"artist":true});
        let manual = assess_with_aliases_and_context(
            &store,
            &manual,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut AssessmentContext::default(),
        );
        assert_eq!(manual.action, MatchAction::Reject);
    }

    /// As the playback resolver asks; [`assess`] is what downloads and metadata see.
    fn assess_for_playback(
        store: &Store,
        track: &Track,
        candidate: &Candidate,
        level: MatchLevel,
        stage: MatchStage,
    ) -> MatchAssessment {
        let ordinary = assess(store, track, candidate, level, stage);
        assert!(crate::radio_song::is_playback_lead(track) || !ordinary.playback_only);
        let mut context = AssessmentContext::default().for_playback();
        let found = assess_with_context(store, track, candidate, level, stage, &mut context);
        if found.playback_only {
            assert_ne!(found.relationship, MatchRelationship::Exact);
            assert!(level != MatchLevel::Exact || found.action != MatchAction::Accept);
            assert!(
                crate::radio_song::is_playback_lead(track)
                    || ordinary.action != MatchAction::Accept,
                "a name match is only added where the ordinary policy refuses"
            );
        } else {
            assert_eq!(found, ordinary);
        }
        found
    }

    fn accepted_at(stage: MatchStage) -> MatchAction {
        match stage {
            MatchStage::Search => MatchAction::Inspect,
            MatchStage::Resolved => MatchAction::Accept,
        }
    }

    fn upload(artists: &[&str], title: &str, album: &str, seconds: f64) -> Candidate {
        Candidate {
            provider: "youtube".into(),
            id: "youtube:vemFmTyo-tE".into(),
            title: title.into(),
            uploader: Some(format!("{} - Topic", artists[0])),
            duration_seconds: Some(seconds),
            source_metadata: Some(json!({
                "provider":"youtube", "artist":artists.join(", "), "artists":artists,
                "track":title, "album":album, "duration":seconds,
                "resolvedProviderId":"vemFmTyo-tE", "sourceMetadataOrigin":"ytDlpFullInfo"
            })),
            ..Candidate::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_album_track_with_one_performer_written_differently_plays() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("moz.sqlite")).unwrap();
        let album = "Mozart: Piano Concerto No. 23 K. 488; Piano Sonata K. 333";
        let names = [
            "Wolfgang Amadeus Mozart",
            "Vladimir Horowitz",
            "Orchestra del Teatro alla Scala, Milano",
            "Carlo Maria Giulini",
        ];
        let ids = [
            "4NJhFmfw43RLBLjQvxDuRS",
            "4Ws5hSoABAwvGJ4LhHwHgq",
            "7JdPe4gzrYmbcko3FTav57",
            "7LeEa79J3ePCT5pXKQ7Mkv",
        ];
        let credits: Vec<_> = names
            .iter()
            .zip(ids)
            .map(|(name, id)| json!({"name":name,"id":id}))
            .collect();
        let song = Track {
            id: "spotify:5WQ0WJJihKicN8eax9mtkX".into(),
            provider: "spotify".into(),
            provider_id: "5WQ0WJJihKicN8eax9mtkX".into(),
            title: "Piano Concerto No. 23 in A Major, K. 488: II. Adagio".into(),
            artist: names.join(", "),
            album: Some(album.into()),
            duration_seconds: Some(333.493),
            provenance: json!({"catalog":{"verified":true,"provider":"spotify",
                "providerId":"5WQ0WJJihKicN8eax9mtkX","artistCount":4,"artists":credits},
                "remoteCatalog":{"artistCount":4,"artistRefs":credits,"artist":names.join(", "),
                    "title":"Piano Concerto No. 23 in A Major, K. 488: II. Adagio",
                    "album":album,"durationSeconds":333.493}}),
            ..Track::default()
        };
        let title = "Mozart: Piano Concerto No. 23 in A Major, K. 488: II. Adagio";
        let scala = "Orchestra del Teatro alla Scala di Milano";
        let run = |candidate: &Candidate, stage| {
            assess_for_playback(&store, &song, candidate, MatchLevel::Balanced, stage)
        };
        let performers = [
            "Vladimir Horowitz",
            scala,
            "Carlo Maria Giulini",
            "Wolfgang Amadeus Mozart",
        ];
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let found = run(&upload(&performers, title, album, 334.0), stage);
            assert_eq!(found.action, accepted_at(stage), "{found:#?}");
            assert_eq!(found.relationship, MatchRelationship::Probable);
            assert!(found.playback_only);
        }
        // Real Topic extraction does not produce the plain album field of upload().
        // A-mtkX reported two missing credits then one, each with one extra.
        // Model the respelling with and without a separate composer credit.
        let start = tokio::time::Instant::now();
        let delay = |ms| tokio::time::sleep(std::time::Duration::from_millis(ms));
        delay(1953).await;
        for (index, (id, roster, caption, plays)) in [
            ("vemFmTyo-tE", performers[..3].to_vec(), title, true),
            ("c6n1Jxri_GU", performers.to_vec(), title, true),
            (
                "vemFmTyo-tE",
                performers[..3].to_vec(),
                "Mozart - Piano Concerto No. 23 in A Major, K. 488: II. Adagio",
                true,
            ),
            (
                "vemFmTyo-tE",
                vec!["Arthur Rubinstein", scala, names[3]],
                title,
                false,
            ),
            (
                "vemFmTyo-tE",
                vec![names[1], "Berliner Philharmoniker", names[3]],
                title,
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut row = Candidate {
                provider: "youtube".into(),
                id: format!("youtube:{id}"),
                title: title.into(),
                duration_seconds: Some(334.0),
                uploader: Some(format!("{} - Topic", roster[0])),
                ..Candidate::default()
            };
            let info = json!({
                "id":id,"channel":row.uploader,"channel_id":"UC-cnCe5zradDZlcI8YZboBg",
                "artists":roster,"artist":roster.join(", "), "track":caption,"title":caption,
                "album":album,"duration":333.0,
                "description":format!("Provided to YouTube by Label\n{caption} · {}\n{album}\nComposer: {}\nAuto-generated by YouTube.", roster.join(" · "), names[0])
            });
            match index {
                0 => delay(6862).await,
                1 => delay(6795).await,
                _ => {}
            }
            let fields = crate::acquisition::extractor_identity_fields(&row, &info);
            row.source_metadata = fields.source_metadata;
            row.title = fields.resolved_title.unwrap();
            row.duration_seconds = fields.duration_seconds;
            let metadata = row.source_metadata.as_ref().unwrap();
            assert!(metadata["album"].is_null());
            assert_eq!(metadata["topicAlbum"], album);
            let result = run(&row, MatchStage::Resolved);
            assert_eq!(result.action == MatchAction::Accept, plays, "{result:#?}");
            if index == 0 {
                assert!(start.elapsed() < std::time::Duration::from_secs(9));
            }
            if plays {
                assert!(result.playback_only);
                assert_eq!(result.relationship, MatchRelationship::Probable);
                row.source_metadata.as_mut().unwrap()["topicAlbum"] = json!("Other album");
                assert_ne!(run(&row, MatchStage::Resolved).action, MatchAction::Accept);
            }
        }
        // Reordered and with one name respelled, every performer keeps its own identifier.
        let respelled = with_performers(&song, &performers.map(str::to_owned));
        let kept: Vec<_> = respelled.provenance["catalog"]["artists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["name"].as_str().unwrap(), row["id"].as_str()))
            .collect();
        let order = [1, 2, 3, 0];
        let expected: Vec<_> = performers
            .iter()
            .zip(order)
            .map(|(name, at)| (*name, Some(ids[at])))
            .collect();
        assert_eq!(kept, expected);
        // The composer alone is taken by the ordinary policy, as before names-only matching existed.
        // The rule for respelled performers has no part in it.
        let composer = upload(&["Wolfgang Amadeus Mozart"], title, album, 334.0);
        assert!(same_release_performers(&song, &composer).is_none());
        let stage = MatchStage::Resolved;
        let ordinary = assess(&store, &song, &composer, MatchLevel::Balanced, stage);
        let found = run(&composer, stage);
        assert!(!found.playback_only);
        assert_eq!(found.action, ordinary.action);
        let other_movement = "Mozart: Piano Concerto No. 23 in A Major, K. 488: III. Allegro assai";
        for (artists, title, album, seconds) in [
            // Another soloist or orchestra on an album named alike.
            (
                vec!["Arthur Rubinstein", scala, "Carlo Maria Giulini"],
                title,
                album,
                334.0,
            ),
            (
                vec![
                    "Vladimir Horowitz",
                    "Berliner Philharmoniker",
                    "Carlo Maria Giulini",
                ],
                title,
                album,
                334.0,
            ),
            // Similar names are not one name.
            (
                vec![
                    "Vladimir Horowitz",
                    "Orchestra del Teatro alla Fenice di Milano",
                    "Carlo Maria Giulini",
                    "Wolfgang Amadeus Mozart",
                ],
                title,
                album,
                334.0,
            ),
            // A second performer spelled differently.
            (
                vec![
                    "Vladimir Horowitz",
                    scala,
                    "Carlo Maria de Giulini",
                    "Wolfgang Amadeus Mozart",
                ],
                title,
                album,
                334.0,
            ),
            (performers.to_vec(), other_movement, album, 334.0),
            (performers.to_vec(), title, album, 394.0),
            (
                performers.to_vec(),
                "Mozart: Piano Concerto No. 23 in A Major, K. 488: II. Adagio (Live)",
                album,
                334.0,
            ),
            (
                vec![
                    "Clara Haskil",
                    "Paul Sacher",
                    "Wolfgang Amadeus Mozart",
                    "Wiener Symphoniker",
                ],
                title,
                "Mozart: Piano Concertos",
                334.0,
            ),
        ] {
            let refused = run(
                &upload(&artists, title, album, seconds),
                MatchStage::Resolved,
            );
            assert_ne!(
                refused.action,
                MatchAction::Accept,
                "{artists:?} {title} {album} {seconds}"
            );
        }
        // Another orchestra whose name shares most of its words.
        let royal = |name: &'static str| {
            [
                "Wolfgang Amadeus Mozart",
                "Vladimir Horowitz",
                name,
                "Carlo Maria Giulini",
            ]
        };
        let mut philharmonic = song.clone();
        let rows = royal("Royal Philharmonic Orchestra");
        philharmonic.artist = rows.join(", ");
        philharmonic.provenance["catalog"]["artists"] =
            rows.iter().map(|name| json!({"name":name})).collect();
        for (name, plays) in [
            ("The Royal Philharmonic Orchestra", true),
            ("Royal Liverpool Philharmonic Orchestra", false),
            ("Royal Scottish National Orchestra", false),
            ("Philharmonic Orchestra", false),
        ] {
            let found = assess_for_playback(
                &store,
                &philharmonic,
                &upload(&royal(name), title, album, 334.0),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_eq!(
                found.action == MatchAction::Accept,
                plays,
                "{name}: {found:#?}"
            );
        }
        // Identifiers of the request still count, wherever they are kept.
        let mut coded = upload(&performers, title, album, 334.0);
        coded.source_metadata.as_mut().unwrap()["isrc"] = json!("USSM18700002");
        for (path, code, plays) in [
            ("recordingContext", "USSM18700001", false),
            ("remoteCatalog", "USSM18700001", false),
            ("recordingContext", "USSM18700002", true),
        ] {
            let mut known = song.clone();
            known.provenance[path] = json!({"isrc":code});
            let found = assess_for_playback(
                &store,
                &known,
                &coded,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_eq!(found.action == MatchAction::Accept, plays, "{path} {code}");
        }
        let mut contradictory = song.clone();
        contradictory.isrc = Some("USSM18700001".into());
        contradictory.provenance["recordingContext"] = json!({"isrc":"USSM18700003"});
        let found = assess_for_playback(
            &store,
            &contradictory,
            &upload(&performers, title, album, 334.0),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_ne!(found.action, MatchAction::Accept, "{found:#?}");
        let mut corrected = song.clone();
        corrected.provenance["manualFields"] = json!({"artist":true});
        let kept = assess_for_playback(
            &store,
            &corrected,
            &upload(&performers, title, album, 334.0),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_ne!(kept.action, MatchAction::Accept, "{kept:#?}");
    }

    #[test]
    fn a_title_without_its_accents_on_the_same_album_plays() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("acc.sqlite")).unwrap();
        let song = Track {
            id: "catalog:bembe".into(),
            provider: "catalog".into(),
            title: "Bembé dè plena".into(),
            artist: "Plena Libre".into(),
            album: Some("Plena Libre".into()),
            duration_seconds: Some(296.8),
            ..Track::default()
        };
        let run = |artist: &str, title: &str, album: &str, seconds: f64| {
            assess_for_playback(
                &store,
                &song,
                &upload(&[artist], title, album, seconds),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
        };
        let found = run("Plena Libre", "Bembe De Plena", "Plena Libre", 299.0);
        assert_eq!(found.action, MatchAction::Accept, "{found:#?}");
        assert_eq!(found.relationship, MatchRelationship::Probable);
        for (artist, title, album, seconds) in [
            ("Plena Libre", "Bembe De Plena", "Juntos y Revueltos", 299.0),
            ("Plena Libre", "Bembe De Plena", "Plena Libre", 303.0),
            ("Viento de Agua", "Bembe De Plena", "Plena Libre", 299.0),
            ("Plena Libre", "Bembe De Plena (Live)", "Plena Libre", 299.0),
        ] {
            let refused = run(artist, title, album, seconds);
            assert_ne!(
                refused.action,
                MatchAction::Accept,
                "{artist} {title} {album}"
            );
        }
    }

    #[test]
    fn spotifys_original_names_find_the_song_under_its_own_title() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("nat.sqlite")).unwrap();
        let song = Track {
            provenance: json!({"catalog":{"verified":true,"provider":"spotify",
                "providerId":"2U1Eu386dNyt83f3kXTWMu","artistCount":1,
                "artists":[{"name":"Kim Chang-Wan","id":"0U6S9OZCnZZ4w76c5xiSxO"}]}}),
            id: "spotify:2U1Eu386dNyt83f3kXTWMu".into(),
            provider: "spotify".into(),
            provider_id: "2U1Eu386dNyt83f3kXTWMu".into(),
            title: "Let's Walk On".into(),
            artist: "Kim Chang-Wan".into(),
            album: Some("An Essay with a Guitar".into()),
            duration_seconds: Some(228.893),
            ..Track::default()
        };
        let run = |artist: &str, title: &str, seconds: f64| {
            assess_for_playback(
                &store,
                &song,
                &upload(&[artist], title, "기타가 있는 수필", seconds),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
        };
        assert_ne!(
            run("김창완", "그래 걷자", 229.0).action,
            MatchAction::Accept
        );
        crate::native_names::remember_for_test(&store, &song, &["그래 걷자"], &["김창완"]);
        let found = run("김창완", "그래 걷자", 229.0);
        assert_eq!(found.action, MatchAction::Accept, "{found:#?}");
        assert_eq!(found.relationship, MatchRelationship::Probable);
        for (artist, title, seconds) in [
            ("산울림", "그래 걷자", 229.0),
            ("김창완", "어머니와 고등어", 229.0),
            ("김창완", "그래 걷자", 240.0),
            ("김창완", "그래 걷자 (Live)", 229.0),
        ] {
            assert_ne!(
                run(artist, title, seconds).action,
                MatchAction::Accept,
                "{artist} {title} {seconds}"
            );
        }
    }

    #[test]
    fn a_radio_lead_plays_the_right_upload_but_is_never_proven() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("lead.sqlite")).unwrap();
        let song = |artist: &str, title: &str, album: Option<&str>, seconds: f64| Track {
            id: "radio_song:x".into(),
            provider: "radio_song".into(),
            provider_id: "x".into(),
            artist: artist.into(),
            title: title.into(),
            album: album.map(str::to_owned),
            duration_seconds: Some(seconds),
            provenance: json!({"playbackRadioLead":{"provider":"musicbrainz","id":"a"}}),
            ..Track::default()
        };
        let upload = |artists: &[&str], title: &str, album: &str, seconds: f64| Candidate {
            provider: "youtube".into(),
            id: "youtube:P69mdNV_VK4".into(),
            title: title.into(),
            uploader: Some(format!("{} - Topic", artists[0])),
            duration_seconds: Some(seconds),
            source_metadata: Some(json!({
                "provider":"youtube", "artist":artists.join(", "), "artists":artists,
                "track":title, "album":album, "duration":seconds,
                "resolvedProviderId":"P69mdNV_VK4", "sourceMetadataOrigin":"ytDlpFullInfo"
            })),
            ..Candidate::default()
        };
        let act = "Biréli Lagrène Gipsy Project";
        let album = "Gipsy Project & Friends";
        for (song, upload) in [
            (
                song("Mogwai", "Underground (feat. Iggy Pop)", None, 305.552),
                upload(&["Mogwai", "Iggy Pop"], "Underground", "Underground", 306.0),
            ),
            (
                song(act, "Les Yeux Noirs", Some(album), 174.0),
                upload(&[act], "Les yeux noirs", album, 175.0),
            ),
        ] {
            let run =
                |level| assess_for_playback(&store, &song, &upload, level, MatchStage::Resolved);
            let found = run(MatchLevel::Balanced);
            assert_eq!(
                found.action,
                MatchAction::Accept,
                "{}: {found:#?}",
                song.title
            );
            assert_eq!(found.relationship, MatchRelationship::Probable);
            assert!(found.playback_only);
            assert_ne!(run(MatchLevel::Exact).action, MatchAction::Accept);
        }
        let song = song("Mogwai", "Underground (feat. Iggy Pop)", None, 305.552);
        let both = ["Mogwai", "Iggy Pop"];
        for (artists, title, seconds) in [
            (&both[..], "Underground (Live)", 306.0),
            (&both[..], "Underground (Karaoke Version)", 306.0),
            (&both[..], "Underground (Someone Remix)", 306.0),
            (&both[..], "Underground", 350.0),
            (&["Tribute Band"][..], "Underground", 306.0),
            (&["Mogwai", "Other Guest"][..], "Underground", 306.0),
        ] {
            let upload = upload(artists, title, "Underground", seconds);
            let found = assess_for_playback(
                &store,
                &song,
                &upload,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(
                found.action,
                MatchAction::Accept,
                "{artists:?} {title} {seconds}"
            );
        }
    }

    #[test]
    fn an_upload_named_in_two_scripts_is_the_request_in_either_spelling() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("two.sqlite")).unwrap();
        let requested = |artist: &str, title: &str, seconds: f64| Track {
            id: "spotify:two".into(),
            provider: "spotify".into(),
            provider_id: "two".into(),
            artist: artist.into(),
            title: title.into(),
            album: Some("30th Anniversary Greatest Hits, Pt. 2".into()),
            duration_seconds: Some(seconds),
            ..Track::default()
        };
        let candidate = |artist: &str, title: &str, seconds: f64| Candidate {
            provider: "youtube".into(),
            id: "youtube:gGIxqajS4Zk".into(),
            title: title.into(),
            uploader: Some(format!("{artist} - Topic")),
            duration_seconds: Some(seconds),
            source_metadata: Some(json!({
                "provider":"youtube", "artist":artist, "artists":[artist], "track":title,
                "duration":seconds, "resolvedProviderId":"gGIxqajS4Zk",
                "sourceMetadataOrigin":"ytDlpFullInfo"
            })),
            ..Candidate::default()
        };
        let run = |track: &Track, candidate: &Candidate, stage| {
            assess_for_playback(&store, track, candidate, MatchLevel::Balanced, stage)
        };
        let song = requested("Cho Yong Pil", "Red Dragonfly", 327.026);
        let upload = candidate("조용필 (CHO YONG PIL)", "고추잠자리 (Red Dragonfly)", 328.0);
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let found = run(&song, &upload, stage);
            // A search row is only opened; the opened upload is what gets accepted.
            assert_eq!(found.action, accepted_at(stage), "{found:#?}");
            // Played, but never remembered as the verified source of this recording.
            assert_eq!(found.relationship, MatchRelationship::Probable);
        }
        // The upload as the extractor describes it: a list of performers, no single artist.
        let real = |performers: Value, seconds: f64| Candidate {
            uploader: Some("조용필Official".into()),
            duration_seconds: Some(seconds),
            source_metadata: Some(json!({
                "provider":"youtube", "resolvedProviderId":"gGIxqajS4Zk",
                "album":"30주년 기념 음반 Part 2 (30th Anniversary Greatest Hits Part 2)",
                "artists":performers, "channel":"조용필Official",
                "track":"고추잠자리 (Red Dragonfly)", "duration":seconds,
                "sourceMetadataOrigin":"ytDlpFullInfo"
            })),
            ..upload.clone()
        };
        for (performers, seconds, accepted) in [
            (json!(["조용필 (CHO YONG PIL)"]), 327.0, true),
            (json!(["조용필 (CHO YONG PIL)"]), 286.0, false),
            (json!(["서도 (sEODo)"]), 327.0, false),
            (json!(["조용필 (CHO YONG PIL)", "아이유"]), 327.0, false),
            (Value::Null, 327.0, false),
        ] {
            let found = run(
                &song,
                &real(performers.clone(), seconds),
                MatchStage::Resolved,
            );
            assert_eq!(
                found.action == MatchAction::Accept,
                accepted,
                "{performers} {found:#?}"
            );
        }
        // A plain search row has only its channel's name: opened, but never accepted like that.
        let known =
            crate::test_support::open_store(&directory.path().join("known.sqlite")).unwrap();
        crate::native_names::remember_for_test(&known, &song, &["고추잠자리"], &["조용필"]);
        for (channel, opened) in [
            ("조용필 (CHO YONG PIL)", true),
            ("조용필Official", true),
            ("조용필 - Topic", true),
            ("서도 (sEODo)", false),
            ("Official", false),
        ] {
            let row = Candidate {
                uploader: Some(channel.into()),
                source_metadata: None,
                ..upload.clone()
            };
            let found = assess_for_playback(
                &known,
                &song,
                &row,
                MatchLevel::Balanced,
                MatchStage::Search,
            );
            assert_eq!(
                found.action != MatchAction::Reject,
                opened,
                "{channel} {found:#?}"
            );
            let found = assess_for_playback(
                &known,
                &song,
                &row,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(found.action, MatchAction::Accept, "{channel} {found:#?}");
        }
        let exact = assess_for_playback(
            &store,
            &song,
            &upload,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(exact.action, MatchAction::Accept, "{exact:#?}");
        let greek = requested("Aliki Vougiouklaki", "O Horos Tis Alikis", 180.0);
        let found = run(
            &greek,
            &candidate(
                "Αλίκη Βουγιουκλάκη (Aliki Vougiouklaki)",
                "Ο Χορός Της Αλίκης (O Horos Tis Alikis)",
                180.0,
            ),
            MatchStage::Resolved,
        );
        assert_eq!(found.action, MatchAction::Accept, "{found:#?}");
        // Another performer, song, version or length is refused as before.
        for (artist, title, seconds) in [
            ("서도 (sEODo)", "고추잠자리 (Red Dragonfly)", 328.0),
            ("조용필 (CHO YONG PIL)", "나는 너 좋아 (I Like You)", 327.0),
            ("조용필 (CHO YONG PIL)", "고추잠자리 (Live)", 327.0),
            (
                "조용필 (CHO YONG PIL)",
                "고추잠자리 (Red Dragonfly) (Live)",
                327.0,
            ),
            ("조용필 (CHO YONG PIL)", "고추잠자리 (Red Dragonfly)", 248.0),
            ("조용필 (CHO YONG PIL)", "고추잠자리 (Red Dragonfly)", 332.0),
            ("조용필 (CHO YONG PIL)", "Red Dragonfly (ライヴ)", 327.0),
            ("조용필 (CHO YONG PIL)", "Red Dragonfly (콘서트)", 327.0),
            (
                "조용필 (CHO YONG PIL)",
                "Red Dragonfly (オフボーカル)",
                327.0,
            ),
            ("조용필 (CHO YONG PIL)", "고추잠자리 (En Vivo)", 327.0),
            ("Cho Yong Pil / 아이유", "고추잠자리 (Red Dragonfly)", 327.0),
        ] {
            let refused = run(
                &song,
                &candidate(artist, title, seconds),
                MatchStage::Resolved,
            );
            assert_ne!(
                refused.action,
                MatchAction::Accept,
                "{artist} {title} {seconds}"
            );
        }
    }

    #[test]
    fn a_deezer_or_apple_song_plays_by_its_looked_up_names_and_nothing_else_does() {
        let directory = tempfile::tempdir().unwrap();
        for (provider, id, artist, length) in [
            ("deezer", "2956451511", "CHO YONG PIL", 327.0),
            ("itunes", "1763978494", "Cho Yong-pil", 327.027),
        ] {
            let path = directory.path().join(format!("{provider}.sqlite"));
            let store = crate::test_support::open_store(&path).unwrap();
            let song = Track {
                id: format!("{provider}:{id}"),
                provider: provider.into(),
                provider_id: id.into(),
                artist: artist.into(),
                title: "Red Dragonfly".into(),
                album: Some("30th Anniversary Greatest Hits, Pt. 2".into()),
                duration_seconds: Some(length),
                provenance: json!({"catalog":{"verified":true,"provider":provider,
                    "providerId":id}}),
                ..Track::default()
            };
            let upload = |artist: &str, title: &str, seconds: f64| Candidate {
                provider: "youtube".into(),
                id: "youtube:gGIxqajS4Zk".into(),
                title: title.into(),
                uploader: Some(format!("{artist} - Topic")),
                duration_seconds: Some(seconds),
                source_metadata: Some(json!({
                    "provider":"youtube", "artist":artist, "artists":[artist], "track":title,
                    "duration":seconds, "resolvedProviderId":"gGIxqajS4Zk",
                    "sourceMetadataOrigin":"ytDlpFullInfo"
                })),
                ..Candidate::default()
            };
            let run = |song: &Track, upload: &Candidate, level, stage| {
                assess_for_playback(&store, song, upload, level, stage)
            };
            let right = upload("조용필", "고추잠자리 (Red Dragonfly)", 328.0);
            let (level, opened) = (MatchLevel::Balanced, MatchStage::Resolved);
            let before = run(&song, &right, level, opened);
            assert_ne!(before.action, MatchAction::Accept, "{before:#?}");
            crate::native_names::remember_for_test(&store, &song, &["고추잠자리"], &["조용필"]);
            for right in [&right, &upload("조용필", "고추잠자리", 327.0)] {
                for stage in [MatchStage::Search, opened] {
                    let found = run(&song, right, level, stage);
                    assert_eq!(found.action, accepted_at(stage), "{provider} {found:#?}");
                    assert_eq!(found.relationship, MatchRelationship::Probable);
                }
                let found = run(&song, right, level, opened);
                assert!(found.playback_only);
                let exact = run(&song, right, MatchLevel::Exact, opened);
                assert_ne!(exact.action, MatchAction::Accept, "{exact:#?}");
            }
            for (artist, title, seconds) in [
                ("서도", "고추잠자리", 327.0),
                ("조용필, 아이유", "고추잠자리", 327.0),
                ("조용필", "나는 너 좋아", 327.0),
                ("조용필", "고추잠자리 (Live)", 327.0),
                ("조용필", "고추잠자리 (라이브)", 327.0),
                ("조용필", "고추잠자리 (Remix)", 327.0),
                ("조용필", "고추잠자리 (Karaoke Version)", 327.0),
                ("조용필", "고추잠자리", 248.0),
                ("조용필", "고추잠자리", 332.0),
            ] {
                let found = run(&song, &upload(artist, title, seconds), level, opened);
                let told = format!("{provider} {artist} {title} {seconds}");
                assert_ne!(found.action, MatchAction::Accept, "{told}");
            }
            // A request for another version, or with names the user wrote.
            let mut live = song.clone();
            live.title = "Red Dragonfly (Live)".into();
            let mut corrected = song.clone();
            corrected.provenance = json!({"manualFields":{"title":true,"artist":true}});
            for request in [live, corrected] {
                let found = run(&request, &right, level, opened);
                assert_ne!(found.action, MatchAction::Accept, "{}", request.title);
            }
        }
    }

    #[test]
    fn only_a_looked_up_name_connects_an_artist_written_in_another_script() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("rel.sqlite")).unwrap();
        let requested = Track {
            id: "spotify:1HEaurHJ9JP8bCwXzLWgc4".into(),
            provider: "spotify".into(),
            provider_id: "1HEaurHJ9JP8bCwXzLWgc4".into(),
            artist: "Yang Hyun Kyung".into(),
            title: "불 좀 켜주세요".into(),
            album: Some("양현경 - 수선화".into()),
            duration_seconds: Some(251.115),
            provenance: json!({"catalog":{"verified":true,"provider":"spotify",
                "providerId":"1HEaurHJ9JP8bCwXzLWgc4","artistCount":1,
                "artists":[{"name":"Yang Hyun Kyung","id":"0U6S9OZCnZZ4w76c5xiSxO"}]}}),
            ..Track::default()
        };
        let candidate = |artist: &str, title: &str, album: &str, seconds: f64| Candidate {
            provider: "youtube".into(),
            id: "youtube:_c_v5qIv4f0".into(),
            title: title.into(),
            uploader: Some(format!("{artist} - Topic")),
            duration_seconds: Some(seconds),
            source_metadata: Some(json!({
                "provider":"youtube", "artist":artist, "artists":[artist], "track":title,
                "album":album, "duration":seconds, "resolvedProviderId":"_c_v5qIv4f0",
                "sourceMetadataOrigin":"ytDlpFullInfo"
            })),
            ..Candidate::default()
        };
        let run = |candidate: &Candidate, stage| {
            assess_for_playback(&store, &requested, candidate, MatchLevel::Balanced, stage)
        };
        let (title, album) = ("불 좀 켜주세요", "양현경 - 수선화");
        // The album names the artist, which says nothing about who sings on this upload.
        let refused = run(
            &candidate("양현경", title, album, 252.0),
            MatchStage::Resolved,
        );
        assert_ne!(refused.action, MatchAction::Accept, "{refused:#?}");
        // MusicBrainz: "Yang Hyun Kyung" is the only alias of its kind and belongs to 양현경.
        crate::native_names::remember_for_test(&store, &requested, &[], &["양현경"]);
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let found = run(&candidate("양현경", title, album, 252.0), stage);
            assert_eq!(found.action, accepted_at(stage), "{found:#?}");
            assert_eq!(found.relationship, MatchRelationship::Probable);
        }
        let upload = candidate("양현경", title, album, 252.0);
        let exact = assess_for_playback(
            &store,
            &requested,
            &upload,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(exact.action, MatchAction::Accept, "{exact:#?}");
        let mut corrected = requested.clone();
        corrected.provenance = json!({"manualFields":{"artist":true}});
        let kept = assess_for_playback(
            &store,
            &corrected,
            &upload,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_ne!(kept.action, MatchAction::Accept, "{kept:#?}");
        // An album title proves nothing: a cover single, a "best of", a tribute, in both directions.
        for (artist, title, album, other) in [
            ("IU", "밤편지", "아이유 헌정 앨범", "Someone Else"),
            ("아이유", "밤편지", "아이유 헌정 앨범", "Someone Else"),
            ("Someone Else", "밤편지", "아이유 헌정 앨범", "아이유"),
            ("IU", "밤편지", "아이유 헌정 앨범", "아이유"),
            ("IU", "밤편지", "밤편지", "홍길동"),
            ("Zemfira", "Ночь", "Лучшее", "Кино"),
            ("양현경", "수선화", "포크 베스트", "Various Artists"),
        ] {
            let request = Track {
                artist: artist.into(),
                title: title.into(),
                album: Some(album.into()),
                duration_seconds: Some(252.0),
                ..requested.clone()
            };
            let found = assess_for_playback(
                &store,
                &request,
                &candidate(other, title, album, 252.0),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(
                found.action,
                MatchAction::Accept,
                "{artist} {other}: {found:#?}"
            );
        }
        for (artist, title, album, seconds) in [
            ("양현경, 배따라기", title, album, 252.0),
            // The same song by another group, on its own albums.
            ("배따라기", title, "내 마음은 외로운 풍차예요", 251.0),
            ("배따라기", title, "배따라기 베스트 컬렉션", 252.0),
            // Same script as the request: a different name is a different artist.
            ("Baettaragi", title, album, 252.0),
            ("양현경", "불을 켜주세요", album, 252.0),
            ("양현경", "불 좀 켜주세요 (Live)", album, 252.0),
            ("양현경", title, album, 301.0),
        ] {
            let refused = run(
                &candidate(artist, title, album, seconds),
                MatchStage::Resolved,
            );
            assert_ne!(
                refused.action,
                MatchAction::Accept,
                "{artist} {title} {album} {seconds}"
            );
        }
    }

    #[test]
    fn verified_cross_script_names_and_titles_replace_only_the_string_equality_step() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("xs.sqlite")).unwrap();
        // (requested artist, title, verified artist names, verified titles,
        //  candidate artist, candidate title, lookalike artist)
        let cases = [
            (
                "Yong Pil Cho",
                "Red Dragonfly",
                ["조용필", "Yong Pil Cho"],
                ["고추잠자리", "Red Dragonfly"],
                "조용필",
                "고추잠자리",
                "조용팔",
            ),
            (
                "Hikaru Utada",
                "First Love",
                ["宇多田ヒカル", "Hikaru Utada"],
                ["ファースト・ラヴ", "First Love"],
                "宇多田ヒカル",
                "ファースト・ラヴ",
                "宇多田ヒカリ",
            ),
            (
                "Faye Wong",
                "Eyes on Me",
                ["王菲", "Faye Wong"],
                ["容易受傷的女人", "Eyes on Me"],
                "王菲",
                "容易受傷的女人",
                "王非",
            ),
            (
                "Alla Pugacheva",
                "Million Roses",
                ["Алла Пугачёва", "Alla Pugacheva"],
                ["Миллион алых роз", "Million Roses"],
                "Алла Пугачёва",
                "Миллион алых роз",
                "Алла Пугатева",
            ),
            (
                "Aliki Vougiouklaki",
                "Athina",
                ["Αλίκη Βουγιουκλάκη", "Aliki Vougiouklaki"],
                ["Αθήνα", "Athina"],
                "Αλίκη Βουγιουκλάκη",
                "Αθήνα",
                "Αλίκη Βουγιουκλάκου",
            ),
        ];
        for (artist, title, names, titles, cand_artist, cand_title, lookalike) in cases {
            let requested = Track {
                id: "spotify:xs".into(),
                provider: "spotify".into(),
                provider_id: "xs".into(),
                artist: artist.into(),
                title: title.into(),
                duration_seconds: Some(327.0),
                ..Track::default()
            };
            let candidate = |artist: &str, title: &str, duration: f64| Candidate {
                provider: "youtube".into(),
                id: "youtube:xs".into(),
                title: format!("{artist} - {title}"),
                duration_seconds: Some(duration),
                source_metadata: Some(json!({"provider":"youtube","artist":artist,"track":title})),
                ..Candidate::default()
            };
            let identity = |ctx: &mut AssessmentContext| {
                ctx.search_identity = Some((
                    format!(
                        "{}\0{}\0{}",
                        requested.id, requested.artist, requested.title
                    ),
                    Arc::new((
                        names.iter().map(|s| s.to_string()).collect(),
                        titles.iter().map(|s| s.to_string()).collect(),
                    )),
                ));
            };
            let run = |candidate: &Candidate, with_identity: bool| {
                let mut ctx = AssessmentContext::default();
                if with_identity {
                    identity(&mut ctx);
                }
                assess_with_aliases_and_context(
                    &store,
                    &requested,
                    candidate,
                    MatchLevel::Balanced,
                    MatchStage::Search,
                    &[],
                    &[],
                    None,
                    &[],
                    &mut ctx,
                )
            };
            let good = candidate(cand_artist, cand_title, 327.0);
            let without = run(&good, false);
            let with = run(&good, true);
            assert!(
                priority(&with) < priority(&without),
                "{artist}: {with:#?} vs {without:#?}"
            );
            assert_eq!(with.dimensions.artists, Comparison::Agree, "{artist}");
            // Same names, wrong runtime: the duration gate still applies.
            assert_ne!(
                run(&candidate(cand_artist, cand_title, 400.0), true).action,
                MatchAction::Accept,
                "{artist}"
            );
            // Lookalike artist or a different title never gains from the variants.
            let bad = candidate(lookalike, cand_title, 327.0);
            assert_eq!(
                priority(&run(&bad, true)),
                priority(&run(&bad, false)),
                "{artist} lookalike"
            );
            let other = candidate(cand_artist, "완전히 다른 노래", 327.0);
            assert_eq!(
                priority(&run(&other, true)),
                priority(&run(&other, false)),
                "{artist} other title"
            );
        }
    }

    #[test]
    fn exact_recording_release_runtime_is_probable_and_keeps_original_durations() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("release-runtime.sqlite"))
                .unwrap();
        let requested = Track {
            provider: "spotify".into(),
            provider_id: "spotify:source".into(),
            artist: "Bulgarian State Radio and Television Female Vocal Choir".into(),
            title: "Pilentze Pee".into(),
            isrc: Some("USNO18716501".into()),
            duration_seconds: Some(146.666),
            provenance: json!({"artistCredits":[{
                "name":"Bulgarian State Radio and Television Female Vocal Choir",
                "role":"artist credit",
                "artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea"}
            }]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:recording".into(),
            title: "Bulgarian State Television Female Choir - Pilentze Pee".into(),
            duration_seconds: Some(141.506),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "track":"Pilentze Pee",
                "catalogTitle":"Pilentze Pee",
                "artistNames":["Bulgarian State Television Female Choir"],
                "duration":141.506,
                "isrc":"USNO18716501"
            })),
            ..Candidate::default()
        };
        let alias = Track {
            artist: "Bulgarian State Television Female Choir".into(),
            ..requested.clone()
        };
        let variant = crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant {
            recording_id: "00000000-0000-4000-8000-000000000001".into(),
            release_id: "00000000-0000-4000-8000-000000000002".into(),
            isrc: "USNO18716501".into(),
            source_isrcs: vec!["USNO18716501".into()],
            recording_title: "Pilentze Pee".into(),
            release_track_title: "Pilentze Pee".into(),
            release_artist_credit: "Bulgarian State Television Female Choir".into(),
            release_artist_names: vec!["Bulgarian State Television Female Choir".into()],
            release_artist_ids: vec!["80fb9c75-af15-4a6b-9528-715f9ef4ebea".into()],
            duration_seconds: 141.0,
        };
        let mut context = AssessmentContext::default();
        let assessment = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            std::slice::from_ref(&alias),
            std::slice::from_ref(&alias),
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut context,
        );
        assert_eq!(assessment.relationship, MatchRelationship::Probable);
        assert_eq!(assessment.action, MatchAction::Accept);
        let evidence = assessment.evidence.unwrap();
        assert_eq!(evidence.dimensions.runtime, Comparison::Agree);
        let runtime = evidence.recording_scoped_runtime_variant.as_ref().unwrap();
        assert_eq!(runtime.requested_runtime_seconds, Some(146.666));
        assert_eq!(runtime.release_runtime_seconds, 141.0);
        assert_eq!(runtime.candidate_runtime_seconds, Some(141.506));
        assert_eq!(
            runtime.requested_artist_credit,
            "Bulgarian State Radio and Television Female Vocal Choir"
        );
        assert_eq!(
            runtime.release_artist_credit,
            "Bulgarian State Television Female Choir"
        );
        let credit = evidence.recording_scoped_credit_variant.as_ref().unwrap();
        assert_eq!(
            credit.requested_artist_credit,
            "Bulgarian State Radio and Television Female Vocal Choir"
        );
        assert_eq!(
            credit.release_artist_names,
            vec!["Bulgarian State Television Female Choir".to_owned()]
        );

        let mut other_isrc_candidate = candidate.clone();
        other_isrc_candidate.source_metadata.as_mut().unwrap()["isrc"] = json!("CH1648980010");
        let wrong_code = assess_with_aliases_and_context(
            &store,
            &requested,
            &other_isrc_candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            std::slice::from_ref(&alias),
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_eq!(wrong_code.action, MatchAction::Reject);

        let exact = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
            std::slice::from_ref(&alias),
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_eq!(exact.relationship, MatchRelationship::Probable);
        assert_eq!(exact.action, MatchAction::Inspect);
    }

    #[tokio::test]
    async fn resolved_cross_script_title_requires_the_cached_alias_and_recording_code() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("script.sqlite")).unwrap();
        let release_id = "1f602996-f661-3611-b25a-93c3337fd76e";
        let recording_id = "32f1893e-8c1b-4640-a001-54cf66971988";
        let artist_id = "80fb9c75-af15-4a6b-9528-715f9ef4ebea";
        let track_id = "1ffea9ee-597f-3c9d-8859-85b991c7e067";
        let code = "USNO18716506";
        let credits = json!([{"name":"Quartet","artist":{"id":artist_id,"name":"Quartet"}}]);
        let recording = json!({
            "id":recording_id, "title":"Shiroi Hana", "length":96000,
            "isrcs":[code], "artist-credit":credits,
        });
        let release = json!({
            "id":release_id, "title":"Quartet Album", "artist-credit":credits,
            "media":[{"position":1,"tracks":[{
                "id":track_id, "position":1, "number":"1", "title":"Shiroi Hana",
                "length":96000, "recording":recording,
            }]}],
        });
        let requested = crate::artists::parse_musicbrainz_release_tracks(
            &release,
            release_id,
            &format!("https://musicbrainz.org/release/{release_id}"),
            false,
            None,
        )
        .remove(0);
        store
            .set_retained_provider_cache("artists.release-tracks.musicbrainz", release_id, &release)
            .unwrap();
        let mut candidate = Candidate {
            id: "monochrome:verified-row".into(),
            provider: "monochrome".into(),
            title: "白い花".into(),
            duration_seconds: Some(90.0),
            source_metadata: Some(json!({
                "provider":"monochrome", "trackId":"verified-row",
                "catalogTitle":"白い花", "artistNames":["Quartet"], "isrc":code,
            })),
            ..Candidate::default()
        };
        let variant = crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant {
            recording_id: recording_id.into(),
            release_id: release_id.into(),
            isrc: code.into(),
            source_isrcs: vec![code.into()],
            recording_title: "Shiroi Hana".into(),
            release_track_title: "Shiroi Hana".into(),
            release_artist_credit: "Quartet".into(),
            release_artist_names: vec!["Quartet".into()],
            release_artist_ids: vec![artist_id.into()],
            duration_seconds: 90.0,
        };
        let assess = |candidate: &Candidate| {
            assess_with_aliases_and_context(
                &store,
                &requested,
                candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
                &[],
                &[],
                Some(code),
                std::slice::from_ref(&variant),
                &mut AssessmentContext::default(),
            )
        };
        assert_ne!(assess(&candidate).action, MatchAction::Accept);

        let mut with_alias = recording;
        with_alias["aliases"] = json!([{"name":"白い花"}]);
        let mut wrong_recording = with_alias.clone();
        wrong_recording["id"] = json!("00000000-0000-4000-8000-000000000009");
        crate::lyrics_aliases::cache_playback_recording_with(&store, &requested, |_| async {
            Ok(wrong_recording)
        })
        .await
        .unwrap();
        assert_ne!(assess(&candidate).action, MatchAction::Accept);

        crate::lyrics_aliases::cache_playback_recording_with(
            &store,
            &requested,
            |requested_recording| async move {
                assert_eq!(requested_recording, recording_id);
                Ok(with_alias)
            },
        )
        .await
        .unwrap();
        crate::lyrics_aliases::cache_playback_recording_with(&store, &requested, |_| async {
            panic!("reusing the verified recording cache must not refetch")
        })
        .await
        .unwrap();
        let matched = assess(&candidate);
        assert_eq!(matched.action, MatchAction::Accept);
        assert!(matched
            .evidence
            .unwrap()
            .recording_scoped_title_alias
            .is_some());
        candidate.source_metadata.as_mut().unwrap()["track"] = json!("別の曲");
        assert_ne!(assess(&candidate).action, MatchAction::Accept);
        candidate.source_metadata.as_mut().unwrap()["track"] = json!("白い花");
        candidate.source_metadata.as_mut().unwrap()["isrc"] = json!("CH1648980010");
        assert_ne!(assess(&candidate).action, MatchAction::Accept);
    }

    #[test]
    fn exact_occurrence_scopes_transliterated_title_and_unclassified_gloss() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("occurrence-title.sqlite"))
                .unwrap();
        let requested = Track {
            provider: "catalog".into(),
            provider_id: "musicbrainz:request".into(),
            artist: "Bulgarian State Radio and Television Female Vocal Choir".into(),
            title: "Breï Yvane".into(),
            isrc: Some("USNO18716506".into()),
            duration_seconds: Some(94.973),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:occurrence-row".into(),
            title: "Bre_Yvance (Dancing Song)".into(),
            duration_seconds: Some(90.84),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"occurrence-row",
                "catalogTitle":"Bre_Yvance (Dancing Song)",
                "artistNames":["Bulgarian State Television Female Choir"],
                "duration":90.84,
                "isrc":"USNO18716506"
            })),
            ..Candidate::default()
        };
        let variant = crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant {
            recording_id: "00000000-0000-4000-8000-000000000001".into(),
            release_id: "00000000-0000-4000-8000-000000000002".into(),
            isrc: "USNO18716506".into(),
            source_isrcs: vec!["USNO18716506".into()],
            recording_title: "Breï Yvane".into(),
            release_track_title: "Breï Yvane (Dancing Song)".into(),
            release_artist_credit: "Bulgarian State Television Female Choir".into(),
            release_artist_names: vec!["Bulgarian State Television Female Choir".into()],
            release_artist_ids: vec!["80fb9c75-af15-4a6b-9528-715f9ef4ebea".into()],
            duration_seconds: 90.0,
        };
        let balanced = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_eq!(balanced.action, MatchAction::Accept);
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        let evidence = balanced.evidence.unwrap();
        assert_eq!(evidence.dimensions.title, Comparison::Agree);
        assert_eq!(evidence.dimensions.artists, Comparison::Agree);
        assert_eq!(evidence.dimensions.runtime, Comparison::Agree);
        assert_eq!(
            evidence
                .recording_scoped_title_alias
                .unwrap()
                .requested_title,
            "Breï Yvane"
        );
        assert_eq!(
            evidence
                .recording_scoped_runtime_variant
                .unwrap()
                .requested_runtime_seconds,
            Some(94.973)
        );
        assert_eq!(requested.title, "Breï Yvane");
        assert_eq!(requested.duration_seconds, Some(94.973));

        let exact = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
            &[],
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_eq!(exact.action, MatchAction::Inspect);
        assert_eq!(exact.relationship, MatchRelationship::Probable);

        let mut wrong_code = candidate.clone();
        wrong_code.source_metadata.as_mut().unwrap()["isrc"] = json!("CH1648980010");
        let wrong_code = assess_with_aliases_and_context(
            &store,
            &requested,
            &wrong_code,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_ne!(wrong_code.action, MatchAction::Accept);

        let mut explicit_live = candidate.clone();
        explicit_live.title = "Breï Yvane (Live)".into();
        explicit_live.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!("Breï Yvane (Live)");
        explicit_live.source_metadata.as_mut().unwrap()["track"] = json!("Breï Yvane (Live)");
        let explicit_live = assess_with_aliases_and_context(
            &store,
            &requested,
            &explicit_live,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_ne!(explicit_live.action, MatchAction::Accept);

        let mut manually_cleared = requested.clone();
        manually_cleared.isrc = None;
        manually_cleared.provenance = json!({"manualFields":{"isrc":true}});
        let manually_cleared = assess_with_aliases_and_context(
            &store,
            &manually_cleared,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_ne!(manually_cleared.action, MatchAction::Accept);
    }

    #[test]
    fn recording_scoped_credit_variant_resolves_without_runtime_change() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("release-credit.sqlite"))
                .unwrap();
        let requested = Track {
            provider: "musicbrainz".into(),
            provider_id: "musicbrainz:recording".into(),
            artist: "The Bulgarian State Radio and Television Female Vocal Choir".into(),
            title: "Pilentze Pee".into(),
            isrc: Some("USNO18716501".into()),
            duration_seconds: Some(141.5),
            provenance: json!({"artistCredits":[{
                "name":"The Bulgarian State Radio and Television Female Vocal Choir",
                "role":"artist credit",
                "artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea"}
            }]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:recording".into(),
            title: "Bulgarian State Television Female Choir - Pilentze Pee (The Evening Gathering)"
                .into(),
            duration_seconds: Some(141.5),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "track":"Pilentze Pee (The Evening Gathering)",
                "catalogTitle":"Pilentze Pee (The Evening Gathering)",
                "artistNames":["Bulgarian State Television Female Choir"],
                "duration":141.5,
                "isrc":"USNO18716501"
            })),
            ..Candidate::default()
        };
        let variant = crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant {
            recording_id: "00000000-0000-4000-8000-000000000001".into(),
            release_id: "00000000-0000-4000-8000-000000000002".into(),
            isrc: "USNO18716501".into(),
            source_isrcs: vec!["USNO18716501".into()],
            recording_title: "Pilentze Pee".into(),
            release_track_title: "Pilentze Pee".into(),
            release_artist_credit: "Bulgarian State Television Female Choir".into(),
            release_artist_names: vec!["Bulgarian State Television Female Choir".into()],
            release_artist_ids: vec!["80fb9c75-af15-4a6b-9528-715f9ef4ebea".into()],
            duration_seconds: 141.5,
        };
        let assessment = assess_with_aliases_and_context(
            &store,
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &[],
            &[],
            requested.isrc.as_deref(),
            std::slice::from_ref(&variant),
            &mut AssessmentContext::default(),
        );
        assert_eq!(assessment.action, MatchAction::Accept);
        assert_eq!(assessment.relationship, MatchRelationship::Probable);
        let evidence = assessment.evidence.unwrap();
        assert_eq!(evidence.dimensions.title, Comparison::Unknown);
        assert_eq!(evidence.dimensions.runtime, Comparison::Agree);
        let credit = evidence.recording_scoped_credit_variant.unwrap();
        assert_eq!(credit.release_artist_names, variant.release_artist_names);
        assert_eq!(
            credit.requested_artist_credit,
            "The Bulgarian State Radio and Television Female Vocal Choir"
        );
    }

    #[test]
    fn musicbrainz_credit_set_matches_catalog_artist_without_materialized_alias_tracks() {
        use crate::recording_match::{AlternativeKind, MatchAction, MatchLevel, MatchStage};

        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("mb-credit-set-context.sqlite"))
                .unwrap();
        let django_id = "650bf385-6f6d-4992-a3b9-779d144920a4";
        let grappelli_id = "bfc03211-a3a2-4700-8fa3-00968c02c5d0";
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                django_id,
                &json!({"id":django_id,"name":"Django Reinhardt","aliases":[]}),
            )
            .unwrap();
        store
            .set_retained_provider_cache(
                "artists.profile.musicbrainz",
                grappelli_id,
                &json!({
                    "id":grappelli_id,
                    "name":"Stéphane Grappelli",
                    "aliases":[
                        {"name":"Stephane Grappelli","type":"Artist name"},
                        {"name":"Unrelated Search Hint","type":"Search hint"}
                    ]
                }),
            )
            .unwrap();

        let release_id = "00000000-0000-4000-8000-000000000901";
        let recording_id = "00000000-0000-4000-8000-000000000902";
        let source_url = format!("https://musicbrainz.org/release/{release_id}");
        let request = Track {
            id: format!("catalog:musicbrainz:{release_id}:1:2:1:{recording_id}"),
            provider: "catalog".into(),
            provider_id: format!("musicbrainz:{release_id}:1:2:1:{recording_id}"),
            source_url: source_url.clone(),
            title: "Minor Swing (Restored Edition '25)".into(),
            artist: "Django Reinhardt & Stéphane Grappelli".into(),
            duration_seconds: Some(195.0),
            provenance: json!({
                "catalogProvider":"musicbrainz",
                "manualFields":{},
                "releaseId":release_id,
                "sourceKind":"catalog",
                "sourceUrl":source_url,
                "artistCredits":[
                    {"artist":{"id":django_id,"provider":"musicbrainz"},
                     "creditedAs":"Django Reinhardt","joinPhrase":" & ",
                     "name":"Django Reinhardt","role":"artist credit","sourceUrl":source_url},
                    {"artist":{"id":grappelli_id,"provider":"musicbrainz"},
                     "creditedAs":"Stéphane Grappelli","joinPhrase":"",
                     "name":"Stéphane Grappelli","role":"artist credit","sourceUrl":source_url}
                ]
            }),
            ..Track::default()
        };
        let options = crate::recording_match::FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_different_lengths: true,
            max_shorter_by_seconds: 12,
            max_longer_by_seconds: 45,
            ..Default::default()
        };
        let catalog_candidate = Candidate {
            id: "youtube:4LkgsHsIQkk".into(),
            provider: "youtube".into(),
            title: "Minor Swing".into(),
            duration_seconds: Some(198.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "playbackMusicCatalogCandidate":true,
                "catalogTitle":"Minor Swing",
                "catalogArtist":"Stephane Grappelli, Django Reinhardt",
                "duration":198.0
            })),
            ..Candidate::default()
        };

        // The production entry point receives no materialized alias tracks.
        // It can still use the cached exact-ID profile credit set for the
        // catalogArtist field, and Search remains inspection-only.
        let mut search_context = AssessmentContext::with_flexible_options(options.clone());
        let search = assess_with_aliases_and_context(
            &store,
            &request,
            &catalog_candidate,
            MatchLevel::Flexible,
            MatchStage::Search,
            &[],
            &[],
            None,
            &[],
            &mut search_context,
        );
        assert_eq!(search.dimensions.artists, Comparison::Agree, "{search:?}");
        assert_eq!(search.action, MatchAction::Inspect, "{search:?}");
        assert!(search
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.scoped_artist_credit_set_alias.as_ref())
            .is_some());

        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let mut strict_search_context =
                AssessmentContext::with_flexible_options(options.clone());
            let strict_search = assess_with_aliases_and_context(
                &store,
                &request,
                &catalog_candidate,
                level,
                MatchStage::Search,
                &[],
                &[],
                None,
                &[],
                &mut strict_search_context,
            );
            assert_eq!(
                strict_search.dimensions.artists,
                Comparison::Agree,
                "{strict_search:?}"
            );
            assert_eq!(
                strict_search.action,
                MatchAction::Inspect,
                "{strict_search:?}"
            );
        }

        let mut conflicted_catalog_row = catalog_candidate.clone();
        conflicted_catalog_row.source_metadata.as_mut().unwrap()["catalogMetadataConflict"] =
            json!(true);
        let mut conflicted_search_context =
            AssessmentContext::with_flexible_options(options.clone());
        let conflicted_search = assess_with_aliases_and_context(
            &store,
            &request,
            &conflicted_catalog_row,
            MatchLevel::Flexible,
            MatchStage::Search,
            &[],
            &[],
            None,
            &[],
            &mut conflicted_search_context,
        );
        assert_ne!(conflicted_search.action, MatchAction::Accept);

        let fresh_candidate = Candidate {
            title: "Minor Swing (Remastered 2020)".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"4LkgsHsIQkk",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Minor Swing (Remastered 2020)",
                "artist":"Stephane Grappelli, Django Reinhardt",
                "artists":["Stephane Grappelli", "Django Reinhardt"],
                "artistCount":2,
                "duration":198.0
            })),
            ..catalog_candidate.clone()
        };
        let mut resolved_context = AssessmentContext::with_flexible_options(options.clone());
        let resolved = assess_with_aliases_and_context(
            &store,
            &request,
            &fresh_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut resolved_context,
        );
        assert_eq!(resolved.dimensions.title, Comparison::Agree, "{resolved:?}");
        assert_eq!(
            resolved.dimensions.artists,
            Comparison::Agree,
            "{resolved:?}"
        );
        assert_eq!(
            resolved.dimensions.runtime,
            Comparison::Agree,
            "{resolved:?}"
        );
        assert_eq!(
            resolved.dimensions.version,
            Comparison::Conflict,
            "{resolved:?}"
        );
        assert_eq!(resolved.action, MatchAction::Accept, "{resolved:?}");
        assert_eq!(resolved.alternative_kind, Some(AlternativeKind::Release));
        assert!(resolved
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.scoped_artist_credit_set_alias.as_ref())
            .is_some());

        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let mut strict_context = AssessmentContext::with_flexible_options(options.clone());
            let strict = assess_with_aliases_and_context(
                &store,
                &request,
                &fresh_candidate,
                level,
                MatchStage::Resolved,
                &[],
                &[],
                None,
                &[],
                &mut strict_context,
            );
            // Equal-priority strict refusals retain the original assessment;
            // the release conflict must still prevent acceptance.
            assert_eq!(
                strict.dimensions.version,
                Comparison::Conflict,
                "{strict:?}"
            );
            assert_eq!(strict.action, MatchAction::Reject, "{strict:?}");
        }

        // A singular primary artist may legitimately be one member of the
        // structured performer list.
        let mut primary_scalar = fresh_candidate.clone();
        primary_scalar.source_metadata.as_mut().unwrap()["artist"] = json!("Django Reinhardt");
        let mut primary_scalar_context = AssessmentContext::with_flexible_options(options.clone());
        let primary_scalar = assess_with_aliases_and_context(
            &store,
            &request,
            &primary_scalar,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut primary_scalar_context,
        );
        assert_eq!(
            primary_scalar.action,
            MatchAction::Accept,
            "{primary_scalar:?}"
        );

        // Empty or null arrays mean the structured list is unavailable. A
        // full scalar credit can still be checked against the verified set.
        let mut empty_arrays = fresh_candidate.clone();
        empty_arrays.source_metadata.as_mut().unwrap()["artist"] =
            json!("Stephane Grappelli, Django Reinhardt");
        empty_arrays.source_metadata.as_mut().unwrap()["artists"] = json!([]);
        empty_arrays.source_metadata.as_mut().unwrap()["artistNames"] = json!(null);
        let mut empty_arrays_context = AssessmentContext::with_flexible_options(options.clone());
        let empty_arrays = assess_with_aliases_and_context(
            &store,
            &request,
            &empty_arrays,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut empty_arrays_context,
        );
        assert_eq!(empty_arrays.action, MatchAction::Accept, "{empty_arrays:?}");

        // A foreign singular field must not be masked by an otherwise correct
        // structured array.
        let mut wrong_scalar = fresh_candidate.clone();
        wrong_scalar.source_metadata.as_mut().unwrap()["artist"] = json!("Wrong Artist");
        wrong_scalar.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Django Reinhardt", "Stéphane Grappelli"]);
        wrong_scalar.source_metadata.as_mut().unwrap()["artistCount"] = json!(2);
        let mut wrong_scalar_context = AssessmentContext::with_flexible_options(options.clone());
        let wrong_scalar = assess_with_aliases_and_context(
            &store,
            &request,
            &wrong_scalar,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut wrong_scalar_context,
        );
        assert_ne!(wrong_scalar.action, MatchAction::Accept, "{wrong_scalar:?}");

        let mut search_hint_scalar = fresh_candidate.clone();
        search_hint_scalar.source_metadata.as_mut().unwrap()["artist"] =
            json!("Unrelated Search Hint");
        search_hint_scalar.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Django Reinhardt", "Stéphane Grappelli"]);
        let mut search_hint_context = AssessmentContext::with_flexible_options(options.clone());
        let search_hint_scalar = assess_with_aliases_and_context(
            &store,
            &request,
            &search_hint_scalar,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut search_hint_context,
        );
        assert_ne!(
            search_hint_scalar.action,
            MatchAction::Accept,
            "{search_hint_scalar:?}"
        );

        let mut unbound = fresh_candidate.clone();
        unbound.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("different-id");
        let mut unbound_context = AssessmentContext::with_flexible_options(options.clone());
        let unbound = assess_with_aliases_and_context(
            &store,
            &request,
            &unbound,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut unbound_context,
        );
        assert_ne!(unbound.action, MatchAction::Accept, "{unbound:?}");

        let mut wrong_isrc_request = request.clone();
        wrong_isrc_request.isrc = Some("USABC2600001".into());
        let mut wrong_isrc = fresh_candidate.clone();
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USXYZ2600002");
        let mut wrong_isrc_context = AssessmentContext::with_flexible_options(options.clone());
        let wrong_isrc = assess_with_aliases_and_context(
            &store,
            &wrong_isrc_request,
            &wrong_isrc,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut wrong_isrc_context,
        );
        assert_eq!(wrong_isrc.action, MatchAction::Reject, "{wrong_isrc:?}");

        let mut uncertain_artist = fresh_candidate.clone();
        uncertain_artist.source_metadata.as_mut().unwrap()["identityMetadataUncertain"] =
            json!(true);
        let mut uncertain_context = AssessmentContext::with_flexible_options(options.clone());
        let uncertain = assess_with_aliases_and_context(
            &store,
            &request,
            &uncertain_artist,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut uncertain_context,
        );
        assert_ne!(uncertain.action, MatchAction::Accept, "{uncertain:?}");

        let mut malformed_artist_array = fresh_candidate.clone();
        malformed_artist_array.source_metadata.as_mut().unwrap()["artists"] =
            json!({"name":"Stephane Grappelli"});
        let mut malformed_context = AssessmentContext::with_flexible_options(options.clone());
        let malformed = assess_with_aliases_and_context(
            &store,
            &request,
            &malformed_artist_array,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut malformed_context,
        );
        assert_ne!(malformed.action, MatchAction::Accept, "{malformed:?}");

        let mut contradictory_arrays = fresh_candidate.clone();
        contradictory_arrays.source_metadata.as_mut().unwrap()["artistNames"] =
            json!(["Wrong Artist", "Django Reinhardt"]);
        let mut contradictory_context = AssessmentContext::with_flexible_options(options.clone());
        let contradictory = assess_with_aliases_and_context(
            &store,
            &request,
            &contradictory_arrays,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut contradictory_context,
        );
        assert_ne!(
            contradictory.action,
            MatchAction::Accept,
            "{contradictory:?}"
        );

        let mut uploader_only = fresh_candidate.clone();
        let metadata = uploader_only.source_metadata.as_mut().unwrap();
        metadata.as_object_mut().unwrap().remove("artist");
        metadata.as_object_mut().unwrap().remove("artists");
        metadata.as_object_mut().unwrap().remove("artistCount");
        metadata["channel"] = json!("Stephane Grappelli, Django Reinhardt");
        metadata["uploader"] = json!("Stephane Grappelli, Django Reinhardt");
        let mut uploader_only_context = AssessmentContext::with_flexible_options(options.clone());
        let uploader_only = assess_with_aliases_and_context(
            &store,
            &request,
            &uploader_only,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut uploader_only_context,
        );
        assert_ne!(
            uploader_only.action,
            MatchAction::Accept,
            "{uploader_only:?}"
        );

        for (artist, artists) in [
            ("Django Reinhardt", json!(["Django Reinhardt"])),
            (
                "Stephane Grappelli, Django Reinhardt, Quintette du Hot Club de France",
                json!([
                    "Stephane Grappelli",
                    "Django Reinhardt",
                    "Quintette du Hot Club de France"
                ]),
            ),
            (
                "Unknown Artist, Django Reinhardt",
                json!(["Unknown Artist", "Django Reinhardt"]),
            ),
        ] {
            let mut invalid = fresh_candidate.clone();
            let artist_count = artists.as_array().unwrap().len();
            invalid.source_metadata.as_mut().unwrap()["artist"] = json!(artist);
            invalid.source_metadata.as_mut().unwrap()["artists"] = artists;
            invalid.source_metadata.as_mut().unwrap()["artistCount"] = json!(artist_count);
            let mut invalid_context = AssessmentContext::with_flexible_options(options.clone());
            let assessment = assess_with_aliases_and_context(
                &store,
                &request,
                &invalid,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &[],
                &[],
                None,
                &[],
                &mut invalid_context,
            );
            assert_eq!(assessment.action, MatchAction::Reject, "{assessment:?}");
        }
    }
}

pub fn priority(a: &MatchAssessment) -> (u8, u8) {
    let relationship = match a.relationship {
        MatchRelationship::Exact => 0,
        MatchRelationship::Probable => 1,
        MatchRelationship::Alternative => 2,
        MatchRelationship::Unresolved => 3,
    };
    let action = match a.action {
        MatchAction::Accept => 0,
        MatchAction::Inspect => 1,
        MatchAction::Enrich => 2,
        MatchAction::Reject => 3,
    };
    (
        if a.action == MatchAction::Reject {
            4
        } else {
            relationship
        },
        action,
    )
}
pub fn assess(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    assess_with_context(
        store,
        track,
        candidate,
        level,
        stage,
        &mut AssessmentContext::default(),
    )
}

/// Assess a candidate using a caller-owned operation context. Batch callers
/// should reuse one context across candidate retrieval, sorting and policy
/// checks to avoid repeated identical profile database reads.
pub fn assess_with_context(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    context: &mut AssessmentContext,
) -> MatchAssessment {
    let aliases =
        crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track);
    assess_with_aliases_and_context(
        store,
        track,
        candidate,
        level,
        stage,
        aliases.tracks(),
        aliases.isrc_enriched(),
        aliases.verified_recording_isrc(),
        aliases.release_runtime_variants(),
        context,
    )
}
pub fn assess_with_aliases(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
) -> MatchAssessment {
    assess_with_aliases_and_context(
        store,
        track,
        candidate,
        level,
        stage,
        aliases,
        isrc_aliases,
        known_isrc,
        &[],
        &mut AssessmentContext::default(),
    )
}

pub fn assess_with_aliases_and_context(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    runtime_variants: &[crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant],
    context: &mut AssessmentContext,
) -> MatchAssessment {
    let ordinary = assess_with_aliases_and_context_impl(
        store,
        track,
        candidate,
        level,
        stage,
        aliases,
        isrc_aliases,
        known_isrc,
        runtime_variants,
        context,
        true,
    );
    let ordinary = cap_playback_only(track, level, ordinary);
    if !context.playback {
        return ordinary;
    }
    names_only_assessment(
        store, track, candidate, level, stage, known_isrc, &ordinary, context,
    )
    .map(|found| cap_playback_only(track, level, found))
    .filter(|found| priority(found) < priority(&ordinary))
    .unwrap_or(ordinary)
}

/// A match that rests on names alone, or on a radio song's catalog lead, is never proven to be the
/// requested recording: at most Probable, and not accepted at the Exact level.
pub(crate) fn cap_playback_only(
    track: &Track,
    level: MatchLevel,
    mut found: MatchAssessment,
) -> MatchAssessment {
    found.playback_only |= crate::radio_song::is_playback_lead(track);
    if found.playback_only {
        if found.relationship == recording_match::MatchRelationship::Exact {
            found.relationship = recording_match::MatchRelationship::Probable;
        }
        if level == MatchLevel::Exact && found.action == MatchAction::Accept {
            found.action = MatchAction::Inspect;
        }
    }
    found
}

fn assess_with_aliases_and_context_impl(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    runtime_variants: &[crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant],
    context: &mut AssessmentContext,
    allow_folder_artist_fast_path: bool,
) -> MatchAssessment {
    let mut requested = track.clone();
    let manually_owned_isrc = track.provenance["manualFields"]["isrc"].as_bool() == Some(true);
    if requested.isrc.is_none() && !manually_owned_isrc {
        requested.isrc = known_isrc.map(str::to_owned);
    }
    let mut scoped_isrc_membership = None;
    if requested.isrc.is_none() && !manually_owned_isrc {
        if let Some(candidate_code) = candidate_isrc(candidate) {
            if let Some(variant) = runtime_variants.iter().find(|variant| {
                variant.source_isrcs.contains(&candidate_code) && variant.source_isrcs.len() <= 16
            }) {
                requested.isrc = Some(candidate_code.clone());
                scoped_isrc_membership = Some(
                    recording_match::RecordingScopedIsrcMembershipEvidence {
                        recording_id: variant.recording_id.clone(),
                        release_id: variant.release_id.clone(),
                        requested_isrc: track.isrc.clone(),
                        selected_isrc: candidate_code,
                        source_isrcs: variant.source_isrcs.clone(),
                        authority: recording_match::RecordingScopedIsrcAuthority::VerifiedMusicBrainzOccurrence,
                    },
                );
            }
        }
    }
    let mut best = if let Some(credits) = context.primary_credit_override.as_deref() {
        recording_match::assess_with_primary_credit_override_and_options(
            &requested,
            candidate,
            level,
            stage,
            credits,
            &context.flexible_options,
        )
    } else {
        recording_match::assess_with_options(
            &requested,
            candidate,
            level,
            stage,
            &context.flexible_options,
        )
    };
    let mut best_request = requested.clone();
    let early_folder_credit_assessment = if allow_folder_artist_fast_path
        && candidate_isrc(candidate).is_none()
        && !candidate_has_recording_identifier(candidate)
        && requested.isrc.is_some()
    {
        soulseek_folder_credit_assessment(store, track, candidate, level, stage, context)
            .filter(|assessment| safe_metadata_only_folder_credit_accept(assessment))
    } else {
        None
    };
    if let Some(assessment) = early_folder_credit_assessment.clone() {
        return assessment;
    }
    let verified_credits =
        crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track);
    for variant in aliases {
        let mut same = track.clone();
        same.artist = variant.artist.clone();
        if !manually_owned_isrc && isrc_aliases.contains(variant) {
            same.isrc = variant.isrc.clone();
        }
        if &same != variant {
            continue;
        }
        let next = if let Some(credits) =
            verified_credits.matching_verified_credit_names(track, &variant.artist)
        {
            recording_match::assess_with_primary_credit_override_and_options(
                variant,
                candidate,
                level,
                stage,
                &credits,
                &context.flexible_options,
            )
        } else if let Some(credits) =
            verified_credits.matching_lexical_credit_names(track, &variant.artist)
        {
            recording_match::assess_with_lexical_credit_override_and_options(
                variant,
                candidate,
                level,
                stage,
                &credits,
                &context.flexible_options,
            )
        } else {
            recording_match::assess_with_options(
                variant,
                candidate,
                level,
                stage,
                &context.flexible_options,
            )
        };
        if priority(&next) < priority(&best) {
            best = next;
            best_request = variant.clone();
        }
    }
    if let Some(variant) = search_name_variant_request(store, track, candidate, context) {
        let mut next = recording_match::assess_with_options(
            &variant,
            candidate,
            level,
            stage,
            &context.flexible_options,
        );
        // Names equal under a verified variant are lexical evidence only; they never create
        // an exact recording identity.
        if level == MatchLevel::Exact
            && next.proof_strength != recording_match::ProofStrength::RecordingIdentifier
            && next.action == MatchAction::Accept
        {
            next.action = MatchAction::Inspect;
        }
        if priority(&next) < priority(&best) {
            best = next;
            best_request = variant;
        }
    }
    if track.provider == "catalog"
        && track.provenance["catalogProvider"].as_str() == Some("musicbrainz")
    {
        if let Some(candidate_artist) = candidate_credit_rendering(candidate, stage) {
            if stage == MatchStage::Resolved
                && fresh_artist_scalar_conflicts_with_array(candidate, track, &verified_credits)
            {
                // A fresh structured artist list cannot override a contradictory
                // singular artist field. Let the regular evaluator report the
                // metadata as uncertain so this ambiguity cannot become Accept.
                let mut uncertain_candidate = candidate.clone();
                if let Some(metadata) = uncertain_candidate
                    .source_metadata
                    .as_mut()
                    .and_then(serde_json::Value::as_object_mut)
                {
                    metadata.insert(
                        "identityMetadataUncertain".into(),
                        serde_json::Value::Bool(true),
                    );
                }
                best = recording_match::assess_with_options(
                    track,
                    &uncertain_candidate,
                    level,
                    stage,
                    &context.flexible_options,
                );
                best_request = track.clone();
            } else if let Some(variant) =
                verified_credits.musicbrainz_credit_variant(track, &candidate_artist)
            {
                let scoped =
                    recording_match::assess_with_scoped_artist_credit_set_variant_and_options(
                        track,
                        candidate,
                        level,
                        stage,
                        &variant,
                        &context.flexible_options,
                    );
                if priority(&scoped) < priority(&best) {
                    best = scoped;
                    best_request = track.clone();
                }
            }
        }
    }
    let mut selected_credit_variant = None;
    for variant in runtime_variants.iter().filter(|variant| {
        requested
            .isrc
            .as_deref()
            .is_some_and(|isrc| variant.source_isrcs.iter().any(|code| code == isrc))
            && !variant.release_artist_names.is_empty()
            && variant.release_artist_names.len() <= 16
            && variant.release_artist_ids.len() == variant.release_artist_names.len()
            && variant
                .release_artist_ids
                .iter()
                .all(|id| crate::artist_credit_aliases::valid_musicbrainz_recording_id(id))
            && variant
                .release_artist_names
                .iter()
                .all(|name| !name.trim().is_empty() && name.len() <= 256)
    }) {
        let mut variant_request = best_request.clone();
        variant_request.artist = variant.release_artist_credit.clone();
        let next = recording_match::assess_with_primary_credit_override_and_options(
            &variant_request,
            candidate,
            level,
            stage,
            &variant.release_artist_names,
            &context.flexible_options,
        );
        let recording_credit_resolves_artist = next.dimensions.artists == Comparison::Agree
            && best.dimensions.artists != Comparison::Agree
            && next.dimensions.isrc == Comparison::Agree
            && next.dimensions.title != Comparison::Conflict
            && next.dimensions.guests != Comparison::Conflict
            && next.dimensions.version != Comparison::Conflict;
        if priority(&next) < priority(&best) || recording_credit_resolves_artist {
            best = next;
            best_request = variant_request;
            selected_credit_variant = Some(variant);
        }
    }
    if let (Some(variant), Some(evidence)) = (selected_credit_variant, best.evidence.as_mut()) {
        evidence.recording_scoped_credit_variant =
            Some(recording_match::RecordingScopedCreditVariantEvidence {
                recording_id: variant.recording_id.clone(),
                release_id: variant.release_id.clone(),
                isrc: requested
                    .isrc
                    .clone()
                    .unwrap_or_else(|| variant.isrc.clone()),
                requested_artist_credit: track.artist.clone(),
                release_artist_credit: variant.release_artist_credit.clone(),
                release_artist_names: variant.release_artist_names.clone(),
                release_artist_ids: variant.release_artist_ids.clone(),
            });
    }
    let title_scoped_alias_is_supported = best.dimensions.title == Comparison::Agree
        || best.dimensions.title == Comparison::Unknown
            && best.dimensions.isrc == Comparison::Agree
            && best.dimensions.runtime == Comparison::Agree
            && best.dimensions.version != Comparison::Conflict
            && best.evidence.as_ref().is_some_and(|evidence| {
                !evidence.unresolved_annotations.is_empty()
                    && evidence.unresolved_annotations.iter().all(|annotation| {
                        matches!(
                            annotation.origin.field.as_str(),
                            "title" | "sourceMetadata.track" | "sourceMetadata.catalogTitle"
                        )
                    })
            });
    if title_scoped_alias_is_supported && best.dimensions.artists != Comparison::Agree {
        let mut lookup = |name: &str| context.artist_profiles_for_name(store, name);
        if let Some((variant, musicbrainz_artist_id)) =
            crate::recording_match_aliases::scoped_name_alias_with_lookup(
                track,
                candidate,
                &mut lookup,
            )
        {
            let mut next = recording_match::assess_with_scoped_artist_name_alias_and_options(
                track,
                candidate,
                level,
                stage,
                &track.artist,
                &variant.artist,
                &context.flexible_options,
            );
            if let Some(evidence) = next.evidence.as_mut() {
                evidence.scoped_artist_name_alias =
                    Some(recording_match::ScopedArtistNameAliasEvidence {
                        requested_name: track.artist.clone(),
                        candidate_primary_name: variant.artist.clone(),
                        musicbrainz_artist_id,
                        evidence_scope: "uniqueArtistProfileNameEquivalenceOnly".into(),
                    });
            }
            // A lexical alias can resolve a spelling ambiguity, but it cannot
            // turn metadata-only evidence into Exact identity. Exact may use
            // it to report Inspect rather than a false artist conflict; only a
            // recording identifier can authorize Exact through this branch.
            if level == MatchLevel::Exact
                && next.proof_strength != recording_match::ProofStrength::RecordingIdentifier
                && next.action == MatchAction::Accept
            {
                next.action = MatchAction::Inspect;
            }
            // Keep the scoped profile evidence even when Exact must still
            // inspect/enrich and therefore has the same action priority.
            if priority(&next) <= priority(&best) {
                best = next;
                best_request = variant;
            }
        }
    }
    if best.dimensions.runtime == Comparison::Conflict
        && (best.dimensions.title == Comparison::Agree
            || runtime_variants.iter().any(|variant| {
                crate::artist_alias_discovery::same_recording_release_title(
                    &track.title,
                    &variant.recording_title,
                ) && candidate
                    .source_metadata
                    .as_ref()
                    .and_then(|metadata| {
                        metadata["catalogTitle"]
                            .as_str()
                            .or(metadata["track"].as_str())
                    })
                    .is_some_and(|candidate_title| {
                        crate::artist_alias_discovery::same_recording_release_title(
                            &variant.recording_title,
                            candidate_title,
                        )
                    })
            }))
        && best.dimensions.artists == Comparison::Agree
        && best.dimensions.isrc == Comparison::Agree
        && best.dimensions.guests != Comparison::Conflict
        && best.dimensions.version != Comparison::Conflict
        && best.proof_strength == recording_match::ProofStrength::RecordingIdentifier
        && best.evidence.as_ref().is_some_and(|evidence| {
            !evidence.identifier_conflict
                && !evidence.parsing_incomplete
                && !evidence.conflicting_version_observations
        })
    {
        let candidate_runtime = candidate
            .duration_seconds
            .or_else(|| {
                candidate
                    .source_metadata
                    .as_ref()?
                    .get("duration")?
                    .as_f64()
            })
            .filter(|value| value.is_finite() && *value > 0.0 && *value <= 86_400.0);
        if let Some(candidate_runtime) = candidate_runtime {
            for variant in runtime_variants.iter().filter(|variant| {
                requested
                    .isrc
                    .as_deref()
                    .is_some_and(|isrc| variant.source_isrcs.iter().any(|code| code == isrc))
                    && crate::source_fallback::normalize_artist_credit(&best_request.artist)
                        == crate::source_fallback::normalize_artist_credit(
                            &variant.release_artist_credit,
                        )
                    && (candidate_runtime - variant.duration_seconds).abs()
                        <= 2.0_f64.max(candidate_runtime.min(variant.duration_seconds) * 0.02)
            }) {
                let mut variant_request = best_request.clone();
                variant_request.isrc = requested.isrc.clone();
                let original_request_runtime = variant_request.duration_seconds;
                variant_request.duration_seconds = Some(variant.duration_seconds);
                let mut resolved = recording_match::assess_with_primary_credit_override_and_options(
                    &variant_request,
                    candidate,
                    level,
                    stage,
                    &variant.release_artist_names,
                    &context.flexible_options,
                );
                let title_is_same_recording_gloss = resolved.dimensions.title
                    == Comparison::Unknown
                    && crate::artist_alias_discovery::same_recording_release_title(
                        &track.title,
                        &variant.recording_title,
                    )
                    && candidate
                        .source_metadata
                        .as_ref()
                        .and_then(|metadata| {
                            metadata["catalogTitle"]
                                .as_str()
                                .or(metadata["track"].as_str())
                        })
                        .is_some_and(|candidate_title| {
                            crate::artist_alias_discovery::same_recording_release_title(
                                &variant.recording_title,
                                candidate_title,
                            )
                        });
                if resolved.action == MatchAction::Reject
                    || resolved.dimensions.title != Comparison::Agree
                        && !title_is_same_recording_gloss
                    || resolved.dimensions.artists != Comparison::Agree
                    || resolved.dimensions.isrc != Comparison::Agree
                    || resolved.dimensions.runtime != Comparison::Agree
                    || resolved.dimensions.guests == Comparison::Conflict
                    || resolved.dimensions.version == Comparison::Conflict
                {
                    continue;
                }
                resolved.relationship = MatchRelationship::Probable;
                if level == MatchLevel::Exact {
                    resolved.action = MatchAction::Inspect;
                } else if title_is_same_recording_gloss {
                    resolved.action = MatchAction::Accept;
                }
                if !resolved
                    .reasons
                    .contains(&recording_match::MatchReason::RecordingScopedRuntimeVariant)
                {
                    resolved
                        .reasons
                        .push(recording_match::MatchReason::RecordingScopedRuntimeVariant);
                }
                if let Some(evidence) = resolved.evidence.as_mut() {
                    evidence.runtime_delta_seconds =
                        original_request_runtime.map(|requested| candidate_runtime - requested);
                    evidence.recording_scoped_runtime_variant =
                        Some(recording_match::RecordingScopedRuntimeVariantEvidence {
                            recording_id: variant.recording_id.clone(),
                            release_id: variant.release_id.clone(),
                            isrc: requested
                                .isrc
                                .clone()
                                .unwrap_or_else(|| variant.isrc.clone()),
                            recording_title: variant.recording_title.clone(),
                            release_track_title: variant.release_track_title.clone(),
                            requested_artist_credit: track.artist.clone(),
                            release_artist_credit: variant.release_artist_credit.clone(),
                            requested_runtime_seconds: original_request_runtime,
                            release_runtime_seconds: variant.duration_seconds,
                            candidate_runtime_seconds: Some(candidate_runtime),
                        });
                    if let Some(membership) = scoped_isrc_membership.clone() {
                        evidence.recording_scoped_isrc_membership = Some(membership);
                    }
                    evidence.recording_scoped_credit_variant =
                        Some(recording_match::RecordingScopedCreditVariantEvidence {
                            recording_id: variant.recording_id.clone(),
                            release_id: variant.release_id.clone(),
                            isrc: requested
                                .isrc
                                .clone()
                                .unwrap_or_else(|| variant.isrc.clone()),
                            requested_artist_credit: track.artist.clone(),
                            release_artist_credit: variant.release_artist_credit.clone(),
                            release_artist_names: variant.release_artist_names.clone(),
                            release_artist_ids: variant.release_artist_ids.clone(),
                        });
                }
                best = resolved;
                break;
            }
        }
    }
    // The same exact-recording release occurrence can also bind title and
    // credit renderings when the indexed candidate retains a translated gloss
    // or an alternate catalog spelling. Keep this path tied to both ISRCs and
    // the validated release runtime; it does not promote a title alias into
    // globally reusable identity evidence.
    if let Some(candidate_code) = candidate_isrc(candidate).filter(|_| !runtime_variants.is_empty())
    {
        if context
            .occurrence_titles
            .as_ref()
            .is_none_or(|(request, _)| request != track)
        {
            context.occurrence_titles = Some((
                track.clone(),
                crate::lyrics_aliases::cached_playback_titles(store, track),
            ));
        }
        let (_, explicit_recording_titles) = context.occurrence_titles.as_ref().unwrap();
        for variant in runtime_variants.iter().filter(|variant| {
            requested
                .isrc
                .as_deref()
                .is_some_and(|code| code == &candidate_code)
                && variant.source_isrcs.len() <= 16
                && variant.source_isrcs.contains(&candidate_code)
                && variant.release_artist_names.len() == variant.release_artist_ids.len()
                && !variant.release_artist_names.is_empty()
                && variant.release_artist_names.len() <= 16
                && variant
                    .release_artist_ids
                    .iter()
                    .all(|id| crate::artist_credit_aliases::valid_musicbrainz_recording_id(id))
                && variant
                    .release_artist_names
                    .iter()
                    .all(|name| !name.trim().is_empty() && name.len() <= 256)
        }) {
            let Some(candidate_title) =
                scoped_occurrence_title_alias(track, explicit_recording_titles, candidate, variant)
            else {
                continue;
            };
            let Some(candidate_runtime) = candidate_runtime(candidate) else {
                continue;
            };
            if !close_to_release_runtime(candidate_runtime, variant.duration_seconds) {
                continue;
            }
            let mut occurrence_request = track.clone();
            occurrence_request.artist = variant.release_artist_credit.clone();
            occurrence_request.duration_seconds = Some(variant.duration_seconds);
            let original_request_runtime = track.duration_seconds;
            let mut resolved =
                recording_match::assess_with_scoped_occurrence_title_and_credit_and_options(
                    &occurrence_request,
                    candidate,
                    level,
                    stage,
                    &variant.release_artist_names,
                    &context.flexible_options,
                );
            if resolved.action == MatchAction::Reject
                || resolved.dimensions.title != Comparison::Agree
                || resolved.dimensions.artists != Comparison::Agree
                || resolved.dimensions.isrc != Comparison::Agree
                || resolved.dimensions.runtime != Comparison::Agree
                || resolved.dimensions.guests == Comparison::Conflict
                || resolved.dimensions.version == Comparison::Conflict
                || resolved.proof_strength != recording_match::ProofStrength::RecordingIdentifier
                || resolved.evidence.as_ref().is_some_and(|evidence| {
                    evidence.identifier_conflict
                        || evidence.parsing_incomplete
                        || evidence.conflicting_version_observations
                })
            {
                continue;
            }
            resolved.relationship = MatchRelationship::Probable;
            if level == MatchLevel::Exact {
                resolved.action = MatchAction::Inspect;
            }
            if !resolved
                .reasons
                .contains(&recording_match::MatchReason::RecordingScopedTitleAlias)
            {
                resolved
                    .reasons
                    .push(recording_match::MatchReason::RecordingScopedTitleAlias);
            }
            if !resolved
                .reasons
                .contains(&recording_match::MatchReason::RecordingScopedRuntimeVariant)
            {
                resolved
                    .reasons
                    .push(recording_match::MatchReason::RecordingScopedRuntimeVariant);
            }
            if let Some(evidence) = resolved.evidence.as_mut() {
                evidence.recording_scoped_title_alias =
                    Some(recording_match::RecordingScopedTitleAliasEvidence {
                        recording_id: variant.recording_id.clone(),
                        release_id: variant.release_id.clone(),
                        isrc: candidate_code.clone(),
                        requested_title: track.title.clone(),
                        recording_title: variant.recording_title.clone(),
                        release_track_title: variant.release_track_title.clone(),
                        candidate_title,
                    });
                evidence.recording_scoped_runtime_variant =
                    Some(recording_match::RecordingScopedRuntimeVariantEvidence {
                        recording_id: variant.recording_id.clone(),
                        release_id: variant.release_id.clone(),
                        isrc: candidate_code.clone(),
                        recording_title: variant.recording_title.clone(),
                        release_track_title: variant.release_track_title.clone(),
                        requested_artist_credit: track.artist.clone(),
                        release_artist_credit: variant.release_artist_credit.clone(),
                        requested_runtime_seconds: original_request_runtime,
                        release_runtime_seconds: variant.duration_seconds,
                        candidate_runtime_seconds: Some(candidate_runtime),
                    });
                evidence.recording_scoped_credit_variant =
                    Some(recording_match::RecordingScopedCreditVariantEvidence {
                        recording_id: variant.recording_id.clone(),
                        release_id: variant.release_id.clone(),
                        isrc: candidate_code.clone(),
                        requested_artist_credit: track.artist.clone(),
                        release_artist_credit: variant.release_artist_credit.clone(),
                        release_artist_names: variant.release_artist_names.clone(),
                        release_artist_ids: variant.release_artist_ids.clone(),
                    });
                if let Some(membership) = scoped_isrc_membership.clone() {
                    evidence.recording_scoped_isrc_membership = Some(membership);
                }
            }
            if priority(&resolved) < priority(&best) || best.action == MatchAction::Reject {
                best = resolved;
                best_request = occurrence_request;
            }
        }
    }
    // A validated Soulseek filename is only uploader-caption evidence. When
    // its folder artist is an exact name owned by the request's MusicBrainz
    // artist ID, compare that spelling through a typed, cached profile alias.
    // The caption path stays Probable/Inspect under the ordinary scorer policy.
    if let Some(next) = early_folder_credit_assessment.or_else(|| {
        soulseek_folder_credit_assessment(store, track, candidate, level, stage, context)
    }) {
        if next.dimensions.artists == Comparison::Agree
            && next.dimensions.title == Comparison::Agree
            && next.dimensions.version != Comparison::Conflict
            && next.dimensions.guests != Comparison::Conflict
            && (priority(&next) <= priority(&best) || best.action == MatchAction::Reject)
        {
            best = next;
        }
    }
    if let (Some(membership), Some(evidence)) = (scoped_isrc_membership, best.evidence.as_mut()) {
        evidence.recording_scoped_isrc_membership = Some(membership);
    }
    best
}

fn soulseek_folder_credit_assessment(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    context: &mut AssessmentContext,
) -> Option<MatchAssessment> {
    if candidate.provider != "slskd" || candidate.permission == "restricted" {
        return None;
    }
    let folder_artist = recording_match::verified_soulseek_folder_artist(candidate)?;
    let variant = context.musicbrainz_credit_variant(store, track, &folder_artist)?;
    Some(
        recording_match::assess_with_scoped_artist_credit_set_variant(
            track, candidate, level, stage, &variant,
        ),
    )
}

fn safe_metadata_only_folder_credit_accept(assessment: &MatchAssessment) -> bool {
    use recording_match::{Comparison, MatchAction, MatchRelationship, ProofStrength};

    let Some(evidence) = assessment.evidence.as_ref() else {
        return false;
    };
    assessment.action == MatchAction::Accept
        && assessment.relationship == MatchRelationship::Probable
        && assessment.proof_strength == ProofStrength::MetadataOnly
        && evidence.proof_strength == ProofStrength::MetadataOnly
        && evidence.scoped_artist_credit_set_alias.is_some()
        && !evidence.identifier_conflict
        && !evidence.parsing_incomplete
        && !evidence.conflicting_version_observations
        && evidence.unresolved_annotations.is_empty()
        && assessment.dimensions.title == Comparison::Agree
        && assessment.dimensions.artists == Comparison::Agree
        && assessment.dimensions.runtime == Comparison::Agree
        && assessment.dimensions.isrc == Comparison::Unknown
        && assessment.dimensions.guests != Comparison::Conflict
        && assessment.dimensions.version != Comparison::Conflict
}

fn candidate_has_recording_identifier(candidate: &Candidate) -> bool {
    let Some(metadata) = candidate.source_metadata.as_ref() else {
        return false;
    };
    ["isrc", "recordingId", "workId"].iter().any(|field| {
        metadata[*field]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
    }) || metadata["identifiers"]
        .as_array()
        .is_some_and(|identifiers| !identifiers.is_empty())
}

pub fn assess_with_artist_credit_set_variant(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    variant: &crate::recording_identity::VerifiedArtistCreditSetVariant,
) -> MatchAssessment {
    assess_with_artist_credit_set_variant_and_options(
        store,
        track,
        candidate,
        level,
        stage,
        aliases,
        isrc_aliases,
        known_isrc,
        variant,
        &recording_match::FlexibleMatchingOptions::default(),
    )
}

pub fn assess_with_artist_credit_set_variant_and_options(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    variant: &crate::recording_identity::VerifiedArtistCreditSetVariant,
    options: &recording_match::FlexibleMatchingOptions,
) -> MatchAssessment {
    let base = assess_with_aliases_and_context(
        store,
        track,
        candidate,
        level,
        stage,
        aliases,
        isrc_aliases,
        known_isrc,
        &[],
        &mut AssessmentContext::with_flexible_options(*options),
    );
    let scoped = recording_match::assess_with_scoped_artist_credit_set_variant_and_options(
        track, candidate, level, stage, variant, options,
    );
    let scoped = cap_playback_only(track, level, scoped);
    if priority(&scoped) <= priority(&base) || base.action == MatchAction::Reject {
        scoped
    } else {
        base
    }
}
