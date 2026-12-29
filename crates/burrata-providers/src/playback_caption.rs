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

pub(super) fn comparison(
    store: &Store,
    track: &Track,
    row: &Candidate,
    stage: MatchStage,
    ordinary: &MatchAssessment,
) -> Option<(Track, Candidate)> {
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
    if exercise(track, row) {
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
    Some((request, comparison))
}
