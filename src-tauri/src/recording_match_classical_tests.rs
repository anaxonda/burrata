use super::*;
use serde_json::json;

const SUITE: &str = "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude";

fn request(title: &str, artist: &str, duration: f64) -> Track {
    Track {
        title: title.into(),
        artist: artist.into(),
        duration_seconds: Some(duration),
        ..Track::default()
    }
}

fn youtube(title: &str, artists: &[&str], duration: f64) -> Candidate {
    Candidate {
        id: "youtube:kNDy_CngesU".into(),
        provider: "youtube".into(),
        url: "https://www.youtube.com/watch?v=kNDy_CngesU".into(),
        title: title.into(),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({
            "provider": "youtube",
            "track": title,
            "artists": artists,
            "artistCount": artists.len(),
            "duration": duration,
        })),
        ..Candidate::default()
    }
}

#[test]
fn catalogue_implied_composer_is_not_required_as_a_performer() {
    let track = request(SUITE, "Johann Sebastian Bach, Yo-Yo Ma", 140.0);
    let assessment = assess(
        &track,
        &youtube(SUITE, &["Yo-Yo Ma"], 140.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");

    // The composer also appears on the candidate: still only performers count.
    let assessment = assess(
        &track,
        &youtube(SUITE, &["Johann Sebastian Bach", "Yo-Yo Ma"], 140.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");
}

#[test]
fn catalogue_composer_removal_still_rejects_other_performers() {
    let track = request(SUITE, "Johann Sebastian Bach, Yo-Yo Ma", 140.0);
    for performers in [&["Mischa Maisky"][..], &["J.S. Bach", "Mischa Maisky"][..]] {
        let assessment = assess(
            &track,
            &youtube(SUITE, performers, 140.0),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(assessment.dimensions.artists, Comparison::Conflict, "{assessment:?}");
        assert_ne!(assessment.action, MatchAction::Accept);
    }
}

#[test]
fn composer_only_request_does_not_match_arbitrary_performers() {
    let track = request(SUITE, "Johann Sebastian Bach", 140.0);
    let assessment = assess(
        &track,
        &youtube(SUITE, &["Yo-Yo Ma"], 140.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");
    assert_ne!(assessment.action, MatchAction::Accept);
}

#[test]
fn composer_prefixed_catalogue_caption_agrees_with_the_requested_title() {
    // Captured Spotify request and YouTube Music Topic upload (Pollini).
    let requested = "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
    let track = request(requested, "Johann Sebastian Bach, Maurizio Pollini", 112.226);
    let observed =
        "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
    let assessment = assess(
        &track,
        &youtube(observed, &["Maurizio Pollini"], 113.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));
    assert_eq!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");

    let fugue = "J.S. Bach: The Well-Tempered Clavier, Book 1: Fugue No. 1 in C Major, BWV 846/2";
    let assessment = assess(
        &track,
        &youtube(fugue, &["Maurizio Pollini"], 113.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    assert_ne!(assessment.action, MatchAction::Accept);
}

#[test]
fn german_numbered_movement_caption_agrees_with_english_caption() {
    let track = request(
        "Symphony No. 41 in C Major, K. 551 \"Jupiter\": IV. Molto allegro",
        "Wolfgang Amadeus Mozart, Wiener Philharmoniker, Leonard Bernstein",
        700.0,
    );
    let observed = "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro";
    let assessment = assess(
        &track,
        &youtube(observed, &["Wiener Philharmoniker", "Leonard Bernstein"], 700.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    let other_movement = "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 3. Menuetto. Allegretto";
    let assessment = assess(
        &track,
        &youtube(other_movement, &["Wiener Philharmoniker", "Leonard Bernstein"], 700.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
}

fn topic_upload(id: &str, title: &str, uploader: &str, duration: f64) -> Candidate {
    Candidate {
        id: format!("youtube:{id}"),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: title.into(),
        uploader: Some(uploader.into()),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({
            "catalogTitle": title,
            "track": title,
            "duration": duration,
            "extractor": true,
            "resolvedProviderId": id,
            "sourceMetadataOrigin": "ytDlpCandidateMetadata",
        })),
        ..Candidate::default()
    }
}

#[test]
fn retest_topic_uploads_of_the_requested_recordings_agree_on_title_and_performer() {
    // Pollini: youtube:kNDy_CngesU (Maurizio Pollini - Topic), 113 s vs 112.2 s.
    let track = request(
        "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
        "Johann Sebastian Bach, Maurizio Pollini",
        112.226,
    );
    let candidate = topic_upload(
        "kNDy_CngesU",
        "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1",
        "Maurizio Pollini - Topic",
        113.0,
    );
    let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
    assert_eq!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    assert_eq!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");
    assert_eq!(assessment.dimensions.runtime, Comparison::Agree, "{assessment:?}");
    let other_channel = Candidate {
        uploader: Some("Lang Lang - Topic".into()),
        ..candidate.clone()
    };
    let assessment = assess(&track, &other_channel, MatchLevel::Balanced, MatchStage::Search);
    assert_ne!(assessment.dimensions.artists, Comparison::Agree, "{assessment:?}");

    // Britten: youtube:0tqsTnM5jBA (English Chamber Orchestra - Topic), 637 s vs 636.4 s.
    let track = request(
        "Brandenburg Concerto No. 5 in D, BWV 1050: 1. Allegro",
        "Johann Sebastian Bach, English Chamber Orchestra, Benjamin Britten",
        636.426,
    );
    for id in ["0tqsTnM5jBA", "WPn0W_0wUfk"] {
        let candidate = topic_upload(
            id,
            "J.S. Bach: Brandenburg Concerto No. 5 in D, BWV 1050: 1. Allegro",
            "English Chamber Orchestra - Topic",
            637.0,
        );
        let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
        assert_eq!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
        assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));
        assert_ne!(assessment.dimensions.artists, Comparison::Conflict, "{assessment:?}");
    }
    for wrong in [
        "J.S. Bach: Brandenburg Concerto No. 5 in D, BWV 1050: 3. Allegro",
        "J.S. Bach: Brandenburg Concerto No. 5 in D Major, BWV 1050a: 1. Allegro",
        "J.S. Bach: Brandenburg Concerto No. 5 in D major, BWV 1050 - 1. Allegro (Synthesized)",
    ] {
        let candidate = topic_upload("0tqsTnM5jBA", wrong, "English Chamber Orchestra - Topic", 637.0);
        let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
        assert_ne!(assessment.dimensions.title, Comparison::Agree, "{wrong}: {assessment:?}");
        assert_ne!(assessment.action, MatchAction::Accept, "{wrong}");
    }
}

#[test]
fn retest_arranger_upload_satisfies_the_requested_arrangement() {
    // Ottensamer: youtube:CXmmi1cE3Uw uploaded by Andreas Ottensamer, 61 s vs 60.2 s.
    let track = request(
        "Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 'The Joyous Peasant' (Arr. Ottensamer for Clarinet & Strings)",
        "Felix Mendelssohn, Andreas Ottensamer, Schumann Quartett, Gunars Upatnieks",
        60.2,
    );
    let observed = "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 \"The Joyous Peasant\"...";
    let candidate = topic_upload("CXmmi1cE3Uw", observed, "Andreas Ottensamer", 61.0);
    let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
    assert_eq!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));

    let other_uploader = Candidate {
        uploader: Some("Daniel Barenboim".into()),
        ..candidate.clone()
    };
    let assessment = assess(&track, &other_uploader, MatchLevel::Balanced, MatchStage::Search);
    assert_ne!(assessment.dimensions.title, Comparison::Agree, "{assessment:?}");
    for wrong in [
        "Mendelssohn: Lieder ohne Worte VIII, Op. 102: IV. Andante (Arr. Ottensamer for Clarinet & Strings)",
        "Mendelssohn: Lieder ohne Worte VIII, Op. 102: V. Allegro vivace, MWV U194 (Arr. Smith for Piano Trio)",
    ] {
        let candidate = topic_upload("CXmmi1cE3Uw", wrong, "Andreas Ottensamer", 61.0);
        let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
        assert_ne!(assessment.dimensions.title, Comparison::Agree, "{wrong}: {assessment:?}");
    }
}

#[test]
fn cross_composer_requests_agree_with_composer_prefixed_uploads() {
    // (requested title, Spotify-style credits, observed caption, observed artists, title agrees)
    let table: &[(&str, &str, &str, &[&str], bool)] = &[
        ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "Ludwig van Beethoven, Wiener Philharmoniker, Carlos Kleiber",
            "Beethoven: Symphony No. 5 in C Minor, Op. 67 - I. Allegro con brio", &["Wiener Philharmoniker", "Carlos Kleiber"], true),
        ("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio", "Ludwig van Beethoven, Wiener Philharmoniker, Carlos Kleiber",
            "Beethoven: Symphony No. 5 in C Minor, Op. 67: II. Andante con moto", &["Wiener Philharmoniker", "Carlos Kleiber"], false),
        ("The Planets, Op. 32: IV. Jupiter, the Bringer of Jollity", "Gustav Holst, The London Symphony Orchestra, André Previn",
            "Holst: The Planets, Op. 32 - 4. Jupiter, the Bringer of Jollity", &["London Symphony Orchestra", "André Previn"], true),
        ("Clair de lune", "Claude Debussy, Isao Tomita", "Debussy: Clair de lune", &["Isao Tomita"], true),
        ("Nocturne in E-Flat Major, Op. 9 No. 2", "Frédéric Chopin, Arthur Rubinstein",
            "Chopin: Nocturne in E-Flat Major, Op. 9 No. 2", &["Arthur Rubinstein"], true),
        ("Nocturne in E-Flat Major, Op. 9 No. 2", "Frédéric Chopin, Arthur Rubinstein",
            "Chopin: Nocturne in B Major, Op. 9 No. 3", &["Arthur Rubinstein"], false),
        ("The Four Seasons, Violin Concerto No. 1 in E Major, RV 269 \"Spring\": I. Allegro", "Antonio Vivaldi, Itzhak Perlman",
            "Vivaldi: Le quattro stagioni, Concerto No. 1 in Mi maggiore, RV 269 \"La primavera\": I. Allegro", &["Itzhak Perlman"], true),
        ("Violin Concerto in E Minor, Op. 64: I. Allegro molto appassionato", "Felix Mendelssohn, Hilary Hahn",
            "Mendelssohn: Violin Concerto in E Minor, Op. 64, MWV O14: I. Allegro molto appassionato", &["Hilary Hahn"], true),
        ("The Rite of Spring: Part I: The Adoration of the Earth: Introduction", "Igor Stravinsky, Columbia Symphony Orchestra",
            "Stravinsky: The Rite of Spring: Part I: The Adoration of the Earth: Introduction", &["Columbia Symphony Orchestra"], true),
        ("The Nutcracker, Op. 71: No. 14c Pas de deux: Variation II (Dance of the Sugar-Plum Fairy)", "Pyotr Ilyich Tchaikovsky, Berliner Philharmoniker",
            "Tchaikovsky: The Nutcracker, Op. 71: No. 13 Waltz of the Flowers", &["Berliner Philharmoniker"], false),
    ];
    for (title, artist, observed, artists, agrees) in table {
        let track = request(title, artist, 300.0);
        let assessment = assess(
            &track,
            &youtube(observed, artists, 300.0),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        if *agrees {
            assert_eq!(assessment.dimensions.title, Comparison::Agree, "{observed}: {assessment:?}");
            assert_ne!(assessment.dimensions.artists, Comparison::Conflict, "{observed}: {assessment:?}");
        } else {
            assert_ne!(assessment.dimensions.title, Comparison::Agree, "{observed}: {assessment:?}");
            assert_ne!(assessment.action, MatchAction::Accept, "{observed}");
        }
    }
}
