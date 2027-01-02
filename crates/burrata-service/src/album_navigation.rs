//! Album navigation resolves recording membership separately from display text.
pub use burrata_core::album_membership::recording_member;
use burrata_core::album_membership::{
    album_artist, credit_names_match, key, unstructured_credit_parts,
};
use burrata_core::models::Track;
use burrata_providers::artists::{ArtistRef, ArtistReleasePage, ArtistReleaseRef};

use sha2::{Digest, Sha256};

pub use burrata_providers::album_ranking::*;
const MEMBERSHIP_CACHE: &str = "navigation.album-membership.v5";
const MEMBERSHIP_CHOICES_CACHE: &str = "navigation.album-choices.v1";
const MEMBERSHIP_TTL: u64 = 30 * 24 * 60 * 60;
fn cache_key(track: &Track) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            serde_json::json!({
                "id":track.id,"provider":track.provider,"providerId":track.provider_id,
                "title":track.title,"artist":track.artist,"album":track.album,
                "albumArtist":track.album_artist,"duration":track.duration_seconds,
                "version":track.version,"isrc":track.isrc,"sourceUrl":track.source_url,
                "playbackRange":track.playback_range,
                "sourceKind":track.provenance["sourceKind"],
                "albumBrowseId":track.provenance["albumBrowseId"],
                "artistCredits":burrata_core::recording_identity::declared_credit_names(track),
                "identity":burrata_core::recording_identity::RecordingIdentity::from_track(track),
                "recordingContext":track.provenance["recordingContext"],
                "manualFields":track.provenance["manualFields"]
            })
            .to_string()
            .as_bytes()
        )
    )
}
fn release_credit_matches(
    credits: &[burrata_providers::artists::ArtistCredit],
    artist: &str,
    parts: &[String],
) -> bool {
    let names = credits
        .iter()
        .map(|credit| credit.name.clone())
        .collect::<Vec<_>>();
    credit_names_match(&names, artist, parts)
}

/// Prefer the credit for the whole display name, then for the lead (first)
/// joined part, then for any other joined part.
fn matching_release_credit<'a>(
    credits: &'a [burrata_providers::artists::ArtistCredit],
    artist: &str,
    parts: &[String],
) -> Option<&'a burrata_providers::artists::ArtistCredit> {
    credits
        .iter()
        .find(|credit| key(&credit.name) == key(artist))
        .or_else(|| {
            if parts.len() < 2 || !release_credit_matches(credits, artist, parts) {
                return None;
            }
            parts.iter().find_map(|part| {
                credits
                    .iter()
                    .find(|credit| key(&credit.name) == key(part) && credit.artist.is_some())
            })
        })
}

/// A Bandcamp browser capture records its album page only in import
/// metadata. The URL is offered as the source album page (never as proof of
/// catalog membership) when it is a canonical album URL on the same Bandcamp
/// site as the captured track (and artist page, when present).
fn bandcamp_capture_album_url(track: &Track) -> Option<String> {
    let provenance = &track.provenance;
    if track.provider != "bandcamp" || provenance["captureProvider"] != "bandcamp" {
        return None;
    }
    let metadata = &provenance["importMetadata"];
    let album = url::Url::parse(metadata["albumUrl"].as_str()?).ok()?;
    let host = album.host_str()?.to_owned();
    let same_site = |value: &str| {
        url::Url::parse(value)
            .ok()
            .is_some_and(|url| url.scheme() == "https" && url.host_str() == Some(host.as_str()))
    };
    let segments = album.path_segments()?.collect::<Vec<_>>();
    if album.scheme() != "https"
        || !host.ends_with(".bandcamp.com")
        || host.len() > 128
        || album.port().is_some()
        || !album.username().is_empty()
        || album.password().is_some()
        || album.query().is_some()
        || album.fragment().is_some()
        || segments.len() != 2
        || segments[0] != "album"
        || segments[1].is_empty()
        || segments[1].len() > 200
        || !segments[1]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || !same_site(&track.source_url)
        || metadata["artistUrl"]
            .as_str()
            .is_some_and(|artist| !same_site(artist))
    {
        return None;
    }
    Some(album.to_string())
}

// Radio song metadata often has no duration. For album navigation, require
// the station's album, artist and song to agree with the catalog tracklist.
fn radio_without_duration(track: &Track) -> bool {
    track.provider == "radio_song"
        && track.provenance["sourceKind"] == "radioSong"
        && track.duration_seconds.is_none()
}

// Station and catalogue titles differ by edition labels that do not change the
// song ("Wild Horses - 2009 Remaster"). Compare the base title and any real
// version label (live, acoustic, remix) but ignore remaster/stereo/mono labels.
fn radio_title_parts(title: &str, version: Option<&str>) -> (String, Option<String>) {
    let parsed = burrata_core::recording_identity::parse_title(title);
    let version = version
        .map(str::to_owned)
        .or(parsed.version)
        .map(|label| key(&label))
        .filter(|label| {
            !label.is_empty()
                && !label.contains("remaster")
                && !matches!(label.as_str(), "stereo" | "mono")
        });
    (key(&parsed.title), version)
}

pub fn radio_album_member(
    request: &Track,
    album_title: &str,
    edition_artist: Option<&ArtistRef>,
    tracks: &[Track],
) -> bool {
    let (title, request_version) = radio_title_parts(&request.title, request.version.as_deref());
    let artist = key(&request.artist);
    let identity = burrata_core::recording_identity::RecordingIdentity::from_track(request);
    if !radio_without_duration(request)
        || title.is_empty()
        || artist.is_empty()
        || identity.identifier_conflict
        || request
            .album
            .as_deref()
            .is_none_or(|album| key(album) != key(album_title))
    {
        return false;
    }
    tracks
        .iter()
        .filter(|member| {
            let (member_title, member_version) =
                radio_title_parts(&member.title, member.version.as_deref());
            member_title == title
                && (key(&member.artist) == artist
                    || edition_artist.is_some_and(|edition_artist| {
                        // MusicBrainz can credit the same performer differently on
                        // the recording and its edition. Require the exact artist
                        // ID on the song and the station's credit on the edition.
                        edition_artist.provider == "musicbrainz"
                            && member.provenance["catalogProvider"] == "musicbrainz"
                            && member.album_artist.as_deref().is_some_and(|name| key(name) == artist)
                            && member.provenance["artistCredits"].as_array().is_some_and(|credits| {
                                matches!(credits.as_slice(), [credit]
                                    if credit["artist"]["provider"] == "musicbrainz"
                                        && credit["artist"]["id"].as_str() == Some(edition_artist.id.as_str()))
                            })
                    }))
                && member_version == request_version
                && match (request.isrc.as_deref(), member.isrc.as_deref()) {
                    (Some(a), Some(b)) => burrata_core::recording_identity::normalize_isrc(a)
                        .zip(burrata_core::recording_identity::normalize_isrc(b))
                        .is_some_and(|(a, b)| a == b),
                    _ => true,
                }
        })
        .count()
        == 1
}

async fn resolve_credited_radio_edition(
    artists: &burrata_providers::artists::ArtistService,
    credentials: &burrata_providers::artists::ArtistCredentials,
    track: &Track,
    album: &str,
) -> Option<AlbumResolution> {
    if !radio_without_duration(track) {
        return None;
    }
    let editions = artists
        .find_musicbrainz_credited_editions(album, &track.artist)
        .await?;
    let mut verified_groups = std::collections::HashSet::new();
    let mut choices = Vec::new();
    let group_count = editions
        .iter()
        .map(|(_, _, group)| group)
        .collect::<std::collections::HashSet<_>>()
        .len();
    for (release, artist, group) in editions.into_iter().take(6) {
        if verified_groups.contains(&group) {
            continue;
        }
        let Ok(tracks) = artists
            .get_release_tracks(&release, &artist, credentials)
            .await
        else {
            continue;
        };
        if !verified_edition_tracks(&release, &group, &tracks) {
            continue;
        }
        let Some(release) = fetched_edition(release, &tracks) else {
            continue;
        };
        if radio_album_member(track, &release.title, Some(&artist), &tracks) {
            verified_groups.insert(group);
            choices.push(AlbumChoice {
                release,
                artist,
                reason: "Station metadata matches a single song on this album".into(),
                evidence: AlbumMembershipEvidence::RadioTracklistMatch,
            });
        }
    }
    select_verified_albums(choices, group_count == 1)
}

async fn resolve_single_credited_edition(
    artists: &burrata_providers::artists::ArtistService,
    credentials: &burrata_providers::artists::ArtistCredentials,
    track: &Track,
    album: &str,
    artist: &str,
) -> Option<AlbumResolution> {
    let editions = artists
        .find_musicbrainz_credited_editions(album, artist)
        .await?;
    let [(release, artist, group)] = editions.as_slice() else {
        return None;
    };
    let tracks = artists
        .get_release_tracks(release, artist, credentials)
        .await
        .ok()?;
    if !verified_edition_tracks(release, group, &tracks) || !recording_member(track, &tracks) {
        return None;
    }
    let release = fetched_edition(release.clone(), &tracks)?;
    (key(&release.title) == key(album)).then(|| AlbumResolution::Resolved {
        destination: AlbumChoice {
            release,
            artist: artist.clone(),
            reason: "Matching recording in the independently fetched release tracklist".into(),
            evidence: AlbumMembershipEvidence::RecordingOccurrence,
        },
    })
}

fn select_verified_albums(
    mut choices: Vec<AlbumChoice>,
    complete: bool,
) -> Option<AlbumResolution> {
    match choices.len() {
        0 => None,
        1 if complete => Some(AlbumResolution::Resolved {
            destination: choices.remove(0),
        }),
        _ => Some(AlbumResolution::Ambiguous { choices }),
    }
}

fn verified_edition_tracks(release: &ArtistReleaseRef, group: &str, tracks: &[Track]) -> bool {
    complete_catalog_timeline(tracks)
        && tracks[0].provenance["releaseId"] == release.release.id
        && (group == release.release.id || tracks[0].provenance["releaseGroupId"] == group)
}

/// How the rows of a recording search are compared with the track.
#[derive(Clone, Copy, PartialEq)]
enum RecordingNames {
    Same,
    /// The search was for the recording code, so title and performers may be written in another
    /// script.
    Translated,
}

struct RecordingAlbumHint {
    recording_id: String,
    release: ArtistReleaseRef,
    artist: ArtistRef,
    group: String,
    priority: u8,
}

