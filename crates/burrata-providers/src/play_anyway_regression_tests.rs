//! "Play anyway" regressions built from live playback diagnostics (2026-11).
//! Each case is a real MusicBrainz request and the YouTube upload playback
//! extracted or ranked first for it. Only public catalog facts and public
//! video captions are kept.
use super::*;
use crate::recording_match::{assess, Comparison, MatchLevel, MatchStage};

fn musicbrainz(
    id: &str,
    title: &str,
    artist: &str,
    credits: &[(&str, Option<&str>)],
    album: &str,
    duration: f64,
) -> Track {
    let artists = credits
        .iter()
        .map(|(name, join)| json!({"name":name,"canonicalName":name,"joinPhrase":join,"provider":"musicbrainz","role":"artist credit"}))
        .collect::<Vec<_>>();
    Track {
        id: format!("musicbrainz:{id}"),
        provider: "musicbrainz".into(),
        provider_id: id.into(),
        title: title.into(),
        artist: artist.into(),
        album: Some(album.into()),
        duration_seconds: Some(duration),
        provenance: json!({"catalog":{"provider":"musicbrainz","recordingId":id,"verified":true,
            "artistCredit":credits.iter().map(|(name, _)| *name).collect::<Vec<_>>(),"artists":artists}}),
        ..Track::default()
    }
}

/// The extracted video, as playback sees it after the full extractor read.
fn extracted(id: &str, title: &str, uploader: &str, duration: f64) -> Candidate {
    Candidate {
        id: format!("youtube:{id}"),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: title.into(),
        uploader: Some(uploader.into()),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({"provider":"youtube","resolvedProviderId":id,
            "sourceMetadataOrigin":"ytDlpFullInfo","channel":uploader,"duration":duration})),
        ..Candidate::default()
    }
}

/// Assess the candidate like playback's Resolved stage, record the failed
/// request's offer and return it.
fn offer_after_identity_failure(track: &Track, candidate: &Candidate) -> Option<PlayAnywayOffer> {
    let assessment = assess(track, candidate, MatchLevel::Balanced, MatchStage::Resolved);
    assert_ne!(
        assessment.action,
        crate::recording_match::MatchAction::Accept,
        "{assessment:?}"
    );
    // Offers are process-wide; start each case from a request without one.
    play_anyway_offers()
        .lock()
        .unwrap()
        .retain(|(id, _, _)| id != &track.id);
    let trace = SourceTrace::new(None, None, None);
    trace.remember_resolved_rejection(candidate, &assessment);
    record_play_anyway_offer(track, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
    play_anyway_offer(&track.id)
}

fn hanyohan_daft_punk() -> Track {
    musicbrainz(
        "46ef772e-7c2d-4032-b6ff-a2bc2fbeb44d",
        "Daft Punk",
        "한요한 feat. ZENE THE ZILLA",
        &[("한요한", Some(" feat. ")), ("ZENE THE ZILLA", None)],
        "초희귀종",
        215.,
    )
}

#[test]
fn unclassified_caption_annotation_on_the_requested_title_is_offered() {
    // Live: both uploads were extracted, runtime agreed (216 s against 215 s)
    // and the title stayed Unknown only because of "(KOR/ENG)" or the album
    // name in brackets. No offer was produced because the title had to Agree.
    let track = hanyohan_daft_punk();
    let lyric_video = extracted(
        "buq8KldGmss",
        "[Lyric Video] 한요한 - Daft Punk (Feat. ZENE THE ZILLA) (KOR/ENG)",
        "AP Alchemy",
        216.,
    );
    let assessment = assess(
        &track,
        &lyric_video,
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(assessment.dimensions.runtime, Comparison::Agree);
    // Unknown, not Conflict: the base title is the requested one.
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Unknown,
        "{assessment:?}"
    );
    assert!(assessment
        .reasons
        .contains(&crate::recording_match::MatchReason::UnresolvedAnnotation));
    assert!(
        crate::acoustid_verification::metadata_only_blockers(&assessment),
        "{assessment:?}"
    );
    let offer = offer_after_identity_failure(&track, &lyric_video).expect("Play anyway offer");
    assert_eq!(offer.candidate_id, "youtube:buq8KldGmss");
    assert_eq!(offer.url, "https://www.youtube.com/watch?v=buq8KldGmss");

    let album_caption = extracted(
        "rd7_9BmuHFo",
        "한요한 - Daft Punk (Feat. ZENE THE ZILLA) [초희귀종]",
        "Jeff Hwang",
        216.,
    );
    assert_eq!(
        offer_after_identity_failure(&track, &album_caption).map(|offer| offer.candidate_id),
        Some("youtube:rd7_9BmuHFo".into())
    );
}

#[test]
fn soundtrack_cue_with_an_unclassified_caption_is_offered() {
    // Live: "Massive Attack" by Hans Zimmer (408 s), extracted upload 409 s.
    let track = musicbrainz(
        "0913a40e-18b9-41d7-b734-3b813ed0d47c",
        "Massive Attack",
        "Hans Zimmer",
        &[("Hans Zimmer", None)],
        "Inception",
        408.,
    );
    let upload = extracted(
        "qISDs8M3tcM",
        "33 - Inception Expanded Soundtrack - Massive Attack (By Hans Zimmer)",
        "Everything 232",
        409.,
    );
    let assessment = assess(&track, &upload, MatchLevel::Balanced, MatchStage::Resolved);
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Unknown,
        "{assessment:?}"
    );
    assert_eq!(
        offer_after_identity_failure(&track, &upload).map(|offer| offer.candidate_id),
        Some("youtube:qISDs8M3tcM".into())
    );
}

