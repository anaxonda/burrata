//! Flexible matching on evidenced same-release uploads (captured Spotify
//! "Bach 1001" live album and its YouTube "Release - Topic" uploads).
use super::*;
use serde_json::json;

const ADAGIO: &str = "Violin Sonata No. 1 in G Minor, BWV 1001: I. Adagio - Live";
const FUGA: &str = "Violin Sonata No. 1 in G Minor, BWV 1001: II. Fuga - Live";
const ADAGIO_UPLOAD: &str = "Violin Sonata No. 1 in G Minor, BWV 1001: I. Adagio";
const FUGA_UPLOAD: &str = "Violin Sonata No. 1 in G Minor, BWV 1001: II. Fuga";

fn spotify_request(id: &str, title: &str, duration: f64) -> Track {
    Track {
        id: format!("spotify:{id}"),
        provider: "spotify".into(),
        provider_id: id.into(),
        source_url: format!("https://open.spotify.com/track/{id}"),
        title: title.into(),
        artist: "Johann Sebastian Bach, Elisabeth Zeuthen Schneider".into(),
        album: Some("Bach 1001".into()),
        duration_seconds: Some(duration),
        provenance: json!({
            "albumId": "6SsdeCxCP21tu64MTdPEoO",
            "artistCredits": [
                {"name": "Johann Sebastian Bach", "provenance": "remoteProviderStructuredCredits",
                 "providerId": "5aIqB5nVVvmFsvSdExz408", "role": null, "joinPhrase": null},
                {"name": "Elisabeth Zeuthen Schneider", "provenance": "remoteProviderStructuredCredits",
                 "providerId": "7y4nsuRJULYMDjjPxJfi6L", "role": null, "joinPhrase": null}
            ],
            "positionScope": "album"
        }),
        ..Track::default()
    }
}

/// The fresh extractor metadata Burrata keeps for a "Provided to YouTube"
/// Topic upload: description-validated album, release day and composer.
fn topic_upload(id: &str, title: &str, artists: &[&str], duration: f64) -> Candidate {
    let credit_line = std::iter::once(title)
        .chain(artists.iter().copied())
        .collect::<Vec<_>>()
        .join(" · ");
    Candidate {
        id: format!("youtube:{id}"),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: title.into(),
        uploader: Some("Release - Topic".into()),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({
            "provider": "youtube",
            "resolvedProviderId": id,
            "sourceMetadataOrigin": "ytDlpFullInfo",
            "channelId": "UCmP-ZihxKLrYvF0oQgq9Ivg",
            "channel": "Release - Topic",
            "track": title,
            "artist": artists.join(", "),
            "artistCount": artists.len(),
            "artists": artists,
            "descriptionCreditLine": credit_line,
            "topicAlbum": "Bach 1001",
            "topicReleaseDate": "2026-11-25",
            "topicComposer": "Johann Sebastian Bach",
            "duration": duration,
        })),
        ..Candidate::default()
    }
}

fn adagio_pair() -> (Track, Candidate) {
    (
        spotify_request("4vQeG6xXH2uV1eD3FZvp8P", ADAGIO, 206.866),
        topic_upload(
            "GSj7ZYiI8cM",
            ADAGIO_UPLOAD,
            &["Elisabeth Zeuthen Schneider", "Viggo Mangor"],
            207.0,
        ),
    )
}

fn fuga_pair() -> (Track, Candidate) {
    (
        spotify_request("64Xbmir5RtFds8vICu30br", FUGA, 335.386),
        topic_upload(
            "Fq0bY2xQm1A",
            FUGA_UPLOAD,
            &["Elisabeth Zeuthen Schneider", "Viggo Mangor"],
            335.0,
        ),
    )
}

fn flexible(track: &Track, candidate: &Candidate) -> MatchAssessment {
    assess_with_options(
        track,
        candidate,
        MatchLevel::Flexible,
        MatchStage::Resolved,
        &FlexibleMatchingOptions::default(),
    )
}

fn meta(candidate: &mut Candidate) -> &mut serde_json::Value {
    candidate.source_metadata.as_mut().unwrap()
}

#[test]
fn flexible_accepts_both_untagged_same_release_live_movements_with_extra_performer() {
    for (track, candidate) in [adagio_pair(), fuga_pair()] {
        let assessment = flexible(&track, &candidate);
        assert_eq!(assessment.action, MatchAction::Accept, "{}: {assessment:?}", track.title);
        assert_ne!(assessment.dimensions.version, Comparison::Conflict);
        assert_ne!(assessment.dimensions.artists, Comparison::Conflict);
        // A release date on the request must agree to be same-release evidence.
        let mut dated = track.clone();
        dated.release_date = Some("2026-11-25T00:00:00Z".into());
        assert_eq!(flexible(&dated, &candidate).action, MatchAction::Accept);
        dated.release_date = Some("2026".into());
        assert_eq!(flexible(&dated, &candidate).action, MatchAction::Accept);
    }
}

#[test]
fn balanced_and_exact_do_not_change_for_the_same_release_upload() {
    for (track, candidate) in [adagio_pair(), fuga_pair()] {
        for level in [MatchLevel::Balanced, MatchLevel::Exact] {
            let assessment = assess(&track, &candidate, level, MatchStage::Resolved);
            assert_ne!(assessment.action, MatchAction::Accept, "{level:?}: {assessment:?}");
        }
    }
}