fn recording_album_releases(
    track: &Track,
    title: &burrata_core::recording_identity::ParsedRecordingTitle,
    performers: &[String],
    isrc: Option<&str>,
    response: &serde_json::Value,
    compare: RecordingNames,
) -> Option<Vec<RecordingAlbumHint>> {
    let translated = |wanted: &str, found: &str| {
        compare == RecordingNames::Translated
            && isrc.is_some()
            && track.duration_seconds.is_some()
            && burrata_core::text_fold::in_different_scripts(wanted, found)
    };
    use burrata_core::recording_identity::{normalize_isrc, parse_title};
    use burrata_store::spotify_mb_crosswalk::valid_mbid;
    let recordings = response["recordings"].as_array()?;
    if response["offset"].as_u64() != Some(0)
        || response["count"].as_u64() != Some(recordings.len() as u64)
        || recordings.len() > 12
    {
        return None;
    }
    let expected_version = track
        .version
        .as_deref()
        .or(title.version.as_deref())
        .map(key);
    let names = |row: &serde_json::Value| -> Option<Vec<String>> {
        row["artist-credit"]
            .as_array()?
            .iter()
            .map(|credit| credit["name"].as_str().map(key))
            .collect()
    };
    let expected_names = performers
        .iter()
        .map(|artist| key(artist))
        .collect::<Vec<_>>();
    let album = track.album.as_deref().map(key);
    let mut hints = Vec::new();
    for recording in recordings {
        let Some(recording_id) = recording["id"].as_str().filter(|id| valid_mbid(id)) else {
            continue;
        };
        let Some(credited_title) = recording["title"].as_str().map(parse_title) else {
            continue;
        };
        let performer_names = names(recording);
        let same_performers = performer_names.as_ref().is_some_and(|found| {
            found == &expected_names
                || found.len() == expected_names.len()
                    && found
                        .iter()
                        .zip(&expected_names)
                        .all(|(found, wanted)| found == wanted || translated(wanted, found))
        });
        if key(&credited_title.title) != key(&title.title)
            && !translated(&title.title, &credited_title.title)
            || credited_title.version.as_deref().map(key) != expected_version
            || credited_title.soundtrack.as_deref().map(key) != title.soundtrack.as_deref().map(key)
            || credited_title
                .featured_credit
                .as_deref()
                .is_some_and(|guest| performers.get(1).is_none_or(|name| key(guest) != key(name)))
            || !same_performers
            || isrc.is_some_and(|expected| {
                !recording["isrcs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|item| item.as_str().and_then(normalize_isrc).as_deref() == Some(expected))
            })
            || track.duration_seconds.is_some_and(|seconds| {
                !recording["length"]
                    .as_u64()
                    .is_some_and(|ms| (seconds - ms as f64 / 1000.0).abs() <= 2.0)
            })
        {
            continue;
        }
        let Some(artist_id) = recording["artist-credit"][0]["artist"]["id"]
            .as_str()
            .filter(|id| valid_mbid(id))
        else {
            continue;
        };
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: artist_id.to_owned(),
        };
        for release in recording["releases"].as_array().into_iter().flatten() {
            let Some(id) = release["id"].as_str().filter(|id| valid_mbid(id)) else {
                continue;
            };
            let group = &release["release-group"];
            let group_id = group["id"]
                .as_str()
                .filter(|id| valid_mbid(id))
                .unwrap_or(id);
            let original = release["status"] == "Official"
                && group["primary-type"] == "Album"
                && group["secondary-types"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
                && names(release) == performer_names;
            let Some(release) =
                burrata_providers::artists::parse_musicbrainz_release(release, &artist)
            else {
                continue;
            };
            let priority = if album.as_ref() == Some(&key(&release.title)) {
                0
            } else if original {
                1
            } else {
                2
            };
            hints.push(RecordingAlbumHint {
                recording_id: recording_id.to_owned(),
                release,
                artist: artist.clone(),
                group: group_id.to_owned(),
                priority,
            });
        }
    }
    hints.sort_by_key(|hint| {
        (
            hint.priority,
            hint.group.clone(),
            hint.release
                .release_date
                .as_deref()
                .filter(|date| !date.is_empty())
                .unwrap_or("9999")
                .to_owned(),
            hint.release.release.id.clone(),
        )
    });
    hints.dedup_by(|a, b| {
        a.release.release == b.release.release && a.recording_id == b.recording_id
    });
    Some(hints)
}

async fn resolve_recording_albums(
    artists: &burrata_providers::artists::ArtistService,
    credentials: &burrata_providers::artists::ArtistCredentials,
    track: &Track,
) -> Option<AlbumResolution> {
    use burrata_core::recording_identity::{
        declared_credit_names, normalize_isrc, parse_title, RecordingIdentity,
    };
    let title = parse_title(&track.title);
    let identity = RecordingIdentity::from_track(track);
    let isrc = identity.isrc;
    if track.playback_range.is_some()
        || title.title.trim().is_empty()
        || title.title.chars().count() > 120
        || track
            .isrc
            .as_deref()
            .is_some_and(|code| normalize_isrc(code).is_none())
        || identity.identifier_conflict
        || !radio_without_duration(track)
            && isrc.is_none()
            && !track
                .duration_seconds
                .is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
    {
        return None;
    }
    let mut performers = declared_credit_names(track)
        .unwrap_or_else(|| unstructured_credit_parts(track, &track.artist));
    if let Some(guest) = &title.featured_credit {
        if !performers.iter().any(|name| key(name) == key(guest)) {
            performers.push(guest.clone());
        }
    }
    if performers.len() > 4
        || performers
            .iter()
            .any(|artist| artist.trim().is_empty() || artist.chars().count() > 120)
    {
        return None;
    }
    let response = artists
        .album_recording_search(&title.title, &performers, isrc.as_deref())
        .await
        .ok()?;
    let mut hints = recording_album_releases(
        track,
        &title,
        &performers,
        isrc.as_deref(),
        &response,
        RecordingNames::Same,
    )?;
    if let (true, Some(code), true) = (hints.is_empty(), &isrc, track.duration_seconds.is_some()) {
        let response = artists.album_recordings_by_code(code).await.ok()?;
        hints = recording_album_releases(
            track,
            &title,
            &performers,
            isrc.as_deref(),
            &response,
            RecordingNames::Translated,
        )?;
    }
    let best = hints.first()?.priority;
    let candidates = hints
        .into_iter()
        .take_while(|hint| hint.priority == best)
        .collect::<Vec<_>>();
    let group_count = candidates
        .iter()
        .map(|hint| &hint.group)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let mut verified = std::collections::HashSet::new();
    let mut choices = Vec::new();
    for hint in candidates.into_iter().take(6) {
        if verified.contains(&hint.group) {
            continue;
        }
        let Ok(tracks) = artists
            .get_release_tracks(&hint.release, &hint.artist, credentials)
            .await
        else {
            continue;
        };
        if !verified_edition_tracks(&hint.release, &hint.group, &tracks)
            || tracks
                .iter()
                .filter(|track| track.provenance["recordingId"] == hint.recording_id)
                .count()
                != 1
        {
            continue;
        }
        let Some(release) = fetched_edition(hint.release, &tracks) else {
            continue;
        };
        verified.insert(hint.group);
        choices.push(AlbumChoice {
            release,
            artist: hint.artist,
            reason: "The catalog recording appears in the verified tracklist".into(),
            evidence: AlbumMembershipEvidence::RecordingOccurrence,
        });
    }
    // A recording match confirms membership, but a compilation alone does not
    // establish which album the listener intended.
    select_verified_albums(choices, group_count == 1 && best < 2)
}

/// "… (10th Anniversary Edition)" and "… (Radio Edit - feat. Someone)" name an edition: its text
/// without the brackets and guests. `None` when the album is not named like that.
fn bracketed_edition(album: &str) -> Option<String> {
    use burrata_core::{matching::split_balanced_trailing_parenthetical, recording_identity};
    let guests = |label: &str| {
        recording_identity::parse_title(&format!("Song ({label})"))
            .featured_credit
            .is_some()
    };
    let (base, label) = split_balanced_trailing_parenthetical(album)?;
    let edition = match label.split_once(" - ") {
        Some((edition, rest)) if guests(rest) => edition,
        _ => label,
    };
    (!guests(edition) && !key(base).is_empty() && !key(edition).is_empty())
        .then(|| key(&format!("{base} {edition}")))
}

/// The recording a version label names: "(Radio Edit - feat. Someone)" is a "radio edit". `None`
/// for guests alone, for a label of the release, such as a remaster, and for any other words.
fn stated_version(label: &str) -> Option<String> {
    use burrata_core::recording_identity::{
        canonical_version_key, is_release_version, parse_title, version_categories,
    };
    let guests = |label: &str| {
        parse_title(&format!("Song ({label})"))
            .featured_credit
            .is_some()
    };
    let label = label.trim();
    let label = label
        .strip_prefix('(')
        .and_then(|label| label.strip_suffix(')'))
        .unwrap_or(label);
    let label = match label.split_once(" - ") {
        Some((version, rest)) if guests(rest) => version,
        _ => label,
    };
    let is_version = parse_title(&format!("Song ({label})")).version.is_some()
        || version_categories(label).known();
    if !is_version || guests(label) || is_release_version(label) {
        return None;
    }
    Some(key(&canonical_version_key(label)))
        .filter(|version| !version.is_empty() && version != "album version")
}

/// The versions MusicBrainz states for a recording, in its title or in the note beside it.
fn recording_versions(recording: &serde_json::Value) -> Vec<String> {
    let title = recording["title"].as_str().unwrap_or_default();
    let title = burrata_core::recording_identity::parse_title(title);
    [
        title.version.as_deref(),
        recording["disambiguation"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter_map(stated_version)
    .collect()
}

/// Whether two version labels can name one recording. A live recording is often described with its
/// date and place: one of the labels may say less, but not something else.
fn versions_agree(left: &str, right: &str) -> bool {
    use burrata_core::recording_identity::version_categories;
    let live_details = |label: &str| {
        let words = label.split_whitespace().collect::<Vec<_>>();
        let categories = version_categories(label);
        let live = words.contains(&"live")
            && !words.contains(&"acoustic")
            && !words.contains(&"demo")
            && !categories.mix
            && !categories.cover;
        live.then(|| {
            words
                .into_iter()
                .filter(|word| !matches!(*word, "live" | "version" | "at" | "in" | "on" | "the"))
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>()
        })
    };
    left == right
        || live_details(left)
            .zip(live_details(right))
            .is_some_and(|(left, right)| left.is_subset(&right) || right.is_subset(&left))
}

/// Editions of one album with the whole requested name that contain the recording with this
/// code. MusicBrainz often keeps the edition as a note beside the title.
fn named_editions(
    track: &Track,
    edition: &str,
    artist: &str,
    title: &str,
    isrc: &str,
    response: &serde_json::Value,
) -> Option<Vec<(String, String, ArtistReleaseRef, ArtistRef)>> {
    use burrata_core::recording_identity::{normalize_isrc, parse_title};
    use burrata_store::spotify_mb_crosswalk::valid_mbid;
    let recordings = response["recordings"].as_array()?;
    if response["count"].as_u64() != Some(recordings.len() as u64) {
        return None;
    }
    // The version the track names, in its title or beside it.
    let wanted = burrata_core::matching::split_balanced_trailing_parenthetical(&track.title)
        .map(|(_, label)| label)
        .into_iter()
        .chain(track.version.as_deref())
        .filter_map(stated_version)
        .collect::<Vec<_>>();
    let agree = |labels: &[String]| {
        labels
            .iter()
            .all(|left| labels.iter().all(|right| versions_agree(left, right)))
    };
    if !agree(&wanted) {
        return None;
    }
    let by_artist = |row: &serde_json::Value| {
        row["artist-credit"][0]["name"]
            .as_str()
            .is_some_and(|name| key(name) == key(artist))
    };
    let mut found = Vec::new();
    for recording in recordings {
        let same_recording = by_artist(recording)
            && recording["title"]
                .as_str()
                .is_some_and(|name| key(&parse_title(name).title) == key(title))
            && recording["isrcs"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|code| code.as_str().and_then(normalize_isrc).as_deref() == Some(isrc))
            && recording["length"]
                .as_f64()
                .zip(track.duration_seconds)
                .is_some_and(|(ms, wanted)| (ms / 1000.0 - wanted).abs() <= 2.0);
        let (Some(recording_id), Some(artist_id)) = (
            recording["id"].as_str().filter(|id| valid_mbid(id)),
            recording["artist-credit"][0]["artist"]["id"]
                .as_str()
                .filter(|id| valid_mbid(id)),
        ) else {
            continue;
        };
        // A recording code is sometimes used for another version too.
        let versions = recording_versions(recording);
        let known = !versions.is_empty();
        if !same_recording
            || known && (wanted.is_empty() || !agree(&[wanted.clone(), versions].concat()))
        {
            continue;
        }
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: artist_id.to_owned(),
        };
        for release in recording["releases"].as_array().into_iter().flatten() {
            let name = release["title"].as_str().unwrap_or_default();
            let note = release["disambiguation"].as_str().unwrap_or_default();
            let named = key(name) == edition || key(&format!("{name} {note}")) == edition;
            let Some(group) = release["release-group"]["id"]
                .as_str()
                .filter(|id| valid_mbid(id))
            else {
                continue;
            };
            // A version that the recording does not state must be the one its release is named after.
            let version_known = known
                || wanted.iter().all(|version| {
                    format!(" {} ", key(&format!("{name} {note}")))
                        .contains(&format!(" {version} "))
                });
            if !named || !version_known || release["status"] != "Official" || !by_artist(release) {
                continue;
            }
            if let Some(parsed) =
                burrata_providers::artists::parse_musicbrainz_release(release, &artist)
                    .filter(|parsed| valid_mbid(&parsed.release.id))
            {
                found.push((
                    group.to_owned(),
                    recording_id.to_owned(),
                    parsed,
                    artist.clone(),
                ));
            }
        }
    }
    found.sort_by_key(|(_, _, release, _)| {
        (
            release.release_date.clone().unwrap_or("9999".into()),
            // Of the same day, the one with the track order of a CD or download.
            release
                .format
                .as_deref()
                .is_some_and(|format| format.contains("Vinyl")),
            release.release.id.clone(),
        )
    });
    found.dedup_by(|a, b| a.2.release == b.2.release && a.1 == b.1);
    let one_album = found.iter().all(|(group, ..)| *group == found[0].0);
    one_album.then_some(found)
}

/// The edition named by the track's album, found through the recording code. The plain title
/// lookups compare the whole name and miss it, and its guests are written differently everywhere.
async fn resolve_named_edition(
    artists: &burrata_providers::artists::ArtistService,
    credentials: &burrata_providers::artists::ArtistCredentials,
    track: &Track,
    album: &str,
    artist: &str,
) -> Option<AlbumResolution> {
    use burrata_core::{
        matching::split_balanced_trailing_parenthetical,
        recording_identity::{normalize_isrc, RecordingIdentity},
    };
    let edition = bracketed_edition(album)?;
    let isrc = normalize_isrc(track.isrc.as_deref()?)?;
    if track.playback_range.is_some() || RecordingIdentity::from_track(track).identifier_conflict {
        return None;
    }
    let title = split_balanced_trailing_parenthetical(&track.title)
        .map_or(track.title.as_str(), |(base, _)| base)
        .trim();
    if [title, artist]
        .iter()
        .any(|text| key(text).is_empty() || text.chars().count() > 120)
    {
        return None;
    }
    let response = artists
        .album_recording_search(title, &[artist.to_owned()], Some(&isrc))
        .await
        .ok()?;
    let editions = named_editions(track, &edition, artist, title, &isrc, &response)?;
    for (group, recording, release, artist) in editions.into_iter().take(3) {
        let Ok(tracks) = artists
            .get_release_tracks(&release, &artist, credentials)
            .await
        else {
            continue;
        };
        let holds_recording = tracks
            .iter()
            .filter(|member| member.provenance["recordingId"] == recording)
            .count()
            == 1;
        if !holds_recording || !verified_edition_tracks(&release, &group, &tracks) {
            continue;
        }
        if let Some(release) = fetched_edition(release, &tracks) {
            return Some(AlbumResolution::Resolved {
                destination: AlbumChoice {
                    release,
                    artist,
                    reason: "The recording code appears on the edition the track names".into(),
                    evidence: AlbumMembershipEvidence::RecordingOccurrence,
                },
            });
        }
    }
    None
}

fn complete_primary_discography(page: &ArtistReleasePage, artist: &ArtistRef) -> bool {
    let coverage = page
        .source_coverage
        .iter()
        .filter(|source| source.provider == artist.provider)
        .collect::<Vec<_>>();
    let editions = page
        .items
        .iter()
        .filter(|release| release.release.provider == artist.provider)
        .collect::<Vec<_>>();
    artist.provider == "musicbrainz"
        && page.artist == *artist
        && page.next_cursor.is_none()
        && coverage.len() == 1
        && coverage[0].status == "available"
        && !editions.is_empty()
        && editions.iter().all(|release| {
            burrata_store::spotify_mb_crosswalk::valid_mbid(&release.release.id)
                && release.source_url
                    == format!("https://musicbrainz.org/release/{}", release.release.id)
                && release
                    .credits
                    .iter()
                    .any(|credit| credit.artist.as_ref() == Some(artist))
        })
}

fn include_artist_editions(
    candidates: &mut Vec<ArtistReleaseRef>,
    page: ArtistReleasePage,
    artist: &ArtistRef,
) -> bool {
    let complete = complete_primary_discography(&page, artist);
    if complete {
        // Complete artist editions supersede broad search's duplicate group
        // representatives. Partial pages must retain those fallback locators.
        candidates.retain(|release| release.release.provider != artist.provider);
    }
    candidates.extend(page.items);
    complete
}

fn programme_count_conflicts(release: &ArtistReleaseRef, source_count: Option<usize>) -> bool {
    source_count
        .zip(release.track_count.filter(|count| *count > 0))
        .is_some_and(|(source, catalog)| source != catalog as usize)
}

fn complete_catalog_timeline(tracks: &[Track]) -> bool {
    !tracks.is_empty()
        && tracks.iter().all(|track| {
            track.provenance["libraryAlbumSnapshot"]["complete"] == true
                && track.provenance["libraryAlbumSnapshot"]["total"].as_u64()
                    == Some(tracks.len() as u64)
        })
}

// Discogs search summaries often expose only a display label of the form
// "artist - album". Use it to limit requests for full edition metadata.
fn uncredited_discogs_hit(release: &ArtistReleaseRef, album: &str, artist: &str) -> bool {
    release.release.provider == "discogs"
        && !release.credits.iter().any(|credit| credit.artist.is_some())
        && (key(&release.title) == key(album)
            || release.title.match_indices(" - ").any(|(i, separator)| {
                key(&release.title[..i]) == key(artist)
                    && key(&release.title[i + separator.len()..]) == key(album)
            }))
}

fn needs_tracklist(
    release: &ArtistReleaseRef,
    source_count: Option<usize>,
    programme_found: bool,
) -> bool {
    // Once a complete programme is verified, a known different-sized edition
    // cannot compete with it. Unknown counts and all possible full matches
    // still need inspection; weak occurrences are researched if no programme matches.
    !programme_found || !programme_count_conflicts(release, source_count)
}

// A group/master tracklist selects an edition. Keep that fetched edition
// rather than asking the group to select an edition again on navigation.
fn fetched_edition(mut release: ArtistReleaseRef, tracks: &[Track]) -> Option<ArtistReleaseRef> {
    let first = tracks.first()?;
    let id = first.provenance["releaseId"].as_str()?;
    if tracks
        .iter()
        .any(|track| track.provenance["releaseId"].as_str() != Some(id))
    {
        return None;
    }
    let url = match release.release.provider.as_str() {
        "musicbrainz" if burrata_store::spotify_mb_crosswalk::valid_mbid(id) => {
            format!("https://musicbrainz.org/release/{id}")
        }
        "discogs" if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) => {
            format!("https://www.discogs.com/release/{id}")
        }
        _ => return None,
    };
    release.release.id = id.to_owned();
    release.source_url = url;
    release.track_count = Some(tracks.len().try_into().ok()?);
    if let Some(album) = first
        .album
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    {
        release.title = album.to_owned();
    }
    Some(release)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_fallback_album_needs_the_same_title_and_artist() {
        let album = |id: &str, title: &str, artist: &str| -> ArtistReleaseRef {
            serde_json::from_value(serde_json::json!({
                "release":{"provider":"youtube-music","id":id}, "title":title,
                "sourceUrl":format!("https://music.youtube.com/browse/{id}"),
                "credits":[{"name":artist,"role":"Artist","sourceUrl":""}], "tracks":[]
            }))
            .unwrap()
        };
        let found = same_title_and_artist(
            vec![
                album("a", "Random Access Memories", "Daft Punk"),
                album("b", "Random Access Memories", "A Tribute Band"),
                album(
                    "c",
                    "Random Access Memories (Drumless Edition)",
                    "Daft Punk",
                ),
            ],
            "Random Access Memories",
            "Daft Punk",
            &[],
        );
        let ids: Vec<_> = found.iter().map(|row| row.release.id.as_str()).collect();
        assert_eq!(ids, ["a"]);
    }

    #[test]
    fn a_guest_in_the_version_field_is_the_same_song_on_the_album() {
        let song = |title: &str, version: Option<&str>, seconds: f64| Track {
            title: title.into(),
            version: version.map(str::to_owned),
            artist: "Daft Punk".into(),
            album_artist: Some("Daft Punk".into()),
            duration_seconds: Some(seconds),
            ..Track::default()
        };
        let title = "Get Lucky (feat. Pharrell Williams and Nile Rodgers)";
        let guests = Some("(feat. Pharrell Williams and Nile Rodgers)");
        let album = [
            song("Instant Crush (feat. Julian Casablancas)", None, 338.0),
            song(title, None, 370.0),
        ];
        assert!(on_the_same_album(&song(title, guests, 367.0), &album));
        assert!(recording_member(&song(title, guests, 370.0), &album));
        assert!(!recording_member(&song(title, guests, 367.0), &album));
        assert!(!on_the_same_album(&song(title, guests, 248.0), &album));
        assert!(!on_the_same_album(
            &song(title, Some("Live"), 370.0),
            &album
        ));
        let other = "Get Lucky (feat. Somebody Else)";
        assert!(!on_the_same_album(&song(other, None, 370.0), &album));
        let other = song("Get Lucky", Some("(feat. Somebody Else)"), 370.0);
        assert!(!recording_member(&other, &album));
        assert!(recording_member(&song("Get Lucky", None, 370.0), &album));
        let coded = |guest: &str| Track {
            isrc: Some("USQX91300108".into()),
            ..song(&format!("Get Lucky (feat. {guest})"), None, 370.0)
        };
        assert!(recording_member(
            &coded("ファレル・ウィリアムス"),
            &[coded("Pharrell Williams")]
        ));
        assert!(!on_the_same_album(
            &song("Doin' It Right", None, 370.0),
            &album
        ));
    }
    #[test]
    fn one_verified_album_with_the_requested_title_opens_without_a_chooser() {
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "febbc27e-3880-4c0a-9293-42d0b04c75ab".into(),
        };
        let release = serde_json::from_value(serde_json::json!({
            "release":{"provider":"musicbrainz","id":"a5a85b2d-83b8-4279-b35b-491b91e1370a"},
            "title":"Astro","sourceUrl":"https://musicbrainz.org/release/a5a85b2d-83b8-4279-b35b-491b91e1370a",
            "credits":[],"tracks":[]
        })).unwrap();
        let choice = AlbumChoice {
            release,
            artist,
            reason: "Verified recording".into(),
            evidence: AlbumMembershipEvidence::RecordingOccurrence,
        };
        assert_eq!(
            preferred_choice(std::slice::from_ref(&choice), "Astro", true),
            Some(0)
        );
        assert_eq!(
            preferred_choice(std::slice::from_ref(&choice), "Another release", true),
            None
        );
        let track = Track {
            album: Some("Astro".into()),
            ..track()
        };
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.db")).unwrap();
        assert!(cached_lookup(&store, &track).unwrap().is_none());
        let mut other = choice.clone();
        other.release.release.id = "b5a85b2d-83b8-4279-b35b-491b91e1370a".into();
        let alternate = Track {
            id: "alternate".into(),
            ..track.clone()
        };
        cache_resolution(
            &store,
            &cache_key(&alternate),
            AlbumResolution::Ambiguous {
                choices: vec![choice.clone(), other.clone()],
            },
        )
        .unwrap();
        remember_choice(&store, &alternate, &other.release.release).unwrap();
        assert!(matches!(cached_lookup(&store, &alternate).unwrap(),
            Some(AlbumResolution::Resolved { destination }) if destination.release.release == other.release.release));
        let edited = Track {
            version: Some("Live".into()),
            ..alternate
        };
        assert!(cached_lookup(&store, &edited).unwrap().is_none());
        cache_resolution(
            &store,
            &cache_key(&track),
            AlbumResolution::Ambiguous {
                choices: vec![choice],
            },
        )
        .unwrap();
        assert!(matches!(
            cached_lookup(&store, &track).unwrap(),
            Some(AlbumResolution::Resolved { .. })
        ));
    }

    #[tokio::test]
    async fn public_album_cache_cannot_reuse_owner_choices() {
        use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
        let track = track();
        let owner = public_membership_key(&track);
        let guest = GUEST_CALLER
            .scope(
                GuestSearchScope {
                    listening_guest: true,
                    ..Default::default()
                },
                async { public_membership_key(&track) },
            )
            .await;
        let party = GUEST_CALLER
            .scope(GuestSearchScope::default(), async {
                public_membership_key(&track)
            })
            .await;
        assert_ne!(guest, owner);
        assert_ne!(party, owner);
    }

    fn track() -> Track {
        Track {
            title: "La Nave del Olvido".into(),
            artist: "Main Act".into(),
            album: Some("Album".into()),
            duration_seconds: Some(235.542),
            ..Track::default()
        }
    }
    #[test]
    fn youtube_source_album_id_opens_the_album_without_a_search() {
        let channel = "UC1234567890abcdefghijkl";
        let mut request = Track {
            provider: "youtube".into(),
            provenance: serde_json::json!({
                "albumBrowseId": "MPREb_abc123",
                "albumArtistCredits": [{
                    "name": "Main Act", "role": "", "sourceUrl": "",
                    "artist": {"provider": "youtube-music", "id": channel}
                }]
            }),
            ..track()
        };
        let (choice, release) = source_album_choice(&request).expect("direct album");
        assert_eq!(choice.release.release.id, "MPREb_abc123");
        assert_eq!(release.title, "Album");
        assert_eq!(choice.artist.id, channel);
        request.provenance["albumBrowseId"] = serde_json::json!("not-an-album");
        assert!(source_album_choice(&request).is_none());
    }
    fn ladybug_request() -> Track {
        Track {
            id: "bandcamp:03c2bf50a864ead03f7c8723e6222b66724e0d84dbcd3fc277ed6f6005e620d2".into(),
            provider: "bandcamp".into(),
            source_url: "https://thebugylhooi.bandcamp.com/track/it-is-what-it-is-losing-dub"
                .into(),
            title: "It Is What It Is (Losing Dub)".into(),
            artist: "The Bug / YL Hooi".into(),
            album_artist: Some("The Bug / YL Hooi".into()),
            album: Some("'Ladybug 5'".into()),
            duration_seconds: Some(178.452),
            provenance: serde_json::json!({
                "albumPosition": null, "artistCredits": null, "browserImport": true,
                "captureProvider": "bandcamp", "identity": "unverified browser capture",
                "importMetadata": {
                    "albumArtist": "The Bug / YL Hooi", "albumOrder": 10,
                    "albumUrl": "https://thebugylhooi.bandcamp.com/album/ladybug-5",
                    "artistUrl": "https://thebugylhooi.bandcamp.com/", "trackNumber": 4
                }
            }),
            ..Track::default()
        }
    }

    fn credit(name: &str, id: &str) -> burrata_providers::artists::ArtistCredit {
        burrata_providers::artists::ArtistCredit {
            name: name.into(),
            artist: Some(ArtistRef {
                provider: "musicbrainz".into(),
                id: id.into(),
            }),
            role: "Artist".into(),
            credited_as: None,
            join_phrase: None,
            source_url: String::new(),
        }
    }

    #[test]
    fn joined_unstructured_credits_match_release_credit_sets_and_lead_artist() {
        let request = ladybug_request();
        let artist = album_artist(&request);
        let parts = unstructured_credit_parts(&request, &artist);
        assert_eq!(parts, ["The Bug", "YL Hooi"]);
        let bug = credit("The Bug", "bug");
        let hooi = credit("YL Hooi", "hooi");
        let joined = credit("The Bug & YL Hooi", "joined");
        for credits in [
            vec![bug.clone(), hooi.clone()],
            vec![hooi.clone(), bug.clone()],
            vec![bug.clone()],
            vec![joined.clone()],
            vec![credit("The Bug / YL Hooi", "whole")],
        ] {
            assert!(
                release_credit_matches(&credits, &artist, &parts),
                "{credits:?}"
            );
            assert!(matching_release_credit(&credits, &artist, &parts).is_some());
        }
        assert_eq!(
            matching_release_credit(&[hooi.clone(), bug.clone()], &artist, &parts)
                .map(|credit| credit.name.as_str()),
            Some("The Bug")
        );
        for credits in [vec![hooi.clone()], vec![credit("Bug", "other")], vec![]] {
            assert!(
                !release_credit_matches(&credits, &artist, &parts),
                "{credits:?}"
            );
        }
        // Structured credits keep the display name atomic.
        let structured = Track {
            provenance: serde_json::json!({"artistCredits":[{"name":"The Bug / YL Hooi","role":"artist"}]}),
            ..request.clone()
        };
        assert_eq!(
            unstructured_credit_parts(&structured, &artist),
            ["The Bug / YL Hooi"]
        );
    }

    #[test]
    fn ladybug_capture_is_a_member_of_its_release_tracklist() {
        let request = ladybug_request();
        let member = |artist: &str, credits: serde_json::Value| Track {
            title: "It Is What It Is (Losing Dub)".into(),
            artist: artist.into(),
            album: Some("Ladybug 5".into()),
            duration_seconds: Some(178.0),
            provenance: serde_json::json!({ "artistCredits": credits }),
            ..Track::default()
        };
        for candidate in [
            member(
                "The Bug & YL Hooi",
                serde_json::json!([
                    {"name":"The Bug","role":"artist","joinPhrase":" & "},
                    {"name":"YL Hooi","role":"artist"}
                ]),
            ),
            member("The Bug", serde_json::Value::Null),
            member("The Bug & YL Hooi", serde_json::Value::Null),
            member("The Bug / YL Hooi", serde_json::Value::Null),
        ] {
            assert!(
                recording_member(&request, std::slice::from_ref(&candidate)),
                "{}",
                candidate.artist
            );
        }
        for artist in ["YL Hooi", "Other Act"] {
            assert!(!recording_member(
                &request,
                &[member(artist, serde_json::Value::Null)]
            ));
        }
        let mut other_mix = member("The Bug", serde_json::Value::Null);
        other_mix.title = "It Is What It Is (Lost Mix)".into();
        assert!(!recording_member(&request, &[other_mix]));
    }

    #[test]
    fn bandcamp_capture_offers_its_import_metadata_album_page() {
        let request = ladybug_request();
        assert_eq!(
            bandcamp_capture_album_url(&request).as_deref(),
            Some("https://thebugylhooi.bandcamp.com/album/ladybug-5")
        );
        for (pointer, value) in [
            (
                "/importMetadata/albumUrl",
                serde_json::json!("https://other.bandcamp.com/album/ladybug-5"),
            ),
            (
                "/importMetadata/albumUrl",
                serde_json::json!("http://thebugylhooi.bandcamp.com/album/ladybug-5"),
            ),
            (
                "/importMetadata/albumUrl",
                serde_json::json!("https://thebugylhooi.bandcamp.com/track/ladybug-5"),
            ),
            (
                "/importMetadata/albumUrl",
                serde_json::json!("https://thebugylhooi.bandcamp.com/album/ladybug-5?x=1"),
            ),
            (
                "/importMetadata/albumUrl",
                serde_json::json!("https://example.com/album/ladybug-5"),
            ),
            (
                "/importMetadata/artistUrl",
                serde_json::json!("https://someone.bandcamp.com/"),
            ),
            ("/captureProvider", serde_json::json!("soundcloud")),
        ] {
            let mut changed = request.clone();
            *changed.provenance.pointer_mut(pointer).unwrap() = value;
            assert!(bandcamp_capture_album_url(&changed).is_none(), "{pointer}");
        }
        let youtube = Track {
            provider: "youtube".into(),
            ..request
        };
        assert!(bandcamp_capture_album_url(&youtube).is_none());
    }

    #[test]
    fn membership_requires_unique_compatible_recording() {
        let request = track();
        let mut member = request.clone();
        member.duration_seconds = Some(236.0);
        assert!(recording_member(&request, &[member.clone()]));
        assert!(!recording_member(
            &request,
            &[member.clone(), member.clone()]
        ));
        for (title, artist, duration) in [
            ("La Nave del Olvido (Live)", "Main Act", Some(236.0)),
            ("La Nave del Olvido", "Other Singer", Some(236.0)),
            ("La Nave del Olvido", "Main Act", None),
            ("La Nave del Olvido", "Main Act", Some(210.0)),
        ] {
            member.title = title.into();
            member.artist = artist.into();
            member.duration_seconds = duration;
            assert!(!recording_member(&request, &[member.clone()]));
        }
    }
    #[test]
    fn radio_song_can_open_its_album_without_a_duration() {
        let album = "Favourite Worst Nightmare";
        let member = Track {
            title: "505".into(),
            artist: "Arctic Monkeys".into(),
            version: None,
            duration_seconds: Some(253.0),
            ..Track::default()
        };
        let request = Track {
            provider: "radio_song".into(),
            album: Some(album.into()),
            duration_seconds: None,
            provenance: serde_json::json!({"sourceKind":"radioSong"}),
            ..member.clone()
        };
        assert!(radio_album_member(
            &request,
            album,
            None,
            std::slice::from_ref(&member)
        ));
        assert!(!recording_member(&request, std::slice::from_ref(&member)));
        assert!(!radio_album_member(
            &request,
            album,
            None,
            &[member.clone(), member.clone()]
        ));
        for unmatched in [
            Track {
                album: Some("Other album".into()),
                ..request.clone()
            },
            Track {
                artist: "Other artist".into(),
                ..request.clone()
            },
            Track {
                version: Some("Live".into()),
                ..request.clone()
            },
            Track {
                duration_seconds: Some(30.0),
                ..request.clone()
            },
            Track {
                provider: "import".into(),
                ..request.clone()
            },
        ] {
            assert!(!radio_album_member(
                &unmatched,
                album,
                None,
                std::slice::from_ref(&member)
            ));
        }
    }
    #[tokio::test]
    async fn radio_credit_finds_the_kalimankou_edition_and_verifies_the_recording_credit() {
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            burrata_engine::storage_open::open_store(&temp.path().join("album.sqlite")).unwrap(),
        );
        let artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
        let credentials = burrata_providers::artists::ArtistCredentials::default();
        let release_id = "7da26152-ccc7-4e0c-9f75-28b5edbcaea5";
        let choir_id = "80fb9c75-af15-4a6b-9528-715f9ef4ebea";
        let song = "Kalimankou Denkou (The Evening Gathering)";
        let album = "Le Mystère des voix bulgares";
        let station_album = "Le Mystere Des voix Bulgares";
        let station_artist = "Bulgarian State Television Female Choir";
        let request = Track {
            provider: "radio_song".into(),
            title: song.into(),
            artist: station_artist.into(),
            album: Some(station_album.into()),
            provenance: json!({"sourceKind":"radioSong"}),
            ..Track::default()
        };
        let edition_credit = json!([{"name":station_artist,"artist":{"id":choir_id}}]);
        let group_id = "ac5b8d06-08ed-3060-8c6b-0880f16dff5b";
        let search = json!({"count":3,"offset":0,"releases":[
            {"id":release_id,"title":album,"artist-credit":edition_credit,"release-group":{"id":group_id},"date":"1987"},
            {"id":"00000000-0000-4000-8000-000000000013","title":album,"artist-credit":edition_credit,"release-group":{"id":group_id},"date":"1990"},
            {"id":"00000000-0000-4000-8000-000000000014","title":"Le Mystère des voix bulgares Live","artist-credit":edition_credit}
        ]});
        let query = format!("release:\"{station_album}\" AND creditname:\"{station_artist}\"");
        store
            .set_provider_cache(
                "navigation.credited-edition.musicbrainz.v2",
                &query,
                &search,
                60,
            )
            .unwrap();
        let recording = json!({
            "id":"df27ce01-abf3-4c10-afa2-fdfe2bfc5abf",
            "length":310000,
            "artist-credit":[{"name":"The Bulgarian State Radio and Television Female Vocal Choir","artist":{"id":choir_id}}]
        });
        let mut edition = json!({
            "id":release_id,"title":album,"artist-credit":edition_credit,"release-group":{"id":group_id},
            "media":[{"position":1,"track-count":1,"tracks":[
                {"position":1,"title":song,"recording":recording}
            ]}]
        });
        let cache = "artists.release-tracks.musicbrainz";
        store
            .set_provider_cache(cache, release_id, &edition, 60)
            .unwrap();
        let AlbumResolution::Resolved {
            destination: matched,
        } = resolve_credited_radio_edition(&artists, &credentials, &request, station_album)
            .await
            .unwrap()
        else {
            panic!("expected an exact verified edition")
        };
        assert_eq!(matched.release.release.id, release_id);
        assert_eq!(matched.artist.id, choir_id);
        assert!(matched.evidence == AlbumMembershipEvidence::RadioTracklistMatch);

        edition["media"][0]["tracks"][0]["recording"]["artist-credit"][0]["artist"]["id"] =
            json!("00000000-0000-4000-8000-000000000002");
        store
            .set_provider_cache(cache, release_id, &edition, 60)
            .unwrap();
        store
            .set_provider_cache(
                cache,
                "00000000-0000-4000-8000-000000000013",
                &json!({}),
                60,
            )
            .unwrap();
        assert!(
            resolve_credited_radio_edition(&artists, &credentials, &request, station_album)
                .await
                .is_none()
        );
    }
    fn sticky_fingers_fixture(
        titles: &[&str],
        credit_artist: &str,
    ) -> (
        tempfile::TempDir,
        burrata_providers::artists::ArtistService,
        Track,
    ) {
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            burrata_engine::storage_open::open_store(&temp.path().join("sticky.sqlite")).unwrap(),
        );
        let artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
        let artist_id = "b071f9fa-14b0-4217-8e97-eb41da73f598";
        let group = "4a4213d0-1111-4111-8111-111111111111";
        let credit = json!([{"name":credit_artist,"artist":{"id":artist_id}}]);
        // Famous album: MusicBrainz reports far more editions than the 12 returned.
        let rows = [
            "00000000-0000-4000-8000-0000000000a1",
            "00000000-0000-4000-8000-0000000000a2",
        ];
        let search = json!({"count":58,"offset":0,"releases":[
            {"id":rows[0],"title":"Sticky Fingers","status":"Official","date":"1971","artist-credit":credit,"release-group":{"id":group}},
            {"id":rows[1],"title":"Sticky Fingers","status":"Official","date":"2015","artist-credit":credit,"release-group":{"id":group}}
        ]});
        let query = "release:\"Sticky Fingers\" AND creditname:\"The Rolling Stones\"";
        store
            .set_provider_cache(
                "navigation.credited-edition.musicbrainz.v2",
                query,
                &search,
                60,
            )
            .unwrap();
        for (index, id) in rows.iter().enumerate() {
            // The deluxe edition (second) carries extra alternate-take rows.
            let mut names = titles.to_vec();
            if index == 1 {
                names.extend([
                    "Wild Horses (Acoustic Version)",
                    "Brown Sugar (Alternate Version)",
                ]);
            }
            let tracks = names
                .iter()
                .enumerate()
                .map(|(n, title)| {
                    json!({"position":n + 1,"title":title,"recording":{
                    "id":format!("00000000-0000-4000-8000-00000000b{index}{n:02}"),
                    "length":342000,"artist-credit":credit}})
                })
                .collect::<Vec<_>>();
            let edition = json!({"id":id,"title":"Sticky Fingers","artist-credit":credit,
                "release-group":{"id":group},
                "media":[{"position":1,"track-count":tracks.len(),"tracks":tracks}]});
            store
                .set_provider_cache("artists.release-tracks.musicbrainz", id, &edition, 60)
                .unwrap();
        }
        let request = Track {
            provider: "radio_song".into(),
            title: "Wild Horses".into(),
            artist: "The Rolling Stones".into(),
            album: Some("Sticky Fingers".into()),
            provenance: json!({"sourceKind":"radioSong"}),
            ..Track::default()
        };
        (temp, artists, request)
    }

    #[tokio::test]
    async fn radio_wild_horses_resolves_sticky_fingers_despite_truncated_edition_search() {
        let credentials = burrata_providers::artists::ArtistCredentials::default();
        for titles in [
            vec![
                "Brown Sugar",
                "Sway",
                "Wild Horses",
                "Can't You Hear Me Knocking",
            ],
            // Remaster suffix on the catalogue title.
            vec!["Brown Sugar", "Wild Horses - 2009 Remaster", "Sway"],
            vec!["Brown Sugar", "Wild Horses (2009 Remastered)", "Sway"],
        ] {
            let (_temp, artists, request) = sticky_fingers_fixture(&titles, "The Rolling Stones");
            let result =
                resolve_credited_radio_edition(&artists, &credentials, &request, "Sticky Fingers")
                    .await;
            let Some(AlbumResolution::Resolved { destination }) = result else {
                panic!("expected Sticky Fingers to resolve for {titles:?}");
            };
            assert_eq!(
                destination.release.release.id,
                "00000000-0000-4000-8000-0000000000a1"
            );
            assert!(destination.evidence == AlbumMembershipEvidence::RadioTracklistMatch);
        }
    }

    #[tokio::test]
    async fn radio_same_title_album_by_another_artist_is_not_a_member() {
        let credentials = burrata_providers::artists::ArtistCredentials::default();
        let (_temp, artists, mut request) =
            sticky_fingers_fixture(&["Brown Sugar", "Wild Horses", "Sway"], "A Tribute Band");
        // The credited search only returns editions credited to the station's artist.
        assert!(
            resolve_credited_radio_edition(&artists, &credentials, &request, "Sticky Fingers")
                .await
                .is_none()
        );
        // A live variant of the song never proves the studio album.
        let (_temp, artists, _) = sticky_fingers_fixture(
            &["Brown Sugar", "Wild Horses (Live)", "Sway"],
            "The Rolling Stones",
        );
        request.title = "Wild Horses".into();
        assert!(
            resolve_credited_radio_edition(&artists, &credentials, &request, "Sticky Fingers")
                .await
                .is_none()
        );
    }

    fn single_choice_for_tests() -> AlbumChoice {
        let release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
            "release": {"provider": "musicbrainz", "id": "00000000-0000-4000-8000-0000000000a1"},
            "title": "Sticky Fingers", "credits": [], "sourceUrl": "",
        }))
        .unwrap();
        AlbumChoice {
            release,
            artist: ArtistRef {
                provider: "musicbrainz".into(),
                id: "b071f9fa-14b0-4217-8e97-eb41da73f598".into(),
            },
            reason: String::new(),
            evidence: AlbumMembershipEvidence::RadioTracklistMatch,
        }
    }

    #[test]
    fn unavailable_results_are_never_cached_so_a_timeout_cannot_stick() {
        let temp = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&temp.path().join("c.sqlite")).unwrap();
        let request = track();
        let result = cache_resolution(
            &store,
            &cache_key(&request),
            AlbumResolution::Unavailable {
                reason: "Album catalogs are temporarily unavailable".into(),
                source_album_url: None,
            },
        )
        .unwrap();
        assert!(matches!(result, AlbumResolution::Unavailable { .. }));
        assert!(cached_lookup(&store, &request).unwrap().is_none());
        // A later call that succeeds is cached normally: the timeout left no residue.
        let destination = single_choice_for_tests();
        cache_resolution(
            &store,
            &cache_key(&request),
            AlbumResolution::Resolved { destination },
        )
        .unwrap();
        assert!(matches!(
            cached_lookup(&store, &request).unwrap(),
            Some(AlbumResolution::Resolved { .. })
        ));
    }

    #[tokio::test]
    async fn recording_fallback_verifies_diaraby_on_the_original_album() {
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            burrata_engine::storage_open::open_store(&temp.path().join("fallback.sqlite")).unwrap(),
        );
        let artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
        let credentials = burrata_providers::artists::ArtistCredentials::default();
        let track = Track {
            provider: "radio_song".into(),
            title: "Diaraby  (w/ Ry Cooder)".into(),
            artist: "Ali Farka Touré".into(),
            album: Some("Ali Farka Touré".into()),
            provenance: json!({"sourceKind":"radioSong"}),
            ..Track::default()
        };
        let ali = "9be2a5ac-8201-489b-b5f6-91f958bf9060";
        let ry = "a4e2650b-938b-4b72-95bc-6e229cd34601";
        let recording = "b09bf481-3621-4c02-93d0-bf56a3eb3286";
        let other_recording = "f81e2bf5-4cc3-4476-bad4-f3dceadd146c";
        let release_id = "c1fb68f6-0183-49b0-beff-4f1c8b6b0b4a";
        let group = "a5a7a716-a039-3815-aee3-88ac135721c5";
        let credits = json!([
            {"name":"Ali Farka Touré","joinphrase":" with ","artist":{"id":ali}},
            {"name":"Ry Cooder","artist":{"id":ry}}
        ]);
        let album = json!({"id":release_id,"title":"Talking Timbuktu","status":"Official","artist-credit":credits,
            "release-group":{"primary-type":"Album","id":group}});
        let compilation = json!({"id":"c231d73d-655c-4765-b162-17cebd81e3b4","title":"Music for the New World",
            "status":"Official","release-group":{"primary-type":"Album","secondary-types":["Compilation"]}});
        let soundtrack = json!({"id":"192dcad3-7142-4cf8-b4b3-a754b25a7350","title":"Besieged","status":"Official",
            "release-group":{"primary-type":"Album","secondary-types":["Soundtrack"]}});
        let search = json!({"count":2,"offset":0,"recordings":[
            {"id":other_recording,"title":"Diaraby","artist-credit":credits,"releases":[soundtrack]},
            {"id":recording,"title":"Diaraby","artist-credit":credits,"releases":[compilation,album]}
        ]});
        store
            .set_provider_cache(
                "navigation.recording-search.musicbrainz.v1",
                "recording:\"Diaraby\" AND artist:\"Ali Farka Touré\" AND artist:\"Ry Cooder\"",
                &search,
                60,
            )
            .unwrap();
        let mut detail = album.clone();
        detail["media"] = json!([{"position":1,"track-count":1,"tracks":[
            {"position":1,"title":"Diaraby","recording":{"id":recording,"artist-credit":credits}}
        ]}]);
        let tracks_cache = "artists.release-tracks.musicbrainz";
        store
            .set_provider_cache(tracks_cache, release_id, &detail, 60)
            .unwrap();
        let Some(AlbumResolution::Resolved { destination }) =
            resolve_recording_albums(&artists, &credentials, &track).await
        else {
            panic!("expected the original verified album")
        };
        assert_eq!(destination.release.title, "Talking Timbuktu");
        // A saved identification can carry just a recognition ISRC, without duration or album.
        let mut identified = track.clone();
        identified.album = None;
        identified.provenance = json!({"recognitionIdentifiers":{"isrc":"USBB40581215"}});
        let mut coded = search.clone();
        coded["recordings"][1]["isrcs"] = json!(["USBB40581215"]);
        store
            .set_provider_cache(
                "navigation.recording-search.musicbrainz.v1",
                r#"recording:"Diaraby" AND artist:"Ali Farka Touré" AND artist:"Ry Cooder" AND isrc:"USBB40581215""#,
                &coded,
                60,
            )
            .unwrap();
        assert!(matches!(
            resolve_recording_albums(&artists, &credentials, &identified).await,
            Some(AlbumResolution::Resolved { .. })
        ));
        // Only a verified option recorded for this track can become the saved destination.
        let fingerprint = cache_key(&track);
        assert!(cached_resolution(&store, &track).unwrap().is_none());
        cache_resolution(
            &store,
            &fingerprint,
            AlbumResolution::Ambiguous {
                choices: vec![destination.clone()],
            },
        )
        .unwrap();
        let mut with_art = track.clone();
        with_art.provenance["artworkAlternates"] = json!(["https://example.com/album.jpg"]);
        assert_eq!(cache_key(&with_art), fingerprint);
        let mut other = destination.release.release.clone();
        other.id = group.into();
        remember_choice(&store, &with_art, &other).unwrap();
        assert!(cached_resolution(&store, &track).unwrap().is_none());
        remember_choice(&store, &with_art, &destination.release.release).unwrap();
        assert!(cached_resolution(&store, &track).unwrap().is_some());

        detail["media"][0]["tracks"][0]["recording"]["id"] = json!(other_recording);
        store
            .set_provider_cache(tracks_cache, release_id, &detail, 60)
            .unwrap();
        assert!(resolve_recording_albums(&artists, &credentials, &track)
            .await
            .is_none());
    }
    #[tokio::test]
    async fn a_translated_title_finds_its_album_by_the_recording_code() {
        use serde_json::json;
        let code = "KRB819900149";
        let song = Track {
            title: "Red Dragonfly".into(),
            artist: "CHO YONG PIL".into(),
            album: Some("30th Anniversary Greatest Hits, Pt. 2".into()),
            isrc: Some(code.into()),
            duration_seconds: Some(327.0),
            ..Track::default()
        };
        let mbid = |n: u32| format!("{n:08x}-0183-49b0-beff-4f1c8b6b0b4a");
        let credits = json!([{"name":"조용필","artist":{"id":mbid(9)}}]);
        let album = json!({"id":mbid(1),"title":"30주년 기념 음반","status":"Official",
            "artist-credit":credits,"release-group":{"id":mbid(5),"primary-type":"Album"}});
        let row = |title: &str, isrc: &str, ms: u32| {
            json!({"count":1,"offset":0,"recordings":[{"id":mbid(7),"title":title,"length":ms,
                "isrcs":[isrc],"artist-credit":credits,"releases":[album]}]})
        };
        for (answer, found) in [
            (row("고추잠자리", code, 327000), true),
            (row("고추잠자리", "KRB819900150", 327000), false),
            (row("고추잠자리", code, 331000), false),
            (row("고추잠자리 (Live)", code, 327000), false),
            (row("Blue Dragonfly", code, 327000), false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("translated.sqlite");
            let store =
                std::sync::Arc::new(burrata_engine::storage_open::open_store(&path).unwrap());
            let searches = "navigation.recording-search.musicbrainz.v1";
            let by_names = format!(
                "recording:\"Red Dragonfly\" AND artist:\"CHO YONG PIL\" AND isrc:\"{code}\""
            );
            let nothing = json!({"count":0,"offset":0,"recordings":[]});
            let mut detail = album.clone();
            detail["media"] = json!([{"position":1,"track-count":1,"tracks":[{"position":1,
                "title":"고추잠자리","recording":{"id":mbid(7),"artist-credit":credits}}]}]);
            for (cache, key, value) in [
                (searches, by_names, &nothing),
                (searches, format!("isrc:\"{code}\""), &answer),
                ("artists.release-tracks.musicbrainz", mbid(1), &detail),
            ] {
                store.set_provider_cache(cache, &key, value, 60).unwrap();
            }
            let artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
            let result = resolve_recording_albums(&artists, &Default::default(), &song).await;
            let resolved = matches!(result, Some(AlbumResolution::Resolved { .. }));
            assert_eq!(resolved, found, "{answer}");
        }
    }

    /// "Get Lucky" as Deezer lists it, against what MusicBrainz knows of the same recordings.
    #[tokio::test]
    async fn a_named_edition_is_found_by_the_recording_code() {
        use serde_json::json;
        let feat = "feat. Pharrell Williams and Nile Rodgers";
        let song = |title: String, album: &str, isrc: &str, seconds: f64| Track {
            id: "deezer:1".into(),
            provider: "deezer".into(),
            provider_id: "1".into(),
            version: title.strip_prefix("Get Lucky ").map(str::to_owned),
            title,
            artist: "Daft Punk".into(),
            album: Some(album.into()),
            isrc: Some(isrc.into()),
            duration_seconds: Some(seconds),
            ..Track::default()
        };
        let edit = format!("Get Lucky (Radio Edit - {feat})");
        let radio = song(edit.clone(), &edit, "USQX91300809", 248.0);
        let anniversary = song(
            format!("Get Lucky ({feat})"),
            "Random Access Memories (10th Anniversary Edition)",
            "USQX91300108",
            369.0,
        );
        assert_eq!(
            bracketed_edition(&edit).as_deref(),
            Some("get lucky radio edit")
        );
        for plain in [
            "Random Access Memories",
            "Get Lucky (feat. Pharrell Williams)",
        ] {
            assert_eq!(bracketed_edition(plain), None);
        }
        let punk = "056e4f3e-d505-4dad-8ec1-d04f521cbb56";
        let mbid = |n: u32| format!("{n:08x}-0183-49b0-beff-4f1c8b6b0b4a");
        let credits = json!([{"name":"Daft Punk","joinphrase":" feat. ","artist":{"id":punk}},
            {"name":"Pharrell Williams","artist":{"id":mbid(90)}}]);
        let release = |n: u32, title: &str, note: &str, group: u32| {
            json!({"id":mbid(n),"title":title,"disambiguation":note,"status":"Official",
                "date":"2013","artist-credit":[{"name":"Daft Punk","artist":{"id":punk}}],
                "release-group":{"id":mbid(group),"primary-type":"Album"}})
        };
        let memories = "Random Access Memories";
        let tenth = release(2, memories, "10th anniversary edition", 50);
        let single = release(5, "Get Lucky (radio edit)", "", 51);
        let answer = |isrc: &str, ms: u32, releases: Vec<serde_json::Value>| {
            json!({"count":1,"offset":0,"recordings":[{"id":mbid(70),"title":"Get Lucky",
                "length":ms,"isrcs":[isrc],"artist-credit":credits,"releases":releases}]})
        };
        let plain = release(1, memories, "", 50);
        let hits = release(6, "Hits (10th Anniversary Edition)", "", 52);
        let run = |track: Track, search: serde_json::Value, held: Vec<serde_json::Value>| {
            let credits = credits.clone();
            let recording = mbid(70);
            async move {
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().join("edition.sqlite");
                let store =
                    std::sync::Arc::new(burrata_engine::storage_open::open_store(&path).unwrap());
                let isrc = track.isrc.clone().unwrap();
                let query =
                    format!("recording:\"Get Lucky\" AND artist:\"Daft Punk\" AND isrc:\"{isrc}\"");
                let cache = "navigation.recording-search.musicbrainz.v1";
                store
                    .set_provider_cache(cache, &query, &search, 60)
                    .unwrap();
                for mut detail in held {
                    let id = detail["id"].as_str().unwrap().to_owned();
                    detail["media"] = json!([{"position":1,"track-count":1,"tracks":[{"position":1,
                        "title":"Get Lucky","recording":{"id":recording,"artist-credit":credits}}]}]);
                    store
                        .set_provider_cache("artists.release-tracks.musicbrainz", &id, &detail, 60)
                        .unwrap();
                }
                let artists =
                    burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
                let album = track.album.clone().unwrap();
                let found = resolve_named_edition(
                    &artists,
                    &Default::default(),
                    &track,
                    &album,
                    "Daft Punk",
                )
                .await;
                match found {
                    Some(AlbumResolution::Resolved { destination }) => {
                        Some(destination.release.release.id)
                    }
                    _ => None,
                }
            }
        };
        let code = "USQX91300108";
        let editions = vec![plain.clone(), hits.clone(), tenth.clone()];
        let search = answer(code, 369000, editions);
        let found = run(anniversary.clone(), search, vec![tenth.clone()]).await;
        assert_eq!(found, Some(mbid(2)));
        let search = answer("USQX91300809", 248000, vec![single.clone()]);
        assert_eq!(run(radio, search, vec![single]).await, Some(mbid(5)));
        // Only other editions, another recording code, another length, or two different albums.
        let mut twin = release(7, memories, "10th anniversary edition", 53);
        for search in [
            answer(code, 369000, vec![plain, hits]),
            answer("USQX91300809", 369000, vec![tenth.clone()]),
            answer(code, 248000, vec![tenth.clone()]),
            answer(code, 369000, vec![tenth.clone(), twin.clone()]),
        ] {
            let found = run(anniversary.clone(), search, vec![tenth.clone()]).await;
            assert_eq!(found, None);
        }
        // The code of another version: live, remix and studio do not stand for each other.
        let titled = |title: &str, note: &str| {
            let mut search = answer(code, 369000, vec![tenth.clone()]);
            search["recordings"][0]["title"] = json!(title);
            search["recordings"][0]["disambiguation"] = json!(note);
            search
        };
        let versioned = |label: &str| Track {
            title: format!("Get Lucky ({label})"),
            version: Some(label.into()),
            ..anniversary.clone()
        };
        let studio = anniversary.clone();
        for (track, title, note, same) in [
            (studio.clone(), "Get Lucky", "explicit", true),
            (studio.clone(), "Get Lucky", "album version", true),
            (studio.clone(), "Get Lucky (live)", "", false),
            (
                studio.clone(),
                "Get Lucky",
                "live, 2014-01-26: Los Angeles",
                false,
            ),
            (studio, "Get Lucky (Daft Punk remix)", "", false),
            (versioned("Live"), "Get Lucky (live)", "", true),
            (
                versioned("Live"),
                "Get Lucky (live)",
                "live, 2014-01-26: Los Angeles",
                true,
            ),
            (
                versioned("Live in Los Angeles"),
                "Get Lucky",
                "live, 2014-01-26: Los Angeles",
                true,
            ),
            (
                versioned("Live in Paris"),
                "Get Lucky",
                "live, 2014-01-26: Los Angeles",
                false,
            ),
            (
                versioned("Live 2013"),
                "Get Lucky",
                "live, 2014-01-26: Los Angeles",
                false,
            ),
            (
                versioned("Live"),
                "Get Lucky (live in Paris)",
                "live, 2014-01-26: Los Angeles",
                false,
            ),
            (versioned("Live"), "Get Lucky", "live acoustic", false),
            (versioned("Live"), "Get Lucky", "", false),
            (versioned("Live"), "Get Lucky (Daft Punk remix)", "", false),
            (
                versioned("Daft Punk Remix"),
                "Get Lucky (Daft Punk remix)",
                "",
                true,
            ),
            (versioned("Daft Punk Remix"), "Get Lucky (live)", "", false),
            (versioned("Daft Punk Remix"), "Get Lucky", "", false),
            (versioned("2023 Remaster"), "Get Lucky", "", true),
        ] {
            let told = format!("{} / {title} / {note}", track.title);
            let found = run(track, titled(title, note), vec![tenth.clone()]).await;
            assert_eq!(found, same.then(|| mbid(2)), "{told}");
        }
        // An edition by someone else, and a bootleg.
        twin["artist-credit"][0]["name"] = json!("Tribute Band");
        let mut bootleg = tenth.clone();
        bootleg["status"] = json!("Bootleg");
        for other in [twin, bootleg] {
            let search = answer(code, 369000, vec![other.clone()]);
            assert_eq!(run(anniversary.clone(), search, vec![other]).await, None);
        }
        // Without a recording code nothing is looked up.
        let artists_store = tempfile::tempdir().unwrap();
        let path = artists_store.path().join("none.sqlite");
        let store = std::sync::Arc::new(burrata_engine::storage_open::open_store(&path).unwrap());
        let artists = burrata_providers::artists::ArtistService::new(store).unwrap();
        let mut unknown = anniversary;
        unknown.isrc = None;
        let album = unknown.album.clone().unwrap();
        let credentials = Default::default();
        let found = resolve_named_edition(&artists, &credentials, &unknown, &album, "Daft Punk");
        assert!(found.await.is_none());
    }

    #[test]
    fn invalid_identifiers_do_not_prove_membership() {
        let mut request = track();
        request.isrc = Some("invalid".into());
        let mut member = request.clone();
        member.isrc = Some("also invalid".into());
        assert!(!recording_member(&request, &[member]));
    }
    #[test]
    fn uncredited_discogs_search_result_keeps_exact_title_and_artist_candidates() {
        let release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
            "release":{"provider":"discogs","id":"29389585"},
            "title":"Antoine \"Tato\" Garcia - Rumbason",
            "sourceUrl":"https://www.discogs.com/release/29389585","credits":[]
        }))
        .unwrap();
        assert!(uncredited_discogs_hit(
            &release,
            "Rumbason",
            "Antoine Tato Garcia"
        ));
        assert!(!uncredited_discogs_hit(
            &release,
            "Rumbason",
            "Different artist"
        ));
        assert!(!uncredited_discogs_hit(
            &release,
            "Other album",
            "Antoine Tato Garcia"
        ));
    }

    #[test]
    fn group_navigation_binds_the_fetched_edition_and_rejects_mixed_editions() {
        let release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
            "release":{"provider":"musicbrainz","id":"group"},"title":"Group title",
            "sourceUrl":"https://musicbrainz.org/release-group/group","credits":[]
        }))
        .unwrap();
        let mut member = track();
        member.provenance = serde_json::json!({"releaseId":"12345678-1234-4234-8234-123456789abc"});
        let bound = fetched_edition(release.clone(), &[member.clone()]).unwrap();
        assert_eq!(
            bound.source_url,
            "https://musicbrainz.org/release/12345678-1234-4234-8234-123456789abc"
        );
        assert_eq!(bound.title, "Album");
        let mut other = member.clone();
        other.provenance["releaseId"] = serde_json::json!("12345678-1234-4234-8234-123456789abd");
        assert!(fetched_edition(release, &[member, other]).is_none());
    }
    #[test]
    fn missing_artist_does_not_prove_membership_and_cache_tracks_edits() {
        let mut request = track();
        let original = cache_key(&request);
        request.album = Some("Other album".into());
        assert_ne!(cache_key(&request), original);
        request.artist.clear();
        assert!(!recording_member(&request, &[request.clone()]));
    }
    #[test]
    fn album_timeline_requires_complete_order_and_version_agreement() {
        let mut second = track();
        second.title = "Other Song".into();
        let catalog = vec![track(), second];
        let source = catalog
            .iter()
            .enumerate()
            .map(
                |(index, item)| burrata_providers::youtube_music::YouTubeMusicItem {
                    id: format!("fixture{index}"),
                    title: item.title.clone(),
                    artist: Some(item.artist.clone()),
                    album: Some("Alternate album title".into()),
                    duration_seconds: item.duration_seconds,
                    url: String::new(),
                    artwork_url: None,
                    isrc: None,
                    views: None,
                    view_count_text: None,
                    artist_credits: Vec::new(),
                    album_browse_id: None,
                },
            )
            .collect::<Vec<_>>();
        assert!(same_album_timeline(&source, &catalog));
        assert!(!same_album_timeline(&source[..1], &catalog));
        let mut reordered = catalog.clone();
        reordered.reverse();
        assert!(!same_album_timeline(&source, &reordered));
        let mut wrong_version = source.clone();
        wrong_version[0].title.push_str(" (Live)");
        assert!(!same_album_timeline(&wrong_version, &catalog));
        let mut wrong_duration = source;
        wrong_duration[0].duration_seconds = Some(200.0);
        assert!(!same_album_timeline(&wrong_duration, &catalog));
    }

    #[test]
    fn reported_album_programme_selects_cd_edition_despite_one_short_label() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/macha-album-navigation.json"
        ))
        .unwrap();
        let request: Track = serde_json::from_value(fixture["request"].clone()).unwrap();
        let source: Vec<burrata_providers::youtube_music::YouTubeMusicItem> =
            serde_json::from_value(fixture["sourceAlbum"]["items"].clone()).unwrap();
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "d50b0808-1c23-43b2-b485-7248849268b2".into(),
        };
        let mut choices = Vec::new();
        let mut cd_tracks = Vec::new();
        for (index, raw) in fixture["releases"].as_array().unwrap().iter().enumerate() {
            let id = raw["id"].as_str().unwrap();
            let url = format!("https://musicbrainz.org/release/{id}");
            let tracks = burrata_providers::artists::mark_library_album_snapshot(
                burrata_providers::artists::parse_musicbrainz_release_tracks(
                    raw, id, &url, false, None,
                ),
                Some(14),
            );
            assert_eq!(tracks.len(), 14);
            assert_eq!(
                tracks[2].album_artist.as_deref(),
                Some("Macha y el Bloque Depresivo")
            );
            // The album's artist must remain distinct from recording-line credits.
            assert_eq!(tracks[2].provenance["artistCredits"][0]["name"], "Macha");
            assert!(recording_member(&request, &tracks));
            let aligned =
                complete_catalog_timeline(&tracks) && same_album_timeline(&source, &tracks);
            assert_eq!(
                aligned,
                index == 0,
                "The digital edition reverses the last two songs"
            );
            let release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
                "release":{"provider":"musicbrainz","id":id},"title":raw["title"],
                "sourceUrl":url,"credits":[],"tracks":[]
            }))
            .unwrap();
            choices.push(AlbumChoice {
                release,
                artist: artist.clone(),
                reason: String::new(),
                evidence: if aligned {
                    AlbumMembershipEvidence::CompleteTimeline
                } else {
                    AlbumMembershipEvidence::RecordingOccurrence
                },
            });
            if index == 0 {
                cd_tracks = tracks;
            }
        }
        assert_eq!(
            preferred_choice(&choices, request.album.as_deref().unwrap(), false),
            Some(0)
        );
        assert_eq!(
            preferred_choice(&choices, request.album.as_deref().unwrap(), true),
            None
        );
        choices[1].evidence = AlbumMembershipEvidence::CompleteTimeline;
        assert_eq!(
            preferred_choice(&choices, request.album.as_deref().unwrap(), false),
            None
        );
        assert!(
            !same_album_timeline(&source[..9], &cd_tracks[..9]),
            "Short releases need exact titles"
        );
        let mut second_short_label = source.clone();
        second_short_label[12].title = "Lo Que".into();
        assert!(!same_album_timeline(&second_short_label, &cd_tracks));
        let mut wrong_song = source.clone();
        wrong_song[8].title = "An unrelated song".into();
        assert!(!same_album_timeline(&wrong_song, &cd_tracks));
        let mut wrong_version = source;
        wrong_version[8].title.push_str(" (Live)");
        assert!(!same_album_timeline(&wrong_version, &cd_tracks));
    }

    #[test]
    fn complete_catalogue_programme_requires_every_normalized_snapshot_row() {
        assert!(!complete_catalog_timeline(&[]));
        let row = Track {
            provenance: serde_json::json!({"libraryAlbumSnapshot":{"complete":true,"total":2}}),
            ..Default::default()
        };
        let mut tracks = vec![row.clone(), row];
        assert!(complete_catalog_timeline(&tracks));
        assert!(!complete_catalog_timeline(&tracks[..1]));
        tracks[1].provenance["libraryAlbumSnapshot"]["complete"] = false.into();
        assert!(!complete_catalog_timeline(&tracks));
        tracks[1].provenance = serde_json::json!({});
        assert!(!complete_catalog_timeline(&tracks));
    }

    #[test]
    fn complete_discography_avoids_redundant_groups_and_researches_possible_programmes_first() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/macha-album-navigation.json"
        ))
        .unwrap();
        let page: ArtistReleasePage =
            serde_json::from_value(fixture["discography"].clone()).unwrap();
        let artist = page.artist.clone();
        assert!(complete_primary_discography(&page, &artist));
        let mut group = page.items[5].clone();
        group.release.id = "830f149f-3395-412b-8df4-21c2443f8c0e".into();
        group.source_url = format!("https://musicbrainz.org/release-group/{}", group.release.id);
        group.track_count = None;
        let mut candidates = vec![group.clone()];
        assert!(include_artist_editions(
            &mut candidates,
            page.clone(),
            &artist
        ));
        assert_eq!(candidates.len(), 9);
        assert!(candidates
            .iter()
            .all(|release| !release.source_url.contains("release-group/")));
        candidates.sort_by_key(|release| programme_count_conflicts(release, Some(14)));
        assert_eq!(
            candidates[0].release.id,
            "6c56fb1d-e220-40ee-b836-10b6bf992ab7"
        );
        assert_eq!(
            candidates[1].release.id,
            "7b337019-a478-41ad-bf5e-2b4ac1171f83"
        );
        assert_eq!(
            candidates
                .iter()
                .filter(|release| needs_tracklist(release, Some(14), true))
                .count(),
            2
        );
        assert!(
            needs_tracklist(&group, Some(14), true),
            "Unknown counts still need inspection"
        );
        group.track_count = Some(0);
        assert!(needs_tracklist(&group, Some(14), true));
        assert!(candidates
            .iter()
            .all(|release| needs_tracklist(release, Some(14), false)));
        assert!(candidates
            .iter()
            .all(|release| needs_tracklist(release, None, true)));
        for next_cursor in [Some("r3:100:x".to_owned()), None] {
            let mut incomplete = page.clone();
            incomplete.next_cursor = next_cursor;
            if incomplete.next_cursor.is_none() {
                incomplete
                    .source_coverage
                    .iter_mut()
                    .find(|source| source.provider == "musicbrainz")
                    .unwrap()
                    .status = "partial".into();
            }
            let mut fallback = vec![group.clone()];
            assert!(!include_artist_editions(&mut fallback, incomplete, &artist));
            assert_eq!(fallback.len(), 10);
            assert!(fallback
                .iter()
                .any(|release| release.source_url.contains("release-group/")));
        }
        let mut wrong_artist = artist.clone();
        wrong_artist.id = "00000000-0000-4000-8000-000000000000".into();
        assert!(!complete_primary_discography(&page, &wrong_artist));
        let mut unknown_artist = page.clone();
        unknown_artist.items[0].credits.clear();
        assert!(!complete_primary_discography(&unknown_artist, &artist));
        let mut unbound = page;
        unbound.items[0].source_url =
            "https://musicbrainz.org/release-group/830f149f-3395-412b-8df4-21c2443f8c0e".into();
        assert!(!complete_primary_discography(&unbound, &artist));
    }
}
fn exact_spotify_album_request(track: &Track) -> bool {
    track.provider == "spotify"
        && track.provider_id.len() == 22
        && track
            .provider_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric())
        && track.id == format!("spotify:{}", track.provider_id)
        && track.source_url == format!("https://open.spotify.com/track/{}", track.provider_id)
        && track.playback_range.is_none()
        && ![
            "title",
            "artist",
            "album",
            "albumArtist",
            "version",
            "durationSeconds",
            "isrc",
        ]
        .iter()
        .any(|field| track.provenance["manualFields"][field] == true)
}

