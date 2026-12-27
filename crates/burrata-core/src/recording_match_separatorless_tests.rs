//! "Title Performer" uploads with no separator, whose complete roster is named
//! by the description. Data is from the Discogs album release 4523042.
use super::*;
use serde_json::json;

const TITLE: &str = "I Yust Go Nuts At Christmas";
const ARTIST: &str = "Stan Boreson And Doug Setterberg";
const ROSTER_LINE: &str = "Stan Boreson and Doug Setterberg";

fn request(title: &str, artist: &str) -> Track {
    Track {
        provider: "discogs".into(),
        title: title.into(),
        artist: artist.into(),
        album: Some("Stan And Doug Yust Go Nuts At Christmas".into()),
        duration_seconds: Some(182.0),
        ..Track::default()
    }
}

fn upload(caption: &str, duration: f64, lines: &[&str]) -> Candidate {
    Candidate {
        provider: "youtube".into(),
        id: "youtube:9SFdCowl75k".into(),
        url: "https://www.youtube.com/watch?v=9SFdCowl75k".into(),
        title: caption.into(),
        uploader: Some("deanage1969".into()),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({
            "provider":"youtube",
            "sourceMetadataOrigin":"ytDlpFullInfo",
            "resolvedProviderId":"9SFdCowl75k",
            "duration":duration,
            "youtubeDescriptionRosterLines":lines,
        })),
        ..Candidate::default()
    }
}

fn resolved(track: &Track, candidate: &Candidate) -> MatchAssessment {
    assess(track, candidate, MatchLevel::Flexible, MatchStage::Resolved)
}

fn refused(track: &Track, candidate: Candidate) {
    for stage in [MatchStage::Search, MatchStage::Resolved] {
        let a = assess(track, &candidate, MatchLevel::Flexible, stage);
        assert_ne!(a.action, MatchAction::Accept, "{}: {a:?}", candidate.title);
    }
}

fn caption(title: &str) -> String {
    format!("{title} Stan Boreson")
}

#[test]
fn appended_performer_with_full_roster_line_is_accepted() {
    for title in [TITLE, "The Christmas Party", "Christmas Medley"] {
        let a = resolved(
            &request(title, ARTIST),
            &upload(&caption(title), 184.0, &[ROSTER_LINE]),
        );
        assert_eq!(a.action, MatchAction::Accept, "{title}: {a:?}");
        assert_eq!(a.dimensions.title, Comparison::Agree, "{a:?}");
        assert_eq!(a.dimensions.artists, Comparison::Agree, "{a:?}");
    }
    // The other performer, and the complete roster.
    let track = request(TITLE, ARTIST);
    for text in [
        format!("{TITLE} Doug Setterberg"),
        format!("{TITLE} {ROSTER_LINE}"),
        format!("{TITLE} Stan Boreson (Official Audio)"),
    ] {
        let a = resolved(&track, &upload(&text, 184.0, &[ROSTER_LINE]));
        assert_eq!(a.action, MatchAction::Accept, "{text}: {a:?}");
    }
}

