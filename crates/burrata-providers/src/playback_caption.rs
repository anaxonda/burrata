//! Bounded YouTube caption comparisons, only for one playback. The extractor
//! replaces all search observations before we try the comparison again.
use super::*;
use burrata_core::matching::{normalize, split_balanced_trailing_parenthetical as group};

pub(super) fn exercise(track: &Track, row: &Candidate) -> bool {
    if row.provider != "youtube" {
        return false;
    }
    let caption = format!(" {} ", normalize(&row.title));
    let title = format!(" {} ", normalize(&track.title));
    [
        " dance class ",
        " workout ",
        " choreography ",
        " choreo ",
        " zumba ",
        " dance fitness ",
    ]
    .iter()
    .any(|word| caption.contains(*word) && !title.contains(*word))
}

// One changed vowel cluster in a long, otherwise identical multi-word
// rendering. Require the other field and the runtime to match exactly.
fn vowel_variant(a: &str, b: &str) -> bool {
    if !a.is_ascii() || !b.is_ascii() || a.len() < 12 || !a.contains(' ') {
        return false;
    }
    let mut differences = 0;
    let mut words = b.split_whitespace();
    for word in a.split_whitespace() {
        let Some(other) = words.next() else {
            return false;
        };
        if word != other {
            differences += 1;
            let consonants = |s: &str| s.replace(['a', 'e', 'i', 'o', 'u', 'y'], "");
            if word.len() < 5
                || word.len() != other.len()
                || word
                    .bytes()
                    .zip(other.bytes())
                    .filter(|(a, b)| a != b)
                    .count()
                    > 2
                || consonants(word) != consonants(other)
            {
                return false;
            }
        }
    }
    differences == 1 && words.next().is_none()
}

fn same_topic_name(artist: &str, channel: &str) -> bool {
    let Some(name) = channel.strip_suffix(" topic") else {
        return false;
    };
    // Keep word boundaries and consonants. A repeated consonant is often
    // written once in another romanization.
    let key = |name: &str| {
        let mut bytes = name.replace(['a', 'e', 'i', 'o', 'u'], "").into_bytes();
        bytes.dedup();
        bytes
    };
    artist.is_ascii() && artist.contains(' ') && key(artist).len() >= 7 && key(artist) == key(name)
}

/// An entire caption of the form "Local title: Performer, YYYY (Other title)".
/// Recognizing the shape is not a claim that either title is an alias.
pub(super) fn dated_credit(row: &Candidate) -> Option<(&str, &str, &str, &str)> {
    if row.provider != "youtube" {
        return None;
    }
    split_dated_credit(&row.title)
}

fn split_dated_credit(text: &str) -> Option<(&str, &str, &str, &str)> {
    if text.len() > 512 {
        return None;
    }
    let (main, other) = group(text)?;
    let (local, by) = main.split_once([':', '：'])?;
    let (credit, year) = by.rsplit_once(',')?;
    let year = year.trim();
    (year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit())).then_some((
        local.trim(),
        credit.trim(),
        year,
        other,
    ))
}

fn folded(text: &str) -> String {
    burrata_core::recording_identity::search_fold(text)
        .replace('œ', "oe")
        .replace('æ', "ae")
}

// Only the secondary title purports to match. Other parentheticals
// (including versions on the actual song) follow the ordinary AI guards.
pub(in super::super) fn secondary_title_only(
    track: &Track,
    row: &Candidate,
    names_song: impl Fn(&str) -> bool,
) -> bool {
    let Some((local, _, _, other)) = dated_credit(row) else {
        return false;
    };
    let title = folded(&track.title);
    if folded(local) == title || names_song(local) {
        return false;
    }
    let alternate = folded(other);
    names_song(other)
        || (!title.is_empty()
            && (title == alternate || title.strip_prefix("the ") == Some(alternate.as_str())))
}

// Compare every token in order. Allow one missing linking "de" immediately
// before the final place name, only in a long, distinctive ensemble credit.
fn same_ensemble(artist: &str, credit: &str) -> bool {
    let Some((start, place)) = artist.rsplit_once(' ') else {
        return false;
    };
    let words: std::collections::HashSet<_> = artist
        .split_whitespace()
        .filter(|word| word.chars().count() >= 4)
        .collect();
    words.len() >= 4
        && place.chars().count() >= 4
        && artist.split_whitespace().count() >= 6
        && (artist == credit
            || start
                .strip_suffix(" de")
                .is_some_and(|prefix| credit == format!("{prefix} {place}")))
}