pub async fn resolve_exact_spotify(
    state: &crate::ServiceCtx,
    track: &Track,
) -> Result<AlbumResolution, String> {
    if exact_spotify_album_request(track) {
        let fresh = state
            .remote_playlists
            .as_deref()
            .ok_or("Spotify is unavailable")?
            .get_remote_track("spotify", &track.provider_id)
            .await?;
        let context = &fresh.provenance["recordingContext"];
        if let Some(album_id) = context["albumId"].as_str().filter(|id| {
            id.len() == 22
                && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && context["albumUri"] == format!("spotify:album:{id}")
        }) {
            return Ok(AlbumResolution::Spotify {
                album_id: album_id.into(),
                title: fresh
                    .album
                    .unwrap_or_else(|| track.album.clone().unwrap_or_default()),
            });
        }
    }
    Ok(AlbumResolution::Unavailable {
        reason: "Spotify did not provide an album for this track".into(),
        source_album_url: None,
    })
}

/// A YouTube Music track carries the browse id of its own album plus the
/// album artist's channel; that is enough to open the album without searching.
fn source_album_choice(track: &Track) -> Option<(AlbumChoice, ArtistReleaseRef)> {
    use burrata_providers::youtube_music::{catalog, valid_playback_album_id};
    let id = track.provenance["albumBrowseId"].as_str()?;
    let title = track.album.as_deref()?.trim();
    if track.provider != "youtube" || title.is_empty() || !valid_playback_album_id(id) {
        return None;
    }
    let credits: Vec<burrata_providers::artists::ArtistCredit> =
        serde_json::from_value(track.provenance["albumArtistCredits"].clone()).ok()?;
    let artist = credits
        .iter()
        .filter_map(|credit| credit.artist.clone())
        .find(|artist| {
            artist.provider == catalog::PROVIDER && catalog::valid_artist_id(&artist.id)
        })?;
    let release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
        "release": {"provider": catalog::PROVIDER, "id": id},
        "title": title,
        "sourceUrl": format!("https://music.youtube.com/browse/{id}"),
        "credits": credits,
        "tracks": [],
    }))
    .ok()?;
    Some((
        AlbumChoice {
            release: release.clone(),
            artist,
            reason: "Album id provided by the source".into(),
            evidence: AlbumMembershipEvidence::RecordingOccurrence,
        },
        release,
    ))
}