#[test]
fn live_upload_of_a_studio_cover_is_never_offered() {
    // Live: "Teardrop (Massive Attack)" by Spin My Fate (studio, 277.52 s).
    // The only upload with the title is the band's LIVE video (288 s).
    let track = musicbrainz(
        "274421f2-97f7-4928-a65f-d9d3a1dd83a1",
        "Teardrop (Massive Attack)",
        "Spin My Fate",
        &[("Spin My Fate", None)],
        "Cover Songs",
        277.52,
    );
    let live = extracted(
        "pGhbgMTzRDU",
        "Spin My Fate - Teardrop (Massive Attack) LIVE",
        "SPIN MY FATE",
        288.,
    );
    let assessment = assess(&track, &live, MatchLevel::Balanced, MatchStage::Resolved);
    assert!(
        !crate::acoustid_verification::metadata_only_blockers(&assessment),
        "{assessment:?}"
    );
    assert!(offer_after_identity_failure(&track, &live).is_none());
}

#[test]
fn unrelated_search_results_for_a_cover_are_never_offered() {
    // Live: "Teardrop (Massive Attack)" by Melanie Mau & Martin Schnella
    // (180.16 s). YouTube returned only other songs and other performers.
    let track = musicbrainz(
        "db3f6f1e-8a7f-463f-abdb-5a045c59c62d",
        "Teardrop (Massive Attack)",
        "Melanie Mau & Martin Schnella",
        &[("Melanie Mau & Martin Schnella", None)],
        "The Rainbow Tree",
        180.16,
    );
    for (id, title, uploader, duration) in [
        (
            "6ViwEisYxp0",
            "My favorite MASSIVE ATTACK song (cover) !",
            "Pietro Blanca",
            195.,
        ),
        (
            "RxLjCkgqBxw",
            "Sex Machine (James Brown) cover by Alain Chiarazzo et Jean Gomez",
            "Joel Red",
            183.,
        ),
    ] {
        let candidate = extracted(id, title, uploader, duration);
        assert!(
            offer_after_identity_failure(&track, &candidate).is_none(),
            "{title}"
        );
    }
}

#[test]
fn unclassified_annotation_never_hides_a_hard_conflict() {
    let mut track = hanyohan_daft_punk();
    // A request ID of its own: offers are process-wide and tests run together.
    track.id = "musicbrainz:46ef772e-7c2d-4032-b6ff-a2bc2fbeb44e".into();
    track.provider_id = "46ef772e-7c2d-4032-b6ff-a2bc2fbeb44e".into();
    // Same caption, runtime far outside the tolerance.
    let longer = extracted(
        "buq8KldGmss",
        "[Lyric Video] 한요한 - Daft Punk (Feat. ZENE THE ZILLA) (KOR/ENG)",
        "AP Alchemy",
        262.,
    );
    assert!(offer_after_identity_failure(&track, &longer).is_none());
    // Same caption shape on another song.
    let other_song = extracted(
        "AAAAAAAAAAA",
        "[Lyric Video] 한요한 - Starlight (Feat. ZENE THE ZILLA) (KOR/ENG)",
        "AP Alchemy",
        216.,
    );
    assert!(offer_after_identity_failure(&track, &other_song).is_none());
    // A remix of the requested song.
    let remix = extracted(
        "BBBBBBBBBBB",
        "[Lyric Video] 한요한 - Daft Punk (Feat. ZENE THE ZILLA) (Remix) (KOR/ENG)",
        "AP Alchemy",
        216.,
    );
    let assessment = assess(&track, &remix, MatchLevel::Balanced, MatchStage::Resolved);
    assert!(
        !crate::acoustid_verification::metadata_only_blockers(&assessment),
        "{assessment:?}"
    );
    assert!(offer_after_identity_failure(&track, &remix).is_none());
}

#[test]
fn soundcloud_near_miss_extracted_first_does_not_hide_the_youtube_offer() {
    // Live: YouTube and SoundCloud extract concurrently. When the SoundCloud
    // upload's Resolved verdict was recorded first, the trace picked it, no
    // offer could be built for it, and the YouTube near-miss was never offered.
    let mut track = hanyohan_daft_punk();
    track.id = "musicbrainz:46ef772e-7c2d-4032-b6ff-a2bc2fbeb44f".into();
    track.provider_id = "46ef772e-7c2d-4032-b6ff-a2bc2fbeb44f".into();
    let soundcloud = Candidate {
        id: "soundcloud:jeff-hwang2/hanyohan-daft-punk".into(),
        provider: "soundcloud".into(),
        url: "https://soundcloud.com/jeff-hwang2/hanyohan-daft-punk".into(),
        title: "한요한 - Daft Punk (Feat. ZENE THE ZILLA) [초희귀종]".into(),
        uploader: Some("Jeff Hwang".into()),
        duration_seconds: Some(215.486),
        ..Candidate::default()
    };
    let youtube = extracted(
        "buq8KldGmss",
        "[Lyric Video] 한요한 - Daft Punk (Feat. ZENE THE ZILLA) (KOR/ENG)",
        "AP Alchemy",
        216.,
    );
    let trace = SourceTrace::new(None, None, None);
    for candidate in [&soundcloud, &youtube] {
        let assessment = assess(
            &track,
            candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert!(
            crate::acoustid_verification::metadata_only_blockers(&assessment),
            "{assessment:?}"
        );
        trace.remember_resolved_rejection(candidate, &assessment);
    }
    assert_eq!(
        trace.play_anyway_candidate().unwrap().resolved.id,
        "youtube:buq8KldGmss"
    );
    record_play_anyway_offer(&track, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
    assert_eq!(
        play_anyway_offer(&track.id).unwrap().candidate_id,
        "youtube:buq8KldGmss"
    );
}