#[test]
fn another_performer_version_or_length_is_refused() {
    let track = request(TITLE, ARTIST);
    let lines = [ROSTER_LINE];
    refused(
        &track,
        upload(&format!("{TITLE} Yogi Yorgesson"), 195.0, &[]),
    );
    refused(
        &track,
        upload(&format!("{TITLE} Yogi Yorgesson"), 182.0, &lines),
    );
    for suffix in [
        " (Karaoke)",
        " Karaoke",
        " (Live)",
        " Live",
        " Cover",
        " Tribute",
        " (Instrumental)",
        " Remix",
    ] {
        refused(
            &track,
            upload(&format!("{}{suffix}", caption(TITLE)), 184.0, &lines),
        );
    }
    refused(
        &track,
        upload(
            &format!("{TITLE} Originally Performed By Stan Boreson"),
            184.0,
            &lines,
        ),
    );
    refused(
        &track,
        upload(&format!("Medley Of {}", caption(TITLE)), 184.0, &lines),
    );
    refused(&track, upload(&caption(TITLE), 202.0, &lines));
    let mut unknown = upload(&caption(TITLE), 184.0, &lines);
    unknown.duration_seconds = None;
    unknown.source_metadata.as_mut().unwrap()["duration"] = Value::Null;
    refused(&track, unknown);
    for (field, value) in [
        ("performanceVersion", json!("Live")),
        ("youtubeDescriptionNamesOtherPerformance", json!(true)),
        ("artist", json!("Yogi Yorgesson")),
        ("artists", json!(["Yogi Yorgesson"])),
        ("identityMetadataUncertain", json!(true)),
        ("resolvedProviderId", json!("abcdefghijk")),
    ] {
        let mut candidate = upload(&caption(TITLE), 184.0, &lines);
        candidate.source_metadata.as_mut().unwrap()[field] = value;
        refused(&track, candidate);
    }
}

#[test]
fn description_must_name_exactly_the_complete_roster_on_its_own_line() {
    let track = request(TITLE, ARTIST);
    for lines in [
        &[][..],
        &["Stan Boreson"],
        &["Doug Setterberg"],
        &["Stan Boreson, Doug Setterberg and Yogi Yorgesson"],
        &["Songs by Stan Boreson and Doug Setterberg"],
        &["Stan Boreson and Doug Setterberg sing for you"],
    ] {
        refused(&track, upload(&caption(TITLE), 184.0, lines));
    }
}

#[test]
fn ambiguous_splits_and_single_performers_are_refused() {
    for (title, artist, text) in [
        ("Christmas", ARTIST, "Christmas Stan Boreson"),
        (TITLE, "Stan And Doug", "I Yust Go Nuts At Christmas Stan"),
        (
            "A Visit From Stan Boreson",
            ARTIST,
            "A Visit From Stan Boreson",
        ),
        (
            "A Visit From Stan Boreson",
            ARTIST,
            "A Visit From Stan Boreson Stan Boreson",
        ),
        // A title that lost or gained words is not the requested title.
        (TITLE, ARTIST, "I Yust Go Nuts Stan Boreson"),
        // Three words are too few to stand without the closing bracket.
        (
            "Yingle Bells Again (Jingle Bells)",
            ARTIST,
            "Yingle Bells Again Stan Boreson",
        ),
    ] {
        let lines: &[&str] = if artist == ARTIST {
            &[ROSTER_LINE]
        } else {
            &["Stan and Doug"]
        };
        refused(&request(title, artist), upload(text, 184.0, lines));
    }
    let single = request(TITLE, "Stan Boreson");
    refused(&single, upload(&caption(TITLE), 184.0, &["Stan Boreson"]));
    let mut own = upload(&caption(TITLE), 184.0, &[]);
    own.uploader = Some("Stan Boreson".into());
    assert_eq!(resolved(&single, &own).action, MatchAction::Accept);
    own.source_metadata.as_mut().unwrap()["youtubeDescriptionNamesOtherPerformance"] = json!(true);
    refused(&single, own);
}

#[test]
fn another_rendition_is_known_without_a_roster_line() {
    use crate::youtube_recording_metadata::description_roster_evidence as evidence;
    for text in ["Instrumental version", "Cover", "My new remix\nEnjoy"] {
        assert_eq!(
            evidence(&json!({"description":text})),
            Some((vec![], true)),
            "{text}"
        );
    }
    assert_eq!(evidence(&json!({"description":"Recorded at home"})), None);
}