fn public_membership_key(track: &Track) -> String {
    let key = cache_key(track);
    // Every guest, party guests too, reads and writes only what guests looked up.
    if !burrata_store::storage::is_guest_call() {
        return key;
    }
    let access = if burrata_store::storage::catalog_credentials_allowed() {
        "connected"
    } else {
        "public"
    };
    format!("listening-guest:{access}:{key}")
}

pub fn cached_resolution(
    store: &burrata_store::storage::Store,
    track: &Track,
) -> Result<Option<AlbumResolution>, String> {
    let membership_key = public_membership_key(track);
    let value = store.get_provider_cache(MEMBERSHIP_CACHE, &membership_key)?;
    Ok(value.and_then(|value| match serde_json::from_value(value) {
        Ok(result @ AlbumResolution::Resolved { .. }) => Some(result),
        _ => None,
    }))
}

pub fn cached_lookup(
    store: &burrata_store::storage::Store,
    track: &Track,
) -> Result<Option<AlbumResolution>, String> {
    let resolved = cached_resolution(store, track)?;
    if resolved.is_some() {
        return Ok(resolved);
    }
    let value =
        store.get_provider_cache(MEMBERSHIP_CHOICES_CACHE, &public_membership_key(track))?;
    let Some(AlbumResolution::Ambiguous { mut choices }) =
        value.and_then(|value| serde_json::from_value(value).ok())
    else {
        return Ok(None);
    };
    Ok(Some(
        if let Some(index) = preferred_choice(&choices, track.album.as_deref().unwrap_or(""), true)
        {
            AlbumResolution::Resolved {
                destination: choices.remove(index),
            }
        } else {
            AlbumResolution::Ambiguous { choices }
        },
    ))
}

