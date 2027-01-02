use super::*;
use crate::recording_match::{self, MatchLevel, MatchStage};
use serde_json::{json, Value};

fn found(track: &Track, candidate: &Candidate, level: MatchLevel) -> Option<OtherVersion> {
    let assessment = recording_match::assess(track, candidate, level, MatchStage::Resolved);
    other_version(track, candidate, &assessment)
}

fn song(title: &str, seconds: f64) -> (Track, Candidate) {
    let track = Track {
        id: "spotify:wanted".into(),
        provider: "spotify".into(),
        title: "Love Story".into(),
        artist: "Taylor Swift".into(),
        duration_seconds: Some(235.),
        ..Track::default()
    };
    let candidate = Candidate {
        id: "youtube:abcdefghijk".into(),
        provider: "youtube".into(),
        url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
        title: title.into(),
        uploader: Some("Taylor Swift - Topic".into()),
        duration_seconds: Some(seconds),
        source_metadata: Some(json!({
            "provider":"youtube","sourceMetadataOrigin":"ytDlpFullInfo",
            "resolvedProviderId":"abcdefghijk","track":title,"duration":seconds,
            "artists":["Taylor Swift"],"artistCount":1,
        })),
        ..Candidate::default()
    };
    (track, candidate)
}

#[test]
fn another_performance_of_the_same_song_may_stand_in_and_other_content_may_not() {
    for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
        for (title, seconds, live) in [
            ("Love Story (Live)", 270., true),
            ("Love Story (Taylor's Version)", 236., false),
        ] {
            let (track, candidate) = song(title, seconds);
            assert_eq!(
                found(&track, &candidate, level),
                Some(OtherVersion { live }),
                "{title} {level:?}"
            );
        }
        for (title, seconds) in [
            // The requested recording, and a remaster of it, are the exact
            // search's business.
            ("Love Story", 235.),
            ("Love Story (Remastered)", 235.),
            ("Love Story (Karaoke Version)", 235.),
            ("Love Story (Instrumental)", 235.),
            ("Love Story (Remix)", 235.),
            ("Love Story (Radio Edit)", 215.),
            ("Love Story (Cover)", 235.),
            ("Love Story (Live) excerpt", 235.),
            ("Love Story / You Belong With Me Medley (Live)", 300.),
            ("Love Story (Live)", 90.),
            ("Love Story (Sped Up)", 200.),
        ] {
            let (track, candidate) = song(title, seconds);
            assert_eq!(found(&track, &candidate, level), None, "{title} {level:?}");
        }
        let (track, mut cover) = song("Love Story (Live)", 240.);
        cover.uploader = Some("Somebody Else".into());
        let meta = cover.source_metadata.as_mut().unwrap();
        meta["artists"] = json!(["Somebody Else"]);
        assert_eq!(found(&track, &cover, level), None);
    }
}

/// The judged song cases: what plays as "another version" after the exact
/// search found nothing. Covers, other songs, mixes and instrumentals never do.
#[test]
fn judged_song_cases_never_stand_in_with_other_content() {
    let corpus: Value = serde_json::from_str(include_str!(
        "../../../docs/fixtures/matching-corpus/corpus-v1.json"
    ))
    .unwrap();
    fn overlay<T: serde::de::DeserializeOwned + serde::Serialize + Default>(value: &Value) -> T {
        let mut merged = serde_json::to_value(T::default()).unwrap();
        let target = merged.as_object_mut().unwrap();
        for (key, field) in value.as_object().unwrap() {
            target.insert(key.clone(), field.clone());
        }
        serde_json::from_value(merged).unwrap()
    }
    let mut counts = std::collections::BTreeMap::<(String, String), [usize; 3]>::new();
    let mut wrong = Vec::new();
    for case in corpus["cases"].as_array().unwrap() {
        let track = overlay::<Track>(&case["request"]);
        let candidate = overlay::<Candidate>(&case["candidate"]);
        let truth = case["groundTruth"].as_str().unwrap();
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let accepted = recording_match::assess(&track, &candidate, level, MatchStage::Resolved)
                .action
                == MatchAction::Accept;
            let stands_in = found(&track, &candidate, level).is_some();
            let row = counts
                .entry((format!("{level:?}"), truth.to_owned()))
                .or_default();
            row[0] += 1;
            row[1] += usize::from(accepted);
            row[2] += usize::from(stands_in);
            if stands_in {
                println!(
                    "stands in {level:?} {truth} {}: {}",
                    case["id"], candidate.title
                );
                if !matches!(
                    truth,
                    "livePerformance" | "sameRecording" | "notTheRecording"
                ) {
                    wrong.push(case["id"].to_string());
                }
            }
        }
    }
    for ((level, truth), [cases, accepted, stands_in]) in counts {
        println!("{level} {truth}: {cases} cases, accepted {accepted}, other version {stands_in}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_guest_learns_only_that_another_version_plays_and_what_differs() {
    let matching = json!({
        "level":"exact",
        "assessment":{"relationship":"alternative","action":"accept"},
        "requestedRecording":{"title":"Host's own title"},
        "resolvedRecording":{"title":"Upload title","sourceId":"youtube:abcdefghijk"},
        "otherVersion":{"live":false,"releasedYear":"1978"},
    });
    let notice = guest_notice(&matching).unwrap();
    assert_eq!(
        notice["otherVersion"],
        json!({"live":false,"releasedYear":"1978"})
    );
    assert_eq!(notice["resolvedRecording"], json!({"title":"Upload title"}));
    assert!(notice.get("requestedRecording").is_none());
    assert_eq!(guest_notice(&json!({"assessment":{}})), None);
}