#[test]
fn a_search_row_is_only_an_inspection_lead() {
    let track = request(TITLE, ARTIST);
    let mut row = upload(&caption(TITLE), 184.0, &[ROSTER_LINE]);
    row.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] = json!("ytDlpCandidateMetadata");
    refused(&track, row.clone());
    assert!(youtube_title_performer_inspection_hint(&track, &row));
    row.duration_seconds = Some(170.0);
    assert!(!youtube_title_performer_inspection_hint(&track, &row));
}

#[test]
fn bracketed_titles_with_catalog_credits_are_accepted() {
    let credit = |name: &str, role: &str, join: &str| json!({"artist":{"id":name,"provider":"discogs"},"creditedAs":name,"joinPhrase":join,"name":name,"role":role});
    for (title, seconds, performer, uploaded) in [
        (
            "All I Want For Christmas (Is My Upper Plate)",
            114.0,
            "Stan Boreson",
            114.0,
        ),
        ("Christmas Goose (Snowbird)", 126.0, ROSTER_LINE, 126.0),
    ] {
        let mut track = request(title, ARTIST);
        track.duration_seconds = Some(seconds);
        track.release_date = Some("1970".into());
        track.provenance = json!({"catalogProvider":"discogs","artistCredits":[
            credit("Stan Boreson", "Artist", " And "),
            credit("Doug Setterberg", "Artist", ""),
            credit("Donald Yetter Gardner", "Written-By", ""),
        ]});
        let candidate = upload(&format!("{title} {performer}"), uploaded, &[ROSTER_LINE]);
        assert!(
            youtube_title_performer_inspection_hint(&track, &candidate),
            "{title}"
        );
        let a = resolved(&track, &candidate);
        assert_eq!(a.action, MatchAction::Accept, "{title}: {a:?}");
        // Separate catalog credits do not loosen the description's proof.
        for line in ["Stan Boreson", "Stan Boreson and Yogi Yorgesson"] {
            refused(
                &track,
                upload(&format!("{title} {performer}"), uploaded, &[line]),
            );
        }
    }
}

#[test]
fn a_caption_may_omit_only_a_tune_gloss() {
    for (title, seconds, text, uploaded) in [(
        "Uncle Sven Is Coming To Town (Santa Claus Is Coming To Town)",
        154.0,
        "Uncle Sven is Coming to Town Stan Boreson",
        155.0,
    )] {
        let mut track = request(title, ARTIST);
        track.duration_seconds = Some(seconds);
        track.provenance = json!({"catalogProvider":"discogs","artistCredits":[
            {"creditedAs":"Stan Boreson","joinPhrase":" And ","name":"Stan Boreson","role":"Artist"},
            {"creditedAs":"Doug Setterberg","joinPhrase":"","name":"Doug Setterberg","role":"Artist"},
        ]});
        let a = resolved(&track, &upload(text, uploaded, &[ROSTER_LINE]));
        assert_eq!(a.action, MatchAction::Accept, "{title}: {a:?}");
        for line in ["Stan Boreson", "Stan Boreson and Yogi Yorgesson"] {
            refused(&track, upload(text, uploaded, &[line]));
        }
        refused(&track, upload(text, uploaded, &[]));
        refused(&track, upload(text, uploaded + 12.0, &[ROSTER_LINE]));
        // The full roster does not make another song's title this one.
        refused(
            &track,
            upload(
                "Santa Claus Is Coming To Town Stan Boreson",
                uploaded,
                &[ROSTER_LINE],
            ),
        );
    }
    // Any other bracket may tell two recordings apart.
    for bracket in [
        "Live",
        "Take 3",
        "Part 2",
        "Reprise",
        "Swedish",
        "Rehearsal",
        "Original Demo",
        "1973",
        "Santa Claus Is Coming To Town 2",
        "Is Coming To Town",
        "Let It Snow",
    ] {
        let mut track = request(&format!("Uncle Sven Is Coming To Town ({bracket})"), ARTIST);
        track.duration_seconds = Some(154.0);
        refused(
            &track,
            upload(
                "Uncle Sven is Coming to Town Stan Boreson",
                155.0,
                &[ROSTER_LINE],
            ),
        );
    }
}