pub fn remember_choice(
    store: &burrata_store::storage::Store,
    track: &Track,
    release: &ArtistRef,
) -> Result<(), String> {
    let key = cache_key(track);
    let Some(value) = store.get_provider_cache(MEMBERSHIP_CHOICES_CACHE, &key)? else {
        return Ok(());
    };
    if let Ok(AlbumResolution::Ambiguous { choices }) = serde_json::from_value(value) {
        if let Some(destination) = choices
            .into_iter()
            .find(|choice| choice.release.release == *release)
        {
            cache_resolution(store, &key, AlbumResolution::Resolved { destination })?;
        }
    }
    Ok(())
}

pub async fn resolve(state: &crate::ServiceCtx, track: &Track) -> Result<AlbumResolution, String> {
    let membership_key = public_membership_key(track);
    if let Some(result) = cached_lookup(&state.store, track)? {
        return Ok(result);
    }
    // The source already names its album: open it now and verify afterwards.
    if let Some((choice, tracks_release)) = source_album_choice(track) {
        let (store, request) = (state.store.clone(), track.clone());
        let key = membership_key.clone();
        let cached = AlbumResolution::Resolved {
            destination: choice.clone(),
        };
        let result = AlbumResolution::Resolved {
            destination: choice,
        };
        // A read-only preview fetches this exact tracklist itself. Do not
        // launch another request outside its deadline and read-only scope.
        if burrata_store::storage::catalog_request_is_read_only() {
            return Ok(result);
        }
        tokio::spawn(async move {
            let verified = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                burrata_providers::youtube_music::catalog::release_tracks(&store, &tracks_release),
            )
            .await;
            if let Ok(Ok(tracks)) = verified {
                if recording_member(&request, &tracks) {
                    let _ = cache_resolution(&store, &key, cached);
                }
            }
        });
        return Ok(result);
    }
    // MusicBrainz is often busy for longer than anyone waits. After a few seconds without an
    // answer, or without a result, YouTube Music may name the album just as well.
    let catalogs = resolve_from_catalogs(state, track, &membership_key);
    tokio::pin!(catalogs);
    let early = match tokio::time::timeout(std::time::Duration::from_secs(5), &mut catalogs).await {
        Ok(Ok(result @ (AlbumResolution::Resolved { .. } | AlbumResolution::Ambiguous { .. }))) => {
            return Ok(result)
        }
        other => other,
    };
    let music = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        resolve_from_youtube_music(&state.store, track),
    );
    tokio::pin!(music);
    // Whoever knows the album first wins; the other lookup is dropped.
    let without_music = match early {
        Ok(result) => result,
        Err(_) => tokio::select! {
            result = &mut catalogs => match result {
                Ok(
                    found @ (AlbumResolution::Resolved { .. } | AlbumResolution::Ambiguous { .. }),
                ) => return Ok(found),
                other => other,
            },
            found = &mut music => match found {
                Ok(Some(result)) => {
                    return cache_resolution(&state.store, &membership_key, result);
                }
                _ => return catalogs.await,
            },
        },
    };
    match music.await {
        Ok(Some(result)) => cache_resolution(&state.store, &membership_key, result),
        _ => without_music,
    }
}

