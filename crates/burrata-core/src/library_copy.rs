//! "Prefer my library copy": when may the owner's own copy (local file or
//! media server) replace a stream or video of the same recording?
//!
//! Identity is strict. Equal ISRC or MusicBrainz recording ID, or an exact
//! normalized title + artist + runtime within two seconds, all under the
//! shared Exact matcher. A live, remix, edit, cover or otherwise different
//! version never matches.
use crate::models::{Candidate, Track};
use crate::recording_match::{
    assess_with_options, Comparison, MatchAction, MatchLevel, MatchRelationship, MatchStage,
};
use serde::Serialize;

pub const RUNTIME_TOLERANCE_SECONDS: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CopyEvidence {
    Isrc,
    Mbid,
    ExactPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyQuality {
    Any,
    PreferLossless,
    LosslessOnly,
}

impl CopyQuality {
    /// Unknown settings values behave as "any".
    pub fn parse(value: &str) -> Self {
        match value {
            "preferLossless" => Self::PreferLossless,
            "losslessOnly" => Self::LosslessOnly,
            _ => Self::Any,
        }
    }

    /// May the library copy replace the original?
    /// `copy_lossless` is `None` when the copy's format is not known.
    pub fn allows(self, copy_lossless: Option<bool>, original_lossless: bool) -> bool {
        match self {
            Self::Any => true,
            Self::PreferLossless => copy_lossless == Some(true) || !original_lossless,
            Self::LosslessOnly => copy_lossless == Some(true),
        }
    }
}

pub fn codec_is_lossless(codec: &str) -> bool {
    let codec = codec.trim().to_ascii_lowercase();
    matches!(
        codec.as_str(),
        "flac" | "alac" | "wav" | "wave" | "aiff" | "aif" | "wavpack" | "wv" | "ape" | "tta"
    ) || codec.starts_with("pcm_")
}

fn copy_candidate(copy: &Track) -> Candidate {
    let title = copy
        .version
        .as_deref()
        .filter(|version| !version.trim().is_empty())
        .map(|version| format!("{} ({version})", copy.title))
        .unwrap_or_else(|| copy.title.clone());
    Candidate {
        id: copy.id.clone(),
        provider: "library".into(),
        url: copy.id.clone(),
        title: title.clone(),
        uploader: Some(copy.artist.clone()),
        duration_seconds: copy.duration_seconds,
        permission: "owned".into(),
        source_metadata: Some(serde_json::json!({
            "track": title, "artist": copy.artist, "duration": copy.duration_seconds,
            "isrc": copy.isrc, "sourceMetadataOrigin": "libraryCopy",
        })),
        ..Candidate::default()
    }
}

fn recording_mbid(track: &Track) -> Option<String> {
    let catalog = &track.provenance["catalog"];
    let id = if catalog["provider"] == "musicbrainz" && catalog["verified"] == true {
        catalog["recordingId"].as_str()
    } else if track.provider == "musicbrainz" {
        Some(track.provider_id.as_str())
    } else {
        track.provenance["recordingId"].as_str()
    }?;
    let id = id.trim().to_ascii_lowercase();
    (id.len() == 36
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'))
    .then_some(id)
}

/// Does `copy` hold the same recording as `request`? `None` means no.
pub fn copy_evidence(request: &Track, copy: &Track) -> Option<CopyEvidence> {
    if copy.playback_range.is_some()
        || copy.provider == "chapter"
        || copy.provenance["automaticExcerpt"].is_object()
        || copy.provenance["chapter"].is_object()
        || request.id == copy.id
    {
        return None;
    }
    let assessment = assess_with_options(
        request,
        &copy_candidate(copy),
        MatchLevel::Exact,
        MatchStage::Resolved,
        &Default::default(),
    );
    let dimensions = &assessment.dimensions;
    let requested_isrc = request
        .isrc
        .as_deref()
        .and_then(crate::recording_identity::normalize_isrc);
    let copy_isrc = copy
        .isrc
        .as_deref()
        .and_then(crate::recording_identity::normalize_isrc);
    let (request_mbid, copy_mbid) = (recording_mbid(request), recording_mbid(copy));
    if dimensions.runtime == Comparison::Conflict
        || dimensions.artists == Comparison::Conflict
        || dimensions.version == Comparison::Conflict
        || requested_isrc
            .as_ref()
            .zip(copy_isrc.as_ref())
            .is_some_and(|(a, b)| a != b)
        || request_mbid
            .as_ref()
            .zip(copy_mbid.as_ref())
            .is_some_and(|(a, b)| a != b)
    {
        return None;
    }
    if requested_isrc.is_some() && requested_isrc == copy_isrc {
        return Some(CopyEvidence::Isrc);
    }
    if request_mbid.is_some() && request_mbid == copy_mbid {
        return Some(CopyEvidence::Mbid);
    }
    let runtime_close = request
        .duration_seconds
        .zip(copy.duration_seconds)
        .is_some_and(|(a, b)| (a - b).abs() <= RUNTIME_TOLERANCE_SECONDS);
    (dimensions.title == Comparison::Agree
        && dimensions.artists == Comparison::Agree
        && dimensions.runtime == Comparison::Agree
        && assessment.action == MatchAction::Accept
        && assessment.relationship == MatchRelationship::Exact
        && runtime_close)
        .then_some(CopyEvidence::ExactPolicy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str, duration: f64) -> Track {
        Track {
            id: id.into(),
            provider: id.split(':').next().unwrap().into(),
            title: title.into(),
            artist: artist.into(),
            duration_seconds: Some(duration),
            ..Track::default()
        }
    }

    #[test]
    fn exact_title_artist_and_runtime_match() {
        let request = track("spotify:1", "Mary", "Big Thief", 261.0);
        let copy = track("jellyfin:1", "Mary", "Big Thief", 262.0);
        assert_eq!(
            copy_evidence(&request, &copy),
            Some(CopyEvidence::ExactPolicy)
        );
    }

    #[test]
    fn runtime_must_be_within_two_seconds() {
        let request = track("spotify:1", "Mary", "Big Thief", 261.0);
        assert!(
            copy_evidence(&request, &track("jellyfin:1", "Mary", "Big Thief", 264.5)).is_none()
        );
        assert!(
            copy_evidence(&request, &track("jellyfin:1", "Mary", "Big Thief", 200.0)).is_none()
        );
    }

    #[test]
    fn other_versions_never_match() {
        let request = track("spotify:1", "Mary", "Big Thief", 261.0);
        for title in [
            "Mary (Live)",
            "Mary (Remix)",
            "Mary (Radio Edit)",
            "Mary (Acoustic)",
            "Mary (Instrumental)",
            "Mary (Cover)",
        ] {
            let copy = track("jellyfin:1", title, "Big Thief", 261.0);
            assert!(copy_evidence(&request, &copy).is_none(), "{title}");
        }
        let live = track("spotify:2", "Mary (Live at KEXP)", "Big Thief", 261.0);
        assert!(copy_evidence(&live, &track("jellyfin:1", "Mary", "Big Thief", 261.0)).is_none());
    }

    #[test]
    fn another_artist_never_matches() {
        let request = track("spotify:1", "Mary", "Big Thief", 261.0);
        assert!(copy_evidence(
            &request,
            &track("jellyfin:1", "Mary", "Someone Else", 261.0)
        )
        .is_none());
    }

    #[test]
    fn equal_isrc_matches_but_conflicting_isrc_does_not() {
        let mut request = track("spotify:1", "Mary", "Big Thief", 261.0);
        request.isrc = Some("US-ABC-24-12345".into());
        let mut copy = track("jellyfin:1", "Mary", "Big Thief", 261.0);
        copy.isrc = Some("USABC2412345".into());
        assert_eq!(copy_evidence(&request, &copy), Some(CopyEvidence::Isrc));
        copy.isrc = Some("USABC2412399".into());
        assert!(copy_evidence(&request, &copy).is_none());
    }

    #[test]
    fn a_live_copy_with_the_same_isrc_text_is_still_a_different_version() {
        let mut request = track("spotify:1", "Mary", "Big Thief", 261.0);
        request.isrc = Some("USABC2412345".into());
        let mut copy = track("jellyfin:1", "Mary (Live)", "Big Thief", 261.0);
        copy.isrc = Some("USABC2412345".into());
        assert!(copy_evidence(&request, &copy).is_none());
    }

    #[test]
    fn a_track_never_matches_itself() {
        let request = track("jellyfin:1", "Mary", "Big Thief", 261.0);
        assert!(copy_evidence(&request, &request.clone()).is_none());
    }

    #[test]
    fn quality_conditions() {
        use CopyQuality::*;
        assert!(Any.allows(None, true));
        assert!(Any.allows(Some(false), false));
        // Prefer lossless: switch if the copy is lossless or the original is not.
        assert!(PreferLossless.allows(Some(true), true));
        assert!(PreferLossless.allows(Some(false), false));
        assert!(PreferLossless.allows(None, false));
        assert!(!PreferLossless.allows(Some(false), true));
        // Lossless only: the copy must be provably lossless.
        assert!(LosslessOnly.allows(Some(true), false));
        assert!(!LosslessOnly.allows(Some(false), false));
        assert!(!LosslessOnly.allows(None, false));
        assert_eq!(CopyQuality::parse("losslessOnly"), LosslessOnly);
        assert_eq!(CopyQuality::parse("preferLossless"), PreferLossless);
        assert_eq!(CopyQuality::parse("nonsense"), Any);
    }

    #[test]
    fn lossless_codecs() {
        for codec in ["flac", "FLAC", "alac", "wav", "pcm_s24le", "aiff"] {
            assert!(codec_is_lossless(codec), "{codec}");
        }
        for codec in ["mp3", "aac", "opus", "vorbis", ""] {
            assert!(!codec_is_lossless(codec), "{codec}");
        }
    }
}