/// A dated playlist entry must agree with the song at its proposed slot.
/// None leaves other caption formats to the existing album policy.
pub(crate) fn dated_album_caption(track: &Track, text: &str) -> Option<bool> {
    let parts = split_dated_credit(text)?;
    if folded(parts.0) == folded(&track.title) {
        return None;
    }
    Some(bilingual_names(track, parts).is_some())
}

fn bilingual_names(
    track: &Track,
    (local, by, year, other): (&str, &str, &str, &str),
) -> Option<(String, String, String)> {
    let identity = burrata_core::recording_identity::RecordingIdentity::from_track(track);
    let manual = &track.provenance["manualFields"];
    if !matches!(
        track.provider.as_str(),
        "spotify" | "deezer" | "itunes" | "musicbrainz" | "catalog"
    ) || track.provider_id.is_empty()
        || manual["title"] == true
        || manual["artist"] == true
        || manual["artistCredits"] == true
        || identity.identifier_conflict
        || identity.credits_uncertain
        || identity.credits.len() > 1
        || identity
            .credits
            .first()
            .is_some_and(|c| folded(&c.name) != folded(&track.artist))
        || recording_match::request_has_version_marker(track)
        || track.playback_range.is_some()
        || !matches!(&year[..2], "19" | "20")
        || track
            .recording_date
            .as_deref()
            .and_then(|d| d.get(..4))
            .is_some_and(|date| date != year)
    {
        return None;
    }
    let plain = |text: &str| {
        !text.is_empty()
            && text.len() <= 256
            && !text.contains(" - ")
            && text
                .chars()
                .all(|c| c.is_alphabetic() || c.is_whitespace() || matches!(c, '\'' | '’' | '-'))
            && !crate::search_names::names_a_version(text)
            && !folded(text).split_whitespace().any(|w| {
                matches!(
                    w,
                    "ad" | "advert"
                        | "advertisement"
                        | "promo"
                        | "trailer"
                        | "suite"
                        | "movement"
                        | "ii"
                        | "iii"
                        | "iv"
                )
            })
    };
    if ![local, other, by, &track.title, &track.artist]
        .into_iter()
        .all(plain)
    {
        return None;
    }
    let artist = folded(&track.artist);
    let title = folded(&track.title);
    let other = folded(other);
    let local = folded(local);
    if !same_ensemble(&artist, &folded(by))
        || other.chars().count() < 12
        || other.split_whitespace().count() < 3
        || local.chars().count() < 10
        || local.split_whitespace().count() < 3
        || (title != other && title.strip_prefix("the ") != Some(other.as_str()))
    {
        return None;
    }
    Some((artist, title, local))
}