/// The album of that title by that artist on YouTube Music, if its own tracks contain the song.
async fn resolve_from_youtube_music(
    store: &burrata_store::storage::Store,
    track: &Track,
) -> Option<AlbumResolution> {
    use burrata_providers::youtube_music::catalog;
    let album = track.album.as_deref()?.trim();
    if album.is_empty() {
        return None;
    }
    let artist = album_artist(track);
    let parts = unstructured_credit_parts(track, &artist);
    let lead = parts.first().unwrap_or(&artist);
    let (found, _) = catalog::search_albums(store, &format!("{lead} {album}"), 1, 20)
        .await
        .ok()?;
    let mut choices = Vec::new();
    for release in same_title_and_artist(found, album, &artist, &parts) {
        let Some(credit) = matching_release_credit(&release.credits, &artist, &parts)
            .and_then(|credit| credit.artist.clone())
        else {
            continue;
        };
        let Ok(tracks) = catalog::release_tracks(store, &release).await else {
            continue;
        };
        if on_the_same_album(track, &tracks) {
            choices.push(AlbumChoice {
                release,
                artist: credit,
                reason: "Matching recording in the album's own tracklist".into(),
                evidence: AlbumMembershipEvidence::RecordingOccurrence,
            });
        }
    }
    match preferred_choice(&choices, album, false) {
        Some(index) => Some(AlbumResolution::Resolved {
            destination: choices.remove(index),
        }),
        None if !choices.is_empty() => Some(AlbumResolution::Ambiguous { choices }),
        None => None,
    }
}