#[test]
fn flexible_without_same_release_evidence_is_unchanged() {
    let (track, candidate) = adagio_pair();
    let mut other_album = candidate.clone();
    meta(&mut other_album)["topicAlbum"] = json!("Bach: Sonatas and Partitas");
    let mut no_album = candidate.clone();
    meta(&mut no_album)["topicAlbum"] = serde_json::Value::Null;
    let mut stale = candidate.clone();
    meta(&mut stale)["sourceMetadataOrigin"] = json!("ytDlpCandidateMetadata");
    let mut other_date = track.clone();
    other_date.release_date = Some("2019-03-01".into());
    let mut untitled_request = track.clone();
    untitled_request.album = None;
    for (request, upload) in [
        (&track, &other_album),
        (&track, &no_album),
        (&track, &stale),
        (&other_date, &candidate),
        (&untitled_request, &candidate),
    ] {
        let assessment = flexible(request, upload);
        assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
    }
}

#[test]
fn same_release_still_rejects_differing_tags_on_both_sides() {
    let (track, candidate) = adagio_pair();
    for tagged in [
        format!("{ADAGIO_UPLOAD} (Studio)"),
        format!("{ADAGIO_UPLOAD} - Remix"),
        format!("{ADAGIO_UPLOAD} (Remastered 2026)"),
    ] {
        let mut upload = candidate.clone();
        upload.title = tagged.clone();
        meta(&mut upload)["track"] = json!(tagged);
        for level in [MatchLevel::Exact, MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess_with_options(
                &track,
                &upload,
                level,
                MatchStage::Resolved,
                &FlexibleMatchingOptions::default(),
            );
            assert_ne!(assessment.action, MatchAction::Accept, "{tagged} {level:?}: {assessment:?}");
        }
    }
    // A lone remix tag names a different recording even on the same release.
    let mut untagged_request = track.clone();
    untagged_request.title = ADAGIO_UPLOAD.into();
    let mut remix = candidate.clone();
    remix.title = format!("{ADAGIO_UPLOAD} - Remix");
    meta(&mut remix)["track"] = json!(remix.title.clone());
    assert_ne!(flexible(&untagged_request, &remix).action, MatchAction::Accept);
    // The mirrored one-sided case (request untagged, upload tagged Live) is the
    // same recording on the same release.
    let mut live = candidate.clone();
    live.title = ADAGIO.into();
    meta(&mut live)["track"] = json!(ADAGIO);
    assert_eq!(flexible(&untagged_request, &live).action, MatchAction::Accept);
}

#[test]
fn same_release_still_rejects_a_missing_requested_performer() {
    let (track, _) = adagio_pair();
    for artists in [&["Viggo Mangor"][..], &["Viggo Mangor", "Another Cellist"][..]] {
        let upload = topic_upload("GSj7ZYiI8cM", ADAGIO_UPLOAD, artists, 207.0);
        for level in [MatchLevel::Exact, MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess_with_options(
                &track,
                &upload,
                level,
                MatchStage::Resolved,
                &FlexibleMatchingOptions::default(),
            );
            assert_ne!(assessment.action, MatchAction::Accept, "{level:?}: {assessment:?}");
        }
    }
}

#[test]
fn same_release_still_rejects_runtime_outside_tolerance() {
    let (track, candidate) = adagio_pair();
    let mut long = candidate.clone();
    long.duration_seconds = Some(230.0);
    meta(&mut long)["duration"] = json!(230.0);
    for level in [MatchLevel::Exact, MatchLevel::Balanced, MatchLevel::Flexible] {
        let assessment = assess_with_options(
            &track,
            &long,
            level,
            MatchStage::Resolved,
            &FlexibleMatchingOptions::default(),
        );
        assert_ne!(assessment.action, MatchAction::Accept, "{level:?}: {assessment:?}");
    }
}

#[test]
fn release_day_comparison_uses_the_coarser_precision() {
    assert!(release_days_agree("2026-11-25T00:00:00Z", "2026-11-25"));
    assert!(release_days_agree("2026-11", "2026-11-25"));
    assert!(release_days_agree("2026", "2026-11-25"));
    assert!(!release_days_agree("2026-11-24", "2026-11-25"));
    assert!(!release_days_agree("2025", "2026-11-25"));
    assert!(!release_days_agree("garbage", "2026-11-25"));
    assert!(!release_days_agree("2026-11-25-extra", "2026-11-25"));
}

fn closed_world(track: &Track) -> Track {
    let mut closed = track.clone();
    closed.provenance["performerCreditsComplete"] = json!(true);
    closed.provenance["manualFields"] = json!({"performerCreditsComplete": true});
    closed
}

#[test]
fn closed_world_request_superset_is_flexible_only_and_missing_performer_still_conflicts() {
    for (track, candidate) in [adagio_pair(), fuga_pair()] {
        let closed = closed_world(&track);
        let accepted = flexible(&closed, &candidate);
        assert_eq!(accepted.action, MatchAction::Accept, "{accepted:?}");
        assert_eq!(accepted.dimensions.artists, Comparison::Agree, "{accepted:?}");
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let assessment = assess(&closed, &candidate, level, MatchStage::Resolved);
            assert_ne!(assessment.action, MatchAction::Accept, "{level:?}: {assessment:?}");
        }
        // Without same-release evidence the closed-world superset stays a conflict.
        let mut other_album = candidate.clone();
        meta(&mut other_album)["topicAlbum"] = json!("Another Album");
        let rejected = flexible(&closed, &other_album);
        assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");
        assert_eq!(rejected.dimensions.artists, Comparison::Conflict, "{rejected:?}");
        // A missing requested performer stays a conflict on the same release.
        let missing = topic_upload("GSj7ZYiI8cM", ADAGIO_UPLOAD, &["Viggo Mangor"], 207.0);
        let assessment = flexible(&closed, &missing);
        assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
        assert_eq!(assessment.dimensions.artists, Comparison::Conflict, "{assessment:?}");
    }
}
