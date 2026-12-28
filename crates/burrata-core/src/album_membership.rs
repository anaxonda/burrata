//! Whether a track is a member of a release's track list. A matching display
//! title alone never proves membership. Shared by the app's album navigation
//! and the store hooks of every host.
use crate::models::Track;

pub fn key(value: &str) -> String {
    crate::recording_identity::search_fold(value)
}

pub fn album_artist(track: &Track) -> String {
    if let Some(artist) = track
        .album_artist
        .as_deref()
        .filter(|v| !v.trim().is_empty())
    {
        return artist.to_owned();
    }
    let identity = crate::recording_identity::RecordingIdentity::from_track(track);
    identity
        .credits
        .iter()
        .find(|credit| crate::recording_identity::is_performer_credit_role(&credit.role))
        .map(|credit| credit.name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| track.artist.clone())
}
/// Split an unstructured joined credit ("The Bug / YL Hooi") into its names.
pub fn joined_credit_parts(value: &str) -> Vec<String> {
    let mut parts = vec![value.trim().to_owned()];
    for separator in [" / ", "; ", ", ", " & "] {
        parts = parts
            .iter()
            .flat_map(|part| {
                part.split(separator)
                    .map(|name| name.trim().to_owned())
                    .collect::<Vec<_>>()
            })
            .filter(|name| !name.is_empty())
            .collect();
    }
    parts
}

/// The request's credit names when the provider gave no structured credits:
/// a joined display credit is split into at most four names. A single name,
/// a structured credit list, or an over-long join stays atomic.
pub fn unstructured_credit_parts(track: &Track, credit: &str) -> Vec<String> {
    let atomic = vec![credit.trim().to_owned()];
    if !crate::recording_identity::RecordingIdentity::from_track(track)
        .credits
        .is_empty()
    {
        return atomic;
    }
    let parts = joined_credit_parts(credit);
    if (2..=4).contains(&parts.len()) && parts.iter().all(|part| part.chars().count() <= 120) {
        parts
    } else {
        atomic
    }
}

/// A release or member credit list agrees with the requested album artist
/// when it names the whole display credit, every joined part, or the first
/// joined part (the lead album artist). A provider's own joined credit
/// ("The Bug & YL Hooi") is compared by its parts too.
pub fn credit_names_match(names: &[String], artist: &str, parts: &[String]) -> bool {
    let whole = key(artist);
    if whole.is_empty() {
        return false;
    }
    let keys = names
        .iter()
        .flat_map(|name| {
            std::iter::once(key(name))
                .chain(joined_credit_parts(name).into_iter().map(|part| key(&part)))
        })
        .filter(|name| !name.is_empty())
        .collect::<std::collections::HashSet<_>>();
    if keys.contains(&whole) {
        return true;
    }
    parts.len() > 1
        && (parts.iter().all(|part| keys.contains(&key(part))) || keys.contains(&key(&parts[0])))
}

pub fn album_artists_agree(request: &Track, member: &Track) -> bool {
    let expected = album_artist(request);
    if key(&expected).is_empty() {
        return false;
    }
    let member_artist = album_artist(member);
    if key(&expected) == key(&member_artist) {
        return true;
    }
    let parts = unstructured_credit_parts(request, &expected);
    if parts.len() < 2 {
        return false;
    }
    let mut names = vec![member_artist];
    names.extend(
        crate::recording_identity::RecordingIdentity::from_track(member)
            .credits
            .into_iter()
            .filter(|credit| crate::recording_identity::is_performer_credit_role(&credit.role))
            .map(|credit| credit.name),
    );
    credit_names_match(&names, &expected, &parts)
}

/// A version that only names the guests ("(feat. Pharrell Williams)") is no other version.
fn version_key(version: Option<&str>) -> Option<String> {
    let version = version?;
    let parsed = crate::recording_identity::parse_title(&format!("Song {}", version.trim()));
    let only_guests = parsed.featured_credit.is_some()
        && parsed.version.is_none()
        && key(&parsed.title) == key("Song");
    (!only_guests).then(|| key(version))
}