/// The aligned edition supplies the missing title context. Still require
/// the same caption and the usual fresh ID, credits, length and version.
pub(crate) fn album_extraction_matches(
    store: &Store,
    track: &Track,
    chosen: &Candidate,
    fresh: Option<&Candidate>,
) -> bool {
    if crate::album_fallback::album_source(chosen).is_some_and(|m| m["linked"] == true) {
        let Some(row) = fresh else { return false };
        let Some(meta) = row.source_metadata.as_ref() else {
            return false;
        };
        let music = &meta[crate::youtube_autoplay_metadata::FIELDS_KEY];
        let Some(id) = chosen.id.strip_prefix("youtube:") else {
            return false;
        };
        if row.id != chosen.id
            || row.provider != "youtube"
            || row.title != chosen.title
            || meta["resolvedProviderId"] != id
            || meta["sourceMetadataOrigin"] != "ytDlpFullInfo"
            || (!music.is_null() && music["videoId"] != id)
            || !track
                .duration_seconds
                .zip(row.duration_seconds)
                .is_some_and(|(a, b)| (a - b).abs() <= 2.)
            || row.chapters.as_ref().is_some_and(|c| !c.is_empty())
            || exercise(track, row)
            || [
                "identityMetadataUncertain",
                "youtubeDescriptionNamesOtherPerformance",
                "isPreview",
                "isFullAlbum",
            ]
            .iter()
            .any(|k| meta[*k] == true)
            || music["invalidTrack"] == true
            || music["live"] == true
            || !crate::youtube_recording_metadata::catalog_context_matches_request(track, meta)
            || !crate::album_fallback::playlist_link::still_selected(store, track, chosen)
        {
            return false;
        }
        if dated_album_caption(track, &chosen.title).is_none() {
            use recording_match::MatchReason::*;
            let check =
                recording_match::assess(track, row, MatchLevel::Balanced, MatchStage::Resolved);
            let d = &check.dimensions;
            let credit = |value: &Value| {
                value
                    .as_str()
                    .is_some_and(|artist| folded(artist) == folded(&track.artist))
            };
            return ![
                d.artists, d.title, d.guests, d.version, d.runtime, d.isrc, d.work,
            ]
            .contains(&Comparison::Conflict)
                && !check.reasons.iter().any(|reason| {
                    matches!(
                        reason,
                        SourceIdentityConflict
                            | ConflictingRequestIdentifiers
                            | ConflictingRequestVersions
                            | ConflictingCandidateVersions
                            | PermissionRestricted
                            | FullAlbumContent
                    )
                })
                && [
                    &music["artist"],
                    &music["topicArtist"],
                    &meta["artist"],
                    &meta["catalogArtist"],
                ]
                .into_iter()
                .all(|v| v.is_null() || credit(v))
                && ["artists", "artistNames", "youtubeGeneratedArtistCredits"]
                    .into_iter()
                    .all(|k| {
                        meta[k].is_null()
                            || meta[k]
                                .as_array()
                                .is_some_and(|a| a.len() == 1 && credit(&a[0]))
                    })
                && music["track"]
                    .as_str()
                    .is_none_or(|v| v == row.title || folded(v) == folded(&track.title));
        }
    }
    // A validated chapter inherits a whole-album heading and runtime.
    // This gate compares individual song uploads only.
    if crate::album_fallback::album_source(chosen).is_some_and(|source| source["kind"] == "video")
        || dated_album_caption(track, &chosen.title).is_none()
    {
        return true;
    }
    let Some(fresh) = fresh.filter(|row| {
        row.id == chosen.id && row.provider == "youtube" && row.title == chosen.title
    }) else {
        return false;
    };
    let ordinary =
        recording_match::assess(track, fresh, MatchLevel::Balanced, MatchStage::Resolved);
    let Some((request, projected, _)) =
        comparison(store, track, fresh, MatchStage::Resolved, &ordinary)
    else {
        return false;
    };
    let checked = recording_match::assess(
        &request,
        &projected,
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    checked.action == MatchAction::Accept
        && checked.dimensions.artists == Comparison::Agree
        && checked.dimensions.title == Comparison::Agree
        && checked.relationship != MatchRelationship::Alternative
        && crate::youtube_recording_metadata::catalog_context_matches_request(
            track,
            fresh.source_metadata.as_ref().unwrap_or(&Value::Null),
        )
}

/// A separate catalog title or recording identifier can explain the local
/// title. Without it, offer a choice only. Never use an upload or reissue
/// date as the recording date.
fn bilingual_needs_review(
    store: &Store,
    track: &Track,
    row: &Candidate,
    ordinary: &MatchAssessment,
    parts: (&str, &str, &str, &str),
) -> Option<bool> {
    let meta = row.source_metadata.as_ref()?;
    let music = &meta[crate::youtube_autoplay_metadata::FIELDS_KEY];
    let (artist, title, local) = bilingual_names(track, parts)?;
    let id = row.id.strip_prefix("youtube:")?;
    if row.chapters.as_ref().is_some_and(|c| !c.is_empty())
        || music["invalidTrack"] == true
        || music["live"] == true
        || exercise(track, row)
        || !valid_youtube_video_id(id)
        || meta["resolvedProviderId"].as_str()? != id
        || (!music.is_null() && music["videoId"].as_str()? != id)
        || ordinary.reasons.iter().any(|r| {
            matches!(
                r,
                recording_match::MatchReason::SourceIdentityConflict
                    | recording_match::MatchReason::ConflictingRequestIdentifiers
                    | recording_match::MatchReason::ConflictingRequestVersions
                    | recording_match::MatchReason::ConflictingCandidateVersions
            )
        })
    {
        return None;
    }
    // A separate credit is a veto even if the caption contains a complete
    // match. Leave the original fields in place for the shared evaluator.
    for field in [
        &music["artist"],
        &music["topicArtist"],
        &meta["artist"],
        &meta["catalogArtist"],
    ] {
        if !field.is_null() && folded(field.as_str()?) != artist {
            return None;
        }
    }
    for field in ["artists", "artistNames", "youtubeGeneratedArtistCredits"] {
        if !meta[field].is_null() {
            let [credit] = meta[field].as_array()?.as_slice() else {
                return None;
            };
            if folded(credit.as_str()?) != artist {
                return None;
            }
        }
    }
    let mut corroborated = ordinary.dimensions.isrc == Comparison::Agree;
    if let Some(name) = music["track"].as_str().filter(|s| *s != row.title) {
        if folded(name) != title {
            return None;
        }
        corroborated = true;
    }
    if !corroborated {
        corroborated = crate::lyrics_aliases::cached_playback_titles(store, track)
            .titles()
            .iter()
            .any(|name| folded(name) == local);
    }
    Some(!corroborated)
}

pub(super) fn comparison(
    store: &Store,
    track: &Track,
    row: &Candidate,
    stage: MatchStage,
    ordinary: &MatchAssessment,
) -> Option<(Track, Candidate, bool)> {
    let delta = (track.duration_seconds? - row.duration_seconds?).abs();
    if !delta.is_finite()
        || delta > 2.0
        || track.duration_seconds? <= 30.
        || ordinary.dimensions.runtime != Comparison::Agree
        || ordinary.dimensions.isrc == Comparison::Conflict
        || ordinary.dimensions.work == Comparison::Conflict
        || ordinary.dimensions.version == Comparison::Conflict
        || ordinary.dimensions.guests == Comparison::Conflict
        || recording_match::request_has_version_marker(track)
        || recording_match::candidate_has_version_marker(track, row)
        || track.playback_range.is_some()
    {
        return None;
    }
    let meta = row.source_metadata.as_ref().unwrap_or(&Value::Null);
    let music = &meta[crate::youtube_autoplay_metadata::FIELDS_KEY];
    if stage == MatchStage::Resolved
        && (meta["sourceMetadataOrigin"] != "ytDlpFullInfo"
            || meta["resolvedProviderId"].as_str()? != row.id.strip_prefix("youtube:")?)
        || meta["identityMetadataUncertain"] == true
        || meta["youtubeDescriptionNamesOtherPerformance"] == true
        || meta["isPreview"] == true
        || meta["isFullAlbum"] == true
    {
        return None;
    }
    let channel = normalize(
        music["channelName"]
            .as_str()
            .or(meta["channel"].as_str())
            .or(row.uploader.as_deref())?,
    );
    let artist = normalize(&track.artist);
    let title = normalize(&track.title);
    let raw = normalize(&row.title);
    let caption = raw.strip_suffix(" official audio").unwrap_or(&raw);
    if artist.is_empty() || title.is_empty() || channel.is_empty() {
        return None;
    }
    let own = channel == artist
        || channel == format!("{artist} topic")
        || channel
            .strip_suffix("official")
            .is_some_and(|n| n.trim_end() == artist.replace(' ', ""));
    if channel.ends_with(" topic") && !own && !same_topic_name(&artist, &channel) {
        return None;
    }
    let mut request = track.clone();
    let full = format!("{title} {artist}");
    let exact_pair = caption == full || caption == format!("{artist} {title}");
    let mut performer = track.artist.as_str();
    let mut needs_review = false;
    if let Some(parts) = dated_credit(row) {
        needs_review = bilingual_needs_review(store, track, row, ordinary, parts)?;
    } else if exercise(track, row) {
        // Allow only a complete title and credit, with no version words in
        // the class description. Never infer a recording from the instructor.
        let middle = caption.strip_prefix(&format!("{title} "))?;
        let (labels, instructor) = middle.split_once(&format!(" {artist} "))?;
        if crate::search_names::names_a_version(labels)
            || crate::search_names::names_a_version(instructor)
            || !["zumba ", "workout ", "choreography ", "dance class "]
                .iter()
                .any(|s| instructor.starts_with(*s))
        {
            return None;
        }
    } else if exact_pair {
        // A complete credit in another script needs no Latin channel alias.
        if crate::search_names::latin_only(&artist) == crate::search_names::latin_only(&channel)
            && caption == raw
        {
            return None;
        }
    } else if own && caption == title {
        if !recording_match::candidate_is_official_or_verified_artist(row)
            && crate::search_names::latin_only(&artist) == crate::search_names::latin_only(&title)
        {
            return None;
        }
    } else if raw.ends_with(" official audio") && caption.starts_with(&format!("{full} ")) {
        // An album label followed by the song title again.
        let label = caption
            .strip_prefix(&format!("{full} "))?
            .strip_suffix(&format!(" {title}"))?;
        if label.split_whitespace().count() != 1 || crate::search_names::names_a_version(label) {
            return None;
        }
    } else if own && caption.ends_with(&format!(" {title}")) {
        // The channel identifies the uploader, not the words before the song.
        let prefix = caption.strip_suffix(&format!(" {title}"))?;
        if crate::search_names::latin_only(prefix)? == crate::search_names::latin_only(&artist)?
            || crate::search_names::names_a_version(prefix)
            || track.provenance["manualFields"]["artist"] == true
            || track.provenance["manualFields"]["artistCredits"] == true
            || !(crate::search_names::cached_track_artist_names(store, track, &track.artist)
                .iter()
                .any(|alias| normalize(&alias.name) == prefix)
                || crate::native_names::cached(store, track)
                    .artists
                    .iter()
                    .any(|alias| normalize(alias) == prefix))
        {
            return None;
        }
    } else if own {
        let (base, label) = group(&track.title)?;
        let label = normalize(label);
        if ["feat ", "ft ", "featuring "]
            .iter()
            .any(|p| label.starts_with(*p))
            && normalize(base) == caption
        {
            request.title = base.to_owned();
        } else {
            let (other, subtitle) = group(&row.title)?;
            // A repeated subtitle alone cannot identify either primary title.
            fn numbers(text: &str) -> impl Iterator<Item = &str> {
                text.split(|c: char| !c.is_numeric())
                    .filter(|part| !part.is_empty())
            }
            if label.chars().count() < 6
                || normalize(subtitle) != label
                || crate::search_names::names_a_version(&label)
                || crate::search_names::latin_only(base)? == crate::search_names::latin_only(other)?
                || crate::search_names::names_a_version(other)
                || crate::search_names::names_a_version(base)
                || numbers(base).ne(numbers(other))
                || (ordinary.dimensions.isrc != Comparison::Agree
                    && !crate::lyrics_aliases::contains_playback_title(
                        crate::lyrics_aliases::cached_playback_titles(store, track).titles(),
                        other,
                    ))
            {
                return None;
            }
            request.title = subtitle.to_owned();
        }
    } else if caption == title
        && same_topic_name(&artist, &channel)
        && crate::search_names::has_native_script(&title)
    {
        performer = channel.strip_suffix(" topic")?;
    } else if let Some((base, label)) =
        group(&track.artist).filter(|_| raw.ends_with(" official audio"))
    {
        if base.split_whitespace().count() < 2
            || label.split_whitespace().count() != 1
            || crate::search_names::names_a_version(label)
            || caption != format!("{title} {}", normalize(base))
        {
            return None;
        }
        performer = base;
    } else if delta == 0.
        && caption
            .strip_prefix(&format!("{artist} "))
            .is_some_and(|t| vowel_variant(&title, t))
    {
        request.title = caption.strip_prefix(&format!("{artist} "))?.to_owned();
    } else {
        let (credit, rest) = caption.split_once(&format!(" {title} "))?;
        if delta != 0.
            || !vowel_variant(&artist, credit)
            || crate::search_names::latin_only(rest)?
            || crate::search_names::names_a_version(rest)
        {
            return None;
        }
        performer = credit;
    }
    // The display text cannot supersede a separately supplied recording
    // title, or an explicit credit for another performer.
    for field in ["track", "catalogTitle"] {
        if let Some(name) = meta[field].as_str() {
            if name != row.title && normalize(name) != normalize(&request.title) {
                return None;
            }
        }
    }
    if ordinary.dimensions.artists == Comparison::Conflict
        && ["artists", "artistNames", "artist", "catalogArtist"]
            .iter()
            .any(|field| !meta[*field].is_null())
        && performer == track.artist.as_str()
    {
        return None;
    }
    if performer != track.artist.as_str() {
        let identity = burrata_core::recording_identity::RecordingIdentity::from_track(track);
        if track.provenance["manualFields"]["artist"] == true
            || identity.credits.len() > 1
            || identity.credits_uncertain
            || identity
                .credits
                .first()
                .is_some_and(|c| normalize(&c.name) != artist)
        {
            return None;
        }
        request =
            crate::recording_match_context::with_performers(&request, &[performer.to_owned()]);
    }
    // Reparse in artist-first order. Keep structured fields, so a
    // conflicting performer, identifier, version or permission still vetoes it.
    let mut comparison = row.clone();
    comparison.title = format!("{performer} - {}", request.title);
    // Flat yt-dlp rows duplicate the display caption into both title fields.
    // Correct only those copies, never a separately supplied track name.
    if stage == MatchStage::Search && meta["sourceMetadataOrigin"] == "ytDlpCandidateMetadata" {
        let fields = comparison.source_metadata.as_mut()?;
        for field in ["track", "catalogTitle"] {
            if fields[field].as_str() == Some(row.title.as_str()) {
                fields[field] = json!(request.title);
            }
        }
    }
    Some((request, comparison, needs_review))
}
