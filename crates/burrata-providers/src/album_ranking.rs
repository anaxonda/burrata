use crate::artists::{ArtistRef, ArtistReleaseRef};
use burrata_core::{album_membership::key, models::Track};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumChoice {
    pub release: ArtistReleaseRef,
    pub artist: ArtistRef,
    pub reason: String,
    pub evidence: AlbumMembershipEvidence,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AlbumMembershipEvidence {
    RecordingOccurrence,
    CompleteTimeline,
    RadioTracklistMatch,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum AlbumResolution {
    Spotify {
        #[serde(rename = "albumId")]
        album_id: String,
        title: String,
    },
    Resolved {
        destination: AlbumChoice,
    },
    Ambiguous {
        choices: Vec<AlbumChoice>,
    },
    Unavailable {
        reason: String,
        #[serde(rename = "sourceAlbumUrl")]
        source_album_url: Option<String>,
    },
}
pub fn same_album_timeline(
    source: &[crate::youtube_music::YouTubeMusicItem],
    catalog: &[Track],
) -> bool {
    if source.len() < 2 || source.len() != catalog.len() {
        return false;
    }
    let mut shortened_titles = 0;
    let aligned = source.iter().zip(catalog).all(|(left, right)| {
        let left_title = burrata_core::recording_identity::parse_title(&left.title);
        let right_title = burrata_core::recording_identity::parse_title(&right.title);
        let left_key = key(&left_title.title);
        let right_key = key(&right_title.title);
        let title_agrees = if left_key == right_key {
            !left_key.is_empty()
        } else {
            let (short, long) = if left_key.len() < right_key.len() {
                (&left_key, &right_key)
            } else {
                (&right_key, &left_key)
            };
            // A provider can use a shorter song label ("Cada Domingo").
            // This is navigation evidence only: at least nine other titles
            // and every ordered runtime must agree in a complete programme.
            let shortened = short.split_whitespace().count() >= 2
                && long.split_whitespace().count() >= 4
                && long.starts_with(&format!("{short} "));
            shortened_titles += usize::from(shortened);
            shortened
        };
        title_agrees
            && left_title.version.as_deref().map(key) == right_title.version.as_deref().map(key)
            && right.version.as_deref().is_none_or(|v| v.trim().is_empty())
            && left
                .duration_seconds
                .zip(right.duration_seconds)
                .is_some_and(|(a, b)| {
                    a.is_finite() && b.is_finite() && a > 0.0 && b > 0.0 && (a - b).abs() <= 2.0
                })
    });
    aligned && (shortened_titles == 0 || source.len() >= 10 && shortened_titles == 1)
}

pub fn preferred_choice(choices: &[AlbumChoice], album: &str, incomplete: bool) -> Option<usize> {
    if let [only] = choices {
        if !album.is_empty() && key(&only.release.title) == key(album) {
            return Some(0);
        }
    }
    if incomplete {
        return None;
    }
    let timelines = choices
        .iter()
        .enumerate()
        .filter(|(_, choice)| choice.evidence == AlbumMembershipEvidence::CompleteTimeline)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    // A complete programme can select one edition even when this song also
    // occurs on other albums or an edition with a different running order.
    if timelines.len() == 1 {
        return Some(timelines[0]);
    }
    None
}