fn guests(track: &Track) -> std::collections::HashSet<String> {
    let version = track.version.as_deref().unwrap_or_default();
    [track.title.clone(), format!("Song {version}")]
        .iter()
        .filter_map(|text| crate::recording_identity::parse_title(text).featured_credit)
        .flat_map(|credit| joined_credit_parts(&credit.replace(" and ", " & ")))
        .map(|name| key(&name))
        .filter(|name| !name.is_empty())
        .collect()
}

/// Both name guests, and nobody is named by both. The same recording code settles it: then a
/// guest is only spelled differently.
fn guests_differ(request: &Track, member: &Track) -> bool {
    let code = |track: &Track| {
        let code = track.isrc.as_deref()?;
        crate::recording_identity::normalize_isrc(code)
    };
    if code(request).is_some_and(|wanted| code(member) == Some(wanted)) {
        return false;
    }
    let (wanted, found) = (guests(request), guests(member));
    !wanted.is_empty() && !found.is_empty() && wanted.is_disjoint(&found)
}

/// One title is written in another script and the recording code says that it is the same song.
/// The caller still compares version and length.
fn translated_title(request: &Track, member: &Track, wanted: &str, found: &str) -> bool {
    let code = |track: &Track| {
        crate::recording_identity::normalize_isrc(track.isrc.as_deref().unwrap_or_default())
    };
    code(request).is_some_and(|wanted| code(member) == Some(wanted))
        && crate::text_fold::in_different_scripts(wanted, found)
}

/// A matching display title alone never proves membership in a release.
pub fn recording_member(request: &Track, tracks: &[Track]) -> bool {
    if request.title.trim().is_empty()
        || crate::recording_identity::RecordingIdentity::from_track(request).identifier_conflict
    {
        return false;
    }
    let matches = tracks
        .iter()
        .filter(|member| {
            let title = crate::recording_identity::parse_title(&request.title);
            let actual = crate::recording_identity::parse_title(&member.title);
            (key(&title.title) == key(&actual.title)
                || translated_title(request, member, &title.title, &actual.title))
                && !guests_differ(request, member)
                && title.version.as_deref().map(key) == actual.version.as_deref().map(key)
                && version_key(request.version.as_deref()) == version_key(member.version.as_deref())
                && request
                    .duration_seconds
                    .zip(member.duration_seconds)
                    .is_some_and(|(a, b)| {
                        a.is_finite() && b.is_finite() && a > 0.0 && b > 0.0 && (a - b).abs() <= 2.0
                    })
                && match (request.isrc.as_deref(), member.isrc.as_deref()) {
                    (Some(a), Some(b)) => crate::recording_identity::normalize_isrc(a)
                        .zip(crate::recording_identity::normalize_isrc(b))
                        .is_some_and(|(a, b)| a == b),
                    _ => album_artists_agree(request, member),
                }
        })
        .count();
    matches == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_code_bridges_a_translated_title_and_nothing_else() {
        let song = |title: &str, isrc: Option<&str>, seconds: f64| Track {
            title: title.into(),
            artist: "Cho Yong Pil".into(),
            isrc: isrc.map(str::to_owned),
            duration_seconds: Some(seconds),
            ..Track::default()
        };
        let code = Some("KRB819900149");
        let request = song("Red Dragonfly", code, 327.0);
        let member = |member: Track| recording_member(&request, &[member]);
        assert!(member(song("고추잠자리", Some("KR-B81-99-00149"), 327.0)));
        for other in [
            song("고추잠자리", None, 327.0),
            song("고추잠자리", Some("KRB819900150"), 327.0),
            song("고추잠자리", code, 331.0),
            song("고추잠자리 (Live)", code, 327.0),
            song("Blue Dragonfly", code, 327.0),
        ] {
            let told = format!("{other:?}");
            assert!(!member(other), "{told}");
        }
        let same = song("고추잠자리", code, 327.0);
        let mut live = request.clone();
        live.version = Some("Live".into());
        assert!(!recording_member(&live, &[same.clone()]));
        assert!(!recording_member(&request, &[same.clone(), same]));
    }
}