/// Title and artist of the album agree already, so the song's own length may differ by a few
/// seconds of silence between two services.
fn on_the_same_album(track: &Track, tracks: &[Track]) -> bool {
    recording_member(track, tracks)
        || tracks
            .iter()
            .filter(|member| {
                let same_length = Track {
                    duration_seconds: member.duration_seconds,
                    ..track.clone()
                };
                track
                    .duration_seconds
                    .zip(member.duration_seconds)
                    .is_some_and(|(wanted, found)| (wanted - found).abs() <= 5.0)
                    && recording_member(&same_length, std::slice::from_ref(member))
            })
            .count()
            == 1
}

fn same_title_and_artist(
    found: Vec<ArtistReleaseRef>,
    album: &str,
    artist: &str,
    parts: &[String],
) -> Vec<ArtistReleaseRef> {
    found
        .into_iter()
        .filter(|release| {
            key(&release.title) == key(album)
                && release_credit_matches(&release.credits, artist, parts)
        })
        .take(3)
        .collect()
}

async fn resolve_from_catalogs(
    state: &crate::ServiceCtx,
    track: &Track,
    membership_key: &str,
) -> Result<AlbumResolution, String> {
    let source_album_url = track.provenance["albumBrowseId"]
        .as_str()
        .filter(|id| {
            track.provider == "youtube"
                && id.starts_with("MPREb_")
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
        .map(|id| format!("https://music.youtube.com/browse/{id}"))
        .or_else(|| bandcamp_capture_album_url(track));
    let album = track.album.as_deref().unwrap_or("").trim();
    let credentials = crate::artist_support::artist_credentials(state.connections.clone()).await?;
    let mut recording_searched = false;
    let mut recording_fallback = None;
    if radio_without_duration(track) || album.is_empty() {
        if !album.is_empty() {
            if let Some(result) =
                resolve_credited_radio_edition(&state.artists, &credentials, track, album).await
            {
                return cache_resolution(&state.store, membership_key, result);
            }
        }
        recording_searched = true;
        if let Some(result) = resolve_recording_albums(&state.artists, &credentials, track).await {
            if album.is_empty() || matches!(result, AlbumResolution::Resolved { .. }) {
                return cache_resolution(&state.store, membership_key, result);
            }
            recording_fallback = Some(result);
        }
    }
    if album.is_empty() {
        return Ok(AlbumResolution::Unavailable {
            reason: "Album metadata is unavailable for this track".into(),
            source_album_url,
        });
    }
    let artist = album_artist(track);
    let artist_parts = unstructured_credit_parts(track, &artist);
    // An exact title-and-credit lookup can identify the requested edition
    // without inspecting the broad search's unrelated releases.
    if (track.isrc.is_some()
        || track
            .duration_seconds
            .is_some_and(|duration| duration > 0.0))
        && track.provenance["albumBrowseId"].is_null()
    {
        if let Some(result) =
            resolve_single_credited_edition(&state.artists, &credentials, track, album, &artist)
                .await
        {
            return cache_resolution(&state.store, membership_key, result);
        }
        let lead = artist_parts.first().unwrap_or(&artist);
        if let Some(result) =
            resolve_named_edition(&state.artists, &credentials, track, album, lead).await
        {
            return cache_resolution(&state.store, membership_key, result);
        }
    }
    let source_timeline = async {
        if track.provider != "youtube" {
            return None;
        }
        let browse_id = track.provenance["albumBrowseId"].as_str()?;
        burrata_providers::youtube_music::album_tracks(browse_id)
            .await
            .ok()
            .filter(|items| {
                items
                    .iter()
                    .filter(|item| item.id == track.provider_id)
                    .count()
                    == 1
            })
    };
    let (source_timeline, album_search) = tokio::join!(
        source_timeline,
        state.artists.search_album_candidates(album, &credentials)
    );
    let page = match album_search {
        Ok(page) => page,
        Err(_) => {
            if let Some(result) = recording_fallback {
                return cache_resolution(&state.store, membership_key, result);
            }
            if !recording_searched {
                if let Some(result) =
                    resolve_recording_albums(&state.artists, &credentials, track).await
                {
                    return cache_resolution(&state.store, membership_key, result);
                }
            }
            return Ok(AlbumResolution::Unavailable {
                reason: "Album catalogs are temporarily unavailable".into(),
                source_album_url,
            });
        }
    };
    // Preserve catalog ambiguity; do not silently pick an edition from page one.
    let mut choices = Vec::new();
    let mut candidates = page.items;
    let mut catalog_artist = None;
    let mut discovery_incomplete = page.next_page.is_some();
    let exact_album_found = candidates.iter().any(|release| {
        key(&release.title) == key(album)
            && release_credit_matches(&release.credits, &artist, &artist_parts)
    });
    if exact_album_found {
        candidates.retain(|release| {
            key(&release.title) == key(album) || uncredited_discogs_hit(release, album, &artist)
        });
    }
    // The source may use an alternate album title. Discover releases through
    // an exact catalog artist, then present verified recording occurrences as
    // choices; a single song cannot prove two differently titled albums equal.
    if !exact_album_found {
        // A joined unstructured credit ("The Bug / YL Hooi") is discovered
        // through its lead artist when the whole name has no exact artist.
        let mut exact = Vec::new();
        for name in
            std::iter::once(&artist).chain(artist_parts.first().filter(|_| artist_parts.len() > 1))
        {
            if let Ok(artists) = state
                .artists
                .search_artists_for_match("musicbrainz", name, 1, 10, &credentials)
                .await
            {
                exact = artists
                    .results
                    .into_iter()
                    .filter(|row| key(&row.name) == key(name))
                    .collect::<Vec<_>>();
            }
            if !exact.is_empty() {
                break;
            }
        }
        if exact.len() == 1 {
            catalog_artist = Some(exact[0].artist.clone());
            if let Ok(releases) = state
                .artists
                .get_artist_releases(&exact[0].artist, None, &credentials)
                .await
            {
                discovery_incomplete |= releases.next_cursor.is_some()
                    || releases
                        .source_coverage
                        .iter()
                        .any(|source| matches!(source.status.as_str(), "partial" | "unavailable"));
                let complete = include_artist_editions(&mut candidates, releases, &exact[0].artist);
                if complete
                    && credentials
                        .discogs_token
                        .as_deref()
                        .is_none_or(|token| token.trim().is_empty())
                {
                    discovery_incomplete = false;
                }
            }
        }
    }
    candidates.sort_by_key(|release| {
        (
            key(&release.title) != key(album) && !uncredited_discogs_hit(release, album, &artist),
            release.release.provider.clone(),
            release.release.id.clone(),
        )
    });
    candidates.dedup_by(|a, b| a.release == b.release);
    let source_count = source_timeline.as_ref().map(Vec::len);
    candidates.sort_by_key(|release| programme_count_conflicts(release, source_count));
    let candidates_truncated = candidates.len() > 20;
    for mut release in candidates.into_iter().take(20) {
        if !needs_tracklist(
            &release,
            source_count,
            choices.iter().any(|choice: &AlbumChoice| {
                choice.evidence == AlbumMembershipEvidence::CompleteTimeline
            }),
        ) {
            continue;
        }
        let detailed_tracks = if uncredited_discogs_hit(&release, album, &artist) {
            let Ok((edition, tracks)) = state
                .artists
                .discogs_navigation_edition(release, &credentials)
                .await
            else {
                continue;
            };
            if key(&edition.title) != key(album) || !complete_catalog_timeline(&tracks) {
                continue;
            }
            release = edition;
            Some(tracks)
        } else {
            None
        };
        let credit = match catalog_artist
            .as_ref()
            .filter(|known| known.provider == release.release.provider)
        {
            Some(known) => release
                .credits
                .iter()
                .find(|credit| credit.artist.as_ref() == Some(known)),
            None => matching_release_credit(&release.credits, &artist, &artist_parts),
        };
        let Some(credit) = credit else {
            continue;
        };
        let Some(artist_ref) = credit.artist.clone() else {
            continue;
        };
        let tracks = if let Some(tracks) = detailed_tracks {
            tracks
        } else {
            let Ok(tracks) = state
                .artists
                .get_release_tracks(&release, &artist_ref, &credentials)
                .await
            else {
                continue;
            };
            tracks
        };
        let timeline_matches = complete_catalog_timeline(&tracks)
            && source_timeline
                .as_ref()
                .is_some_and(|source| same_album_timeline(source, &tracks));
        // A search summary's count may describe a different disc layout than the
        // fetched edition; a complete fetched timeline is authoritative.
        if !complete_catalog_timeline(&tracks)
            && release
                .track_count
                .is_some_and(|count| count as usize != tracks.len())
        {
            continue;
        }
        let (evidence, reason) = if timeline_matches {
            (
                AlbumMembershipEvidence::CompleteTimeline,
                "Complete ordered source and catalog album timelines agree",
            )
        } else if recording_member(track, &tracks) {
            (
                AlbumMembershipEvidence::RecordingOccurrence,
                "Matching recording in the independently fetched release tracklist",
            )
        } else if radio_album_member(track, &release.title, Some(&artist_ref), &tracks) {
            (
                AlbumMembershipEvidence::RadioTracklistMatch,
                "Station metadata matches a single song on this album",
            )
        } else {
            continue;
        };
        let Some(release) = fetched_edition(release, &tracks) else {
            continue;
        };
        choices.push(AlbumChoice {
            release,
            artist: artist_ref,
            reason: reason.into(),
            evidence,
        });
    }
    choices.sort_by_key(|choice| {
        (
            if choice.release.release.provider == "musicbrainz" {
                0
            } else {
                1
            },
            choice.release.release.id.clone(),
        )
    });
    choices.dedup_by(|a, b| a.release.release == b.release.release);
    if choices.is_empty() {
        if let Some(result) = recording_fallback {
            return cache_resolution(&state.store, membership_key, result);
        }
    }
    if choices.is_empty() && !recording_searched {
        if let Some(result) = resolve_recording_albums(&state.artists, &credentials, track).await {
            return cache_resolution(&state.store, membership_key, result);
        }
    }
    let result = if let Some(index) = preferred_choice(
        &choices,
        album,
        discovery_incomplete || candidates_truncated,
    ) {
        AlbumResolution::Resolved {
            destination: choices.remove(index),
        }
    } else if !choices.is_empty() {
        AlbumResolution::Ambiguous { choices }
    } else {
        AlbumResolution::Unavailable {
            reason: "No verified album membership was found".into(),
            source_album_url,
        }
    };
    cache_resolution(&state.store, membership_key, result)
}

fn cache_resolution(
    store: &burrata_store::storage::Store,
    membership_key: &str,
    result: AlbumResolution,
) -> Result<AlbumResolution, String> {
    let (namespace, ttl) = match &result {
        AlbumResolution::Resolved { .. } => (MEMBERSHIP_CACHE, MEMBERSHIP_TTL),
        AlbumResolution::Ambiguous { .. } => (MEMBERSHIP_CHOICES_CACHE, 30 * 60),
        _ => return Ok(result),
    };
    store.set_provider_cache(
        namespace,
        membership_key,
        &serde_json::to_value(&result).map_err(|e| e.to_string())?,
        ttl,
    )?;
    Ok(result)
}

pub async fn verify_spotify_album_membership(
    remote: &burrata_providers::remote_playlists::RemotePlaylistService,
    track: Track,
    album_id: String,
) -> Result<bool, String> {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut page = remote.browse_album_tracks(&album_id, None).await?;
        let Some(total) = page.total.filter(|total| (1..=1000).contains(total)) else {
            return Ok(false);
        };
        let account = page.account_id.clone();
        let title = page.album.title.clone();
        let artists = page.album.artists.clone();
        let mut tracks = Vec::new();
        let mut cursors = std::collections::HashSet::new();
        for _ in 0..20 {
            if page.account_id != account
                || page.album.id != album_id
                || page.album.title != title
                || page.album.artists != artists
                || page.total != Some(total)
                || page.album.total_tracks != Some(total)
                || tracks.len() + page.tracks.len() > total
            {
                return Ok(false);
            }
            tracks.append(&mut page.tracks);
            let Some(cursor) = page.next_cursor else {
                return Ok(tracks.len() == total
                    && (recording_member(&track, &tracks)
                        || radio_album_member(&track, &title, None, &tracks)));
            };
            if !cursors.insert(cursor.clone()) {
                return Ok(false);
            }
            page = remote.browse_album_tracks(&album_id, Some(&cursor)).await?;
        }
        Ok(false)
    })
    .await
    .map_err(|_| "Spotify album verification timed out".to_owned())?
}

