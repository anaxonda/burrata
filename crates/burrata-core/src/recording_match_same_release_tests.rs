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
        assert_eq!(
            assessment.action,
            MatchAction::Accept,
            "{}: {assessment:?}",
            track.title
        );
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
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{level:?}: {assessment:?}"
            );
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
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let assessment = assess_with_options(
                &track,
                &upload,
                level,
                MatchStage::Resolved,
                &FlexibleMatchingOptions::default(),
            );
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{tagged} {level:?}: {assessment:?}"
            );
        }
    }
    // A lone remix tag names a different recording even on the same release.
    let mut untagged_request = track.clone();
    untagged_request.title = ADAGIO_UPLOAD.into();
    let mut remix = candidate.clone();
    remix.title = format!("{ADAGIO_UPLOAD} - Remix");
    meta(&mut remix)["track"] = json!(remix.title.clone());
    assert_ne!(
        flexible(&untagged_request, &remix).action,
        MatchAction::Accept
    );
    // The mirrored one-sided case (request untagged, upload tagged Live) is the
    // same recording on the same release.
    let mut live = candidate.clone();
    live.title = ADAGIO.into();
    meta(&mut live)["track"] = json!(ADAGIO);
    assert_eq!(
        flexible(&untagged_request, &live).action,
        MatchAction::Accept
    );
}

#[test]
fn same_release_still_rejects_a_missing_requested_performer() {
    let (track, _) = adagio_pair();
    for artists in [
        &["Viggo Mangor"][..],
        &["Viggo Mangor", "Another Cellist"][..],
    ] {
        let upload = topic_upload("GSj7ZYiI8cM", ADAGIO_UPLOAD, artists, 207.0);
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let assessment = assess_with_options(
                &track,
                &upload,
                level,
                MatchStage::Resolved,
                &FlexibleMatchingOptions::default(),
            );
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{level:?}: {assessment:?}"
            );
        }
    }
}

#[test]
fn same_release_still_rejects_runtime_outside_tolerance() {
    let (track, candidate) = adagio_pair();
    let mut long = candidate.clone();
    long.duration_seconds = Some(230.0);
    meta(&mut long)["duration"] = json!(230.0);
    for level in [
        MatchLevel::Exact,
        MatchLevel::Balanced,
        MatchLevel::Flexible,
    ] {
        let assessment = assess_with_options(
            &track,
            &long,
            level,
            MatchStage::Resolved,
            &FlexibleMatchingOptions::default(),
        );
        assert_ne!(
            assessment.action,
            MatchAction::Accept,
            "{level:?}: {assessment:?}"
        );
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
        assert_eq!(
            accepted.dimensions.artists,
            Comparison::Agree,
            "{accepted:?}"
        );
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let assessment = assess(&closed, &candidate, level, MatchStage::Resolved);
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{level:?}: {assessment:?}"
            );
        }
        // Without same-release evidence the closed-world superset stays a conflict.
        let mut other_album = candidate.clone();
        meta(&mut other_album)["topicAlbum"] = json!("Another Album");
        let rejected = flexible(&closed, &other_album);
        assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");
        assert_eq!(
            rejected.dimensions.artists,
            Comparison::Conflict,
            "{rejected:?}"
        );
        // A missing requested performer stays a conflict on the same release.
        let missing = topic_upload("GSj7ZYiI8cM", ADAGIO_UPLOAD, &["Viggo Mangor"], 207.0);
        let assessment = flexible(&closed, &missing);
        assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Conflict,
            "{assessment:?}"
        );
    }
}

fn pop_request() -> Track {
    Track {
        id: "spotify:popSameRelease01".into(),
        provider: "spotify".into(),
        provider_id: "popSameRelease01".into(),
        title: "Corazón".into(),
        artist: "Band".into(),
        album: Some("Canciones".into()),
        duration_seconds: Some(200.0),
        provenance: json!({"artistCredits": [{"name": "Band", "role": null}]}),
        ..Track::default()
    }
}

fn pop_upload(title: &str, album: &str) -> Candidate {
    let mut candidate = topic_upload("PopUpload01", title, &["Band"], 200.0);
    meta(&mut candidate)["topicAlbum"] = json!(album);
    meta(&mut candidate)["topicReleaseDate"] = json!(null);
    candidate
}

