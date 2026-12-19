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
    // Several editions of the one requested album (same title, same verified
    // artist) are not a real choice: open the canonical edition and leave the
    // other editions to the album page.
    if choices.len() > 1
        && !album.is_empty()
        && choices
            .iter()
            .all(|choice| key(&choice.release.title) == key(album))
    {
        return choices
            .iter()
            .enumerate()
            .min_by_key(|(_, choice)| edition_rank(&choice.release))
            .map(|(index, _)| index);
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

/// Lower is more canonical: MusicBrainz, the earliest year, a CD/digital
/// format over vinyl, then a stable id.
fn edition_rank(release: &ArtistReleaseRef) -> (bool, u32, bool, String) {
    let year = release
        .year
        .filter(|year| *year > 0)
        .or_else(|| {
            release
                .release_date
                .as_deref()
                .and_then(|date| date.get(..4)?.parse().ok())
        })
        .unwrap_or(9999);
    let vinyl = release.format.as_deref().is_some_and(|format| {
        let format = format.to_lowercase();
        format.contains("lp") || format.contains("vinyl") || format.contains("12\"")
    });
    (
        release.release.provider != "musicbrainz",
        year,
        vinyl,
        release.release.id.clone(),
    )
}

#[cfg(test)]
mod edition_tests {
    use super::*;
    fn choice(
        provider: &str,
        id: &str,
        title: &str,
        year: Option<u32>,
        format: Option<&str>,
    ) -> AlbumChoice {
        let mut release: ArtistReleaseRef = serde_json::from_value(serde_json::json!({
            "release": {"provider": provider, "id": id},
            "title": title, "credits": [], "sourceUrl": "",
        }))
        .unwrap();
        release.year = year;
        release.format = format.map(str::to_owned);
        AlbumChoice {
            release,
            artist: ArtistRef {
                provider: provider.into(),
                id: "a".into(),
            },
            reason: String::new(),
            evidence: AlbumMembershipEvidence::RadioTracklistMatch,
        }
    }

    #[test]
    fn editions_of_one_album_resolve_to_the_canonical_edition() {
        let title = "That Sea, the Gambler";
        let choices = vec![
            choice("discogs", "1", title, Some(2020), Some("LP, Reissue")),
            choice("discogs", "2", title, Some(2007), Some("CD")),
            choice("musicbrainz", "3", title, Some(2007), None),
            choice("discogs", "4", title, Some(2011), Some("LP")),
            choice("discogs", "5", title, None, Some("LP")),
        ];
        assert_eq!(preferred_choice(&choices, title, true), Some(2));
        // Without a MusicBrainz edition the earliest CD wins.
        assert_eq!(preferred_choice(&choices[..2], title, true), Some(1));
    }

    #[test]
    fn genuinely_different_albums_stay_ambiguous() {
        let choices = vec![
            choice("musicbrainz", "1", "Greatest Hits", Some(1990), None),
            choice("musicbrainz", "2", "Greatest Hits Live", Some(1995), None),
        ];
        assert_eq!(preferred_choice(&choices, "Greatest Hits", true), None);
        assert_eq!(preferred_choice(&choices, "Greatest Hits", false), None);
    }
}