pub async fn browse_spotify_track(
    state: &crate::ServiceCtx,
    track_id: String,
    listing_id: Option<String>,
    artist_name: Option<String>,
) -> Result<Track, String> {
    use burrata_providers::remote_playlists;
    let navigation = listing_id.as_deref().zip(artist_name.as_deref());
    if let Some((listing_id, artist_name)) = navigation {
        if let Some(saved) = state.store.get_library_track(listing_id)? {
            if saved.provider == "spotify"
                && saved.provider_id == track_id
                && saved.artist == artist_name
                && remote_playlists::spotify_navigation_catalog(
                    &saved.provenance["spotifyNavigationCredits"],
                    &track_id,
                    artist_name,
                )
                .is_some()
            {
                return Ok(saved);
            }
        }
    }
    let remote = state
        .remote_playlists
        .as_deref()
        .ok_or("Spotify is unavailable")?
        .get_remote_track("spotify", &track_id)
        .await?;
    if let Some((listing_id, artist_name)) = navigation {
        if let Some(credits) = remote_playlists::spotify_navigation_catalog(
            &remote.provenance["catalog"],
            &track_id,
            artist_name,
        ) {
            let _ = state.store.cache_spotify_artist_navigation(
                listing_id,
                &track_id,
                artist_name,
                credits,
            );
        }
    }
    Ok(remote)
}