#[test]
fn descriptive_one_sided_label_on_the_same_release_is_not_a_hard_reject() {
    let track = pop_request();
    let candidate = pop_upload("Corazón (Spanish Version)", "Canciones");
    let flexible = flexible(&track, &candidate);
    assert_eq!(
        flexible.dimensions.version,
        Comparison::Unknown,
        "{flexible:?}"
    );
    assert_eq!(flexible.action, MatchAction::Accept, "{flexible:?}");
    // Strict: no hard reject, but no acceptance on a descriptive label alone.
    let strict = assess(
        &track,
        &candidate,
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(strict.dimensions.version, Comparison::Unknown, "{strict:?}");
    assert_eq!(strict.action, MatchAction::Enrich, "{strict:?}");
    // Exact keeps the conflict.
    assert_ne!(
        assess(&track, &candidate, MatchLevel::Exact, MatchStage::Resolved).action,
        MatchAction::Accept
    );
}

#[test]
fn descriptive_label_without_same_release_evidence_stays_rejected() {
    let track = pop_request();
    let candidate = pop_upload("Corazón (Spanish Version)", "Other Album");
    for level in [
        MatchLevel::Exact,
        MatchLevel::Balanced,
        MatchLevel::Flexible,
    ] {
        let assessment = assess(&track, &candidate, level, MatchStage::Resolved);
        assert_eq!(
            assessment.action,
            MatchAction::Reject,
            "{level:?} {assessment:?}"
        );
    }
}

#[test]
fn live_remix_acoustic_and_radio_edit_labels_stay_rejected_on_the_same_release() {
    let track = pop_request();
    // (label, Flexible accepts it on the evidenced same release). Only the
    // existing one-sided performance rule (a Topic upload dropping "Live")
    // applies; mixes, edits and combined live+mix tags stay rejected.
    for (label, flexible_same_release) in [
        ("Corazón (Live)", true),
        ("Corazón (Acoustic)", true),
        ("Corazón (Club Remix)", false),
        ("Corazón (Radio Edit)", false),
        ("Corazón (Live Remix)", false),
        ("Corazón (Remix) (Live)", false),
    ] {
        let candidate = pop_upload(label, "Canciones");
        let strict = assess(
            &track,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_ne!(strict.action, MatchAction::Accept, "{label} {strict:?}");
        let flexible = assess(
            &track,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            flexible.action == MatchAction::Accept,
            flexible_same_release,
            "{label} {flexible:?}"
        );
        // Without same-release evidence every tag mismatch is rejected.
        let other_release = pop_upload(label, "Other Album");
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(&track, &other_release, level, MatchStage::Resolved);
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{label} {level:?} {assessment:?}"
            );
        }
    }
}

#[test]
fn version_kinds_are_order_independent_and_multi_tag() {
    assert_eq!(version_kinds("Live Remix"), ["live", "remix"]);
    assert_eq!(version_kinds("Remix Live"), ["live", "remix"]);
    assert_eq!(version_kind("Remix Live"), version_kind("Live Remix"));
    assert_eq!(version_kinds("Acoustic Live"), ["live", "acoustic"]);
    assert_eq!(version_kinds("Beatles Cover"), ["cover"]);
    assert_eq!(version_kinds("Radio Edit"), ["radio edit"]);
    assert_eq!(version_kinds("Spanish Version"), Vec::<String>::new());
    // Different labels in one dimension conflict; different dimensions,
    // and an unknown facet beside a known one, do not.
    let conflicts = |values: &[&str]| {
        conflicting_semantic_observations(&values.iter().map(|v| v.to_string()).collect::<Vec<_>>())
    };
    assert!(conflicts(&["live", "live at wembley remix"]));
    assert!(conflicts(&["alice remix", "bob remix"]));
    assert!(conflicts(&["spanish version", "english version"]));
    assert!(!conflicts(&["spanish version", "radio edit"]));
    assert!(!conflicts(&["live", "remastered 2011"]));
    assert!(conflicts(&["cover by a", "cover by b"]));
}

#[test]
fn youtube_music_album_position_is_album_evidence_only_when_it_agrees() {
    let track = spotify_request("4umPZJv5KmI1MZf1NvUrTO", ADAGIO, 252.);
    let mut upload = topic_upload(
        "pDl1Gk1qK1E",
        ADAGIO_UPLOAD,
        &["Johann Sebastian Bach"],
        252.,
    );
    let metadata = upload.source_metadata.as_mut().unwrap();
    metadata.as_object_mut().unwrap().remove("topicAlbum");
    metadata
        .as_object_mut()
        .unwrap()
        .remove("youtubeGeneratedAlbum");
    metadata.as_object_mut().unwrap().remove("topicReleaseDate");
    metadata
        .as_object_mut()
        .unwrap()
        .remove("youtubeGeneratedReleaseDate");
    assert!(!fresh_same_release_evidence(&track, &upload));
    let set = |upload: &mut Candidate, key: &str, value: Value| {
        upload.source_metadata.as_mut().unwrap()[key] = value;
    };
    set(
        &mut upload,
        "youtubeMusicAlbumPosition",
        json!({"album":"Bach 1001","position":1,"browseId":"MPREb_x"}),
    );
    assert!(fresh_same_release_evidence(&track, &upload));
    set(
        &mut upload,
        "youtubeMusicAlbumPosition",
        json!({"album":"Another Album","position":1}),
    );
    assert!(!fresh_same_release_evidence(&track, &upload));
    set(
        &mut upload,
        "youtubeMusicAlbumPosition",
        json!({"album":"Bach 1001","position":1}),
    );
    set(&mut upload, "topicAlbum", json!("Another Album"));
    assert!(!fresh_same_release_evidence(&track, &upload));
}