#[test]
fn a_title_alone_is_no_performer_evidence() {
    // A description can name the original performers of a cover.
    let title = "I Was Santa Claus At The Schoolhouse (For The PTA)";
    for (title, artist, line) in [
        (title, ARTIST, ROSTER_LINE),
        (
            "The Sound Of Silence",
            "Simon & Garfunkel",
            "Simon & Garfunkel",
        ),
    ] {
        refused(&request(title, artist), upload(title, 183.0, &[line]));
    }
}

#[test]
fn only_the_proven_roster_is_handed_over() {
    let row = |name: &str, role: &str| json!({"creditedAs":name,"name":name,"role":role});
    let mut track = request(TITLE, ARTIST);
    track.provenance = json!({"catalogProvider":"discogs","artistCredits":[
        row("Stan Boreson", "Artist"), row("Doug Setterberg", "Artist"),
        row("Yogi Yorgesson", "Artist"), row("A Writer", "Written-By"),
    ]});
    let candidate = upload(&caption(TITLE), 184.0, &[ROSTER_LINE]);
    let meta = candidate.source_metadata.clone().unwrap();
    let read = separatorless_provider_caption(&track, &candidate, &meta, false).unwrap();
    assert_eq!(read.artist, ARTIST);
}

#[test]
fn a_fully_credited_upload_may_run_a_little_longer_in_flexible_only() {
    let track = request(TITLE, ARTIST);
    let at = |seconds: f64, lines: &[&str]| upload(&caption(TITLE), seconds, lines);
    let check = |candidate: &Candidate, level, options: &FlexibleMatchingOptions| {
        assess_with_options(&track, candidate, level, MatchStage::Resolved, options).action
    };
    let mut options = FlexibleMatchingOptions::default();
    let flexible = MatchLevel::Flexible;
    assert_eq!(
        check(&at(190.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    for (candidate, level) in [
        (at(190.5, &[ROSTER_LINE]), flexible),
        (at(174.0, &[ROSTER_LINE]), flexible),
        (at(190.0, &["Stan Boreson"]), flexible),
        (at(190.0, &[]), flexible),
        (at(190.0, &[ROSTER_LINE]), MatchLevel::Balanced),
        (at(190.0, &[ROSTER_LINE]), MatchLevel::Exact),
    ] {
        assert_ne!(
            check(&candidate, level, &options),
            MatchAction::Accept,
            "{candidate:?}"
        );
    }
    // The user's own limit applies when it is larger, and never narrows this.
    options.allow_different_lengths = true;
    options.max_longer_by_seconds = 12;
    assert_eq!(
        check(&at(194.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    assert_ne!(
        check(&at(195.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    options.max_longer_by_seconds = 60;
    assert_eq!(
        check(&at(240.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    assert_ne!(
        check(&at(243.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    options.max_longer_by_seconds = 0;
    assert_eq!(
        check(&at(190.0, &[ROSTER_LINE]), flexible, &options),
        MatchAction::Accept
    );
    // A caption with a separator keeps its ordinary reading and tolerance.
    let ampersand = request(TITLE, "Stan Boreson & Doug Setterberg");
    let spaced = upload(
        &format!("{TITLE}  Stan Boreson & Doug Setterberg"),
        195.0,
        &[ROSTER_LINE],
    );
    assert_eq!(resolved(&ampersand, &spaced).action, MatchAction::Accept);
    // A search row in range is marked, so the source gets opened and checked.
    let mut row = at(190.0, &[]);
    row.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] = json!("ytDlpCandidateMetadata");
    let marked = |level| {
        assess(&track, &row, level, MatchStage::Search)
            .reasons
            .contains(&MatchReason::RuntimeVarianceAccepted)
    };
    assert!(marked(flexible));
    assert!(!marked(MatchLevel::Balanced));
}
