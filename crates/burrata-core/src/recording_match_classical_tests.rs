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
    assert_eq!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );

    // The composer also appears on the candidate: still only performers count.
    let assessment = assess(
        &track,
        &youtube(SUITE, &["Johann Sebastian Bach", "Yo-Yo Ma"], 140.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );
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
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Conflict,
            "{assessment:?}"
        );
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
    assert_ne!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );
    assert_ne!(assessment.action, MatchAction::Accept);
}

#[test]
fn composer_prefixed_catalogue_caption_agrees_with_the_requested_title() {
    // Captured Spotify request and YouTube Music Topic upload (Pollini).
    let requested = "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
    let track = request(
        requested,
        "Johann Sebastian Bach, Maurizio Pollini",
        112.226,
    );
    let observed =
        "J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1";
    let assessment = assess(
        &track,
        &youtube(observed, &["Maurizio Pollini"], 113.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
    assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));
    assert_eq!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );

    let fugue = "J.S. Bach: The Well-Tempered Clavier, Book 1: Fugue No. 1 in C Major, BWV 846/2";
    let assessment = assess(
        &track,
        &youtube(fugue, &["Maurizio Pollini"], 113.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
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
        &youtube(
            observed,
            &["Wiener Philharmoniker", "Leonard Bernstein"],
            700.0,
        ),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
    let other_movement = "Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 3. Menuetto. Allegretto";
    let assessment = assess(
        &track,
        &youtube(
            other_movement,
            &["Wiener Philharmoniker", "Leonard Bernstein"],
            700.0,
        ),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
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
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
    assert_eq!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );
    assert_eq!(
        assessment.dimensions.runtime,
        Comparison::Agree,
        "{assessment:?}"
    );
    let other_channel = Candidate {
        uploader: Some("Lang Lang - Topic".into()),
        ..candidate.clone()
    };
    let assessment = assess(
        &track,
        &other_channel,
        MatchLevel::Balanced,
        MatchStage::Search,
    );
    assert_ne!(
        assessment.dimensions.artists,
        Comparison::Agree,
        "{assessment:?}"
    );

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
        assert_eq!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{assessment:?}"
        );
        assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));
        assert_ne!(
            assessment.dimensions.artists,
            Comparison::Conflict,
            "{assessment:?}"
        );
    }
    for wrong in [
        "J.S. Bach: Brandenburg Concerto No. 5 in D, BWV 1050: 3. Allegro",
        "J.S. Bach: Brandenburg Concerto No. 5 in D Major, BWV 1050a: 1. Allegro",
        "J.S. Bach: Brandenburg Concerto No. 5 in D major, BWV 1050 - 1. Allegro (Synthesized)",
    ] {
        let candidate = topic_upload(
            "0tqsTnM5jBA",
            wrong,
            "English Chamber Orchestra - Topic",
            637.0,
        );
        let assessment = assess(&track, &candidate, MatchLevel::Balanced, MatchStage::Search);
        assert_ne!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{wrong}: {assessment:?}"
        );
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
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
    assert!(!assessment.reasons.contains(&MatchReason::TitleConflict));

    let other_uploader = Candidate {
        uploader: Some("Daniel Barenboim".into()),
        ..candidate.clone()
    };
    let assessment = assess(
        &track,
        &other_uploader,
        MatchLevel::Balanced,
        MatchStage::Search,
    );
    assert_ne!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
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
            assert_eq!(
                assessment.dimensions.title,
                Comparison::Agree,
                "{observed}: {assessment:?}"
            );
            assert_ne!(
                assessment.dimensions.artists,
                Comparison::Conflict,
                "{observed}: {assessment:?}"
            );
        } else {
            assert_ne!(
                assessment.dimensions.title,
                Comparison::Agree,
                "{observed}: {assessment:?}"
            );
            assert_ne!(assessment.action, MatchAction::Accept, "{observed}");
        }
    }
}

fn musicbrainz_request(
    id: &str,
    title: &str,
    credits: &[&str],
    join: &str,
    duration: f64,
) -> Track {
    Track {
        id: format!("musicbrainz:{id}"),
        provider: "musicbrainz".into(),
        provider_id: id.into(),
        title: title.into(),
        artist: credits.join(join),
        duration_seconds: Some(duration),
        provenance: json!({
            "catalog": {
                "artistCredit": credits,
                "artists": credits.iter().enumerate().map(|(index, name)| json!({
                    "canonicalName": name,
                    "id": format!("00000000-0000-4000-8000-00000000000{index}"),
                    "joinPhrase": (index + 1 < credits.len()).then_some(join),
                    "name": name,
                    "provider": "musicbrainz",
                    "role": "artist credit",
                })).collect::<Vec<_>>(),
                "provider": "musicbrainz",
                "recordingId": id,
                "verified": true,
            },
            "manualFields": {},
        }),
        ..Track::default()
    }
}

/// yt-dlp full-info metadata of a "Provided to YouTube" upload.
fn extracted(
    id: &str,
    title: &str,
    channel: &str,
    artists: &[&str],
    album: &str,
    duration: f64,
) -> Candidate {
    Candidate {
        id: format!("youtube:{id}"),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: title.into(),
        uploader: Some(channel.into()),
        duration_seconds: Some(duration),
        source_metadata: Some(json!({
            "provider": "youtube",
            "track": title,
            "artist": artists.join(", "),
            "artists": artists,
            "artistCount": artists.len(),
            "album": album,
            "channel": channel,
            "duration": duration,
            "extractor": true,
            "resolvedProviderId": id,
            "sourceMetadataOrigin": "ytDlpFullInfo",
        })),
        ..Candidate::default()
    }
}

#[test]
fn musicbrainz_classical_requests_verify_their_provided_to_youtube_uploads() {
    // Live failures: each request was rejected with recording_identity_mismatch
    // because every search caption was a title conflict.
    let cases = [
        (
            musicbrainz_request(
                "65129a91-3272-4a8c-b995-9c55989bd86d",
                "Debussy: Clair de Lune",
                &["Earl Wild"],
                " & ",
                272.0,
            ),
            topic_upload(
                "HWtNGOkK6i0",
                "Clair de Lune (From Suite Bergamasque)",
                "Earl Wild",
                272.0,
            ),
            extracted(
                "HWtNGOkK6i0",
                "Clair de Lune (From Suite Bergamasque)",
                "Earl Wild",
                &["Earl Wild", "Claude Debussy"],
                "Reader's Digest Music: Earl Wild: Piano Classics",
                272.0,
            ),
        ),
        (
            musicbrainz_request(
                "cb259f84-7653-4a58-9164-5cec748d93db",
                "Mozart: Eine Kleine Nachtmusik (I)",
                &["Academy of St Martin in the Fields", "Sir Neville Marriner"],
                " & ",
                352.0,
            ),
            topic_upload(
                "F8XjdrWCDSQ",
                "Mozart: Eine kleine Nachtmusik, K. 525: I. Allegro",
                "Academy of St Martin in the Fields",
                354.0,
            ),
            extracted(
                "F8XjdrWCDSQ",
                "Mozart: Eine kleine Nachtmusik, K. 525: I. Allegro",
                "Academy of St Martin in the Fields",
                &[
                    "Academy of St Martin in the Fields",
                    "Sir Neville Marriner",
                    "Wolfgang Amadeus Mozart",
                ],
                "Essential Mozart",
                353.0,
            ),
        ),
        (
            musicbrainz_request(
                "1725400b-a337-44f9-a65b-730c403f9f4c",
                "Handel: Messiah: Hallelujah",
                &["John Butt", "Dunedin Consort"],
                ": ",
                238.36,
            ),
            topic_upload(
                "mRgDFQ5MuyE",
                "Messiah, Pt. 2: 45. Chorus \"Hallelujah\"",
                "Dunedin Consort - Topic",
                243.0,
            ),
            extracted(
                "mRgDFQ5MuyE",
                "Messiah, Pt. 2: 45. Chorus \"Hallelujah\"",
                "Dunedin Consort - Topic",
                &["Dunedin Consort", "John Butt"],
                "Handel: Messiah",
                243.0,
            ),
        ),
    ];
    for (track, search, resolved) in cases {
        let assessment = assess(&track, &search, MatchLevel::Balanced, MatchStage::Search);
        assert_eq!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{}: {assessment:?}",
            track.title
        );
        assert!(
            !assessment.reasons.contains(&MatchReason::TitleConflict),
            "{}",
            track.title
        );
        assert_ne!(
            assessment.action,
            MatchAction::Reject,
            "{}: {assessment:?}",
            track.title
        );
        let assessment = assess(
            &track,
            &resolved,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{}: {assessment:?}",
            track.title
        );
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Agree,
            "{}: {assessment:?}",
            track.title
        );
        assert_eq!(
            assessment.action,
            MatchAction::Accept,
            "{}: {assessment:?}",
            track.title
        );
    }
}

#[test]
fn musicbrainz_classical_requests_still_reject_other_pieces_and_movements() {
    let debussy = musicbrainz_request(
        "65129a91-3272-4a8c-b995-9c55989bd86d",
        "Debussy: Clair de Lune",
        &["Earl Wild"],
        " & ",
        272.0,
    );
    let mozart = musicbrainz_request(
        "cb259f84-7653-4a58-9164-5cec748d93db",
        "Mozart: Eine Kleine Nachtmusik (I)",
        &["Academy of St Martin in the Fields", "Sir Neville Marriner"],
        " & ",
        352.0,
    );
    let handel = musicbrainz_request(
        "1725400b-a337-44f9-a65b-730c403f9f4c",
        "Handel: Messiah: Hallelujah",
        &["John Butt", "Dunedin Consort"],
        ": ",
        238.36,
    );
    for (track, wrong, uploader) in [
        (&debussy, "Passepied (From Suite Bergamasque)", "Earl Wild"),
        (
            &mozart,
            "Mozart: Eine kleine Nachtmusik, K. 525: II. Romance. Andante",
            "Academy of St Martin in the Fields",
        ),
        (
            &mozart,
            "Mozart: Eine kleine Nachtmusik, K. 525: IV. Rondo. Allegro",
            "Academy of St Martin in the Fields",
        ),
        (
            &mozart,
            "Mozart: Divertimento in D, K. 136: I. Allegro",
            "Academy of St Martin in the Fields",
        ),
        (
            &handel,
            "Messiah, Pt. 2: 41. Soli and Chorus \"How Beautiful Are the Feet\"",
            "Dunedin Consort - Topic",
        ),
        (
            &handel,
            "Messiah, Pt. 1: 2. Recit \"Comfort Ye\"",
            "Dunedin Consort - Topic",
        ),
    ] {
        let candidate = topic_upload(
            "HWtNGOkK6i0",
            wrong,
            uploader,
            track.duration_seconds.unwrap(),
        );
        let assessment = assess(track, &candidate, MatchLevel::Balanced, MatchStage::Search);
        assert_ne!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{wrong}: {assessment:?}"
        );
        assert_ne!(assessment.action, MatchAction::Accept, "{wrong}");
    }
}

#[test]
fn pop_titles_do_not_use_classical_caption_equivalence() {
    // (request title, artist, observed caption) — each observed caption is
    // a different song whose canonical classical tokens equal the request's.
    for (title, artist, caption) in [
        ("In My Life", "The Beatles", "The Beatles - My Life"),
        ("One", "Daft Punk", "Daft Punk - One More Time"),
        ("2 Become 1", "Spice Girls", "Spice Girls - Two Become One"),
        ("Love and Theft", "Bob Dylan", "Bob Dylan - Love Theft"),
    ] {
        let track = request(title, artist, 200.0);
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                let assessment = assess(&track, &youtube(caption, &[artist], 200.0), level, stage);
                assert_ne!(
                    assessment.dimensions.title,
                    Comparison::Agree,
                    "{title} / {caption}: {assessment:?}"
                );
                assert_eq!(
                    assessment.action,
                    MatchAction::Reject,
                    "{title} / {caption} {level:?} {stage:?}"
                );
            }
        }
    }
}

#[test]
fn classical_plain_captions_still_match_with_a_credited_composer() {
    let track = request("Clair de lune", "Claude Debussy, Isao Tomita", 300.0);
    let assessment = assess(
        &track,
        &youtube("Debussy: Clair de lune", &["Isao Tomita"], 300.0),
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_eq!(
        assessment.dimensions.title,
        Comparison::Agree,
        "{assessment:?}"
    );
}

const RACH: &str = "Piano Concerto No. 2 in C Minor, Op. 18: II. Adagio sostenuto";
const RACH_ALBUM: &str = "Rachmaninoff: Piano Concerto No. 2, Cello Sonata";
const RACH_CREDITS: &str =
    "Sergei Rachmaninoff, Anna Fedorova, Nordwestdeutsche Philharmonie, Laércio Diniz";

fn rachmaninoff_request() -> Track {
    Track {
        provider: "spotify".into(),
        album: Some(RACH_ALBUM.into()),
        ..request(RACH, RACH_CREDITS, 728.8)
    }
}

fn rachmaninoff_upload(id: &str, channel: &str, artist: &str, album: &str) -> Candidate {
    extracted(id, RACH, channel, &[artist], album, 729.0)
}

#[test]
fn rachmaninoff_topic_upload_agrees_with_any_credited_performer() {
    let track = rachmaninoff_request();
    for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
        let fedorova = rachmaninoff_upload(
            "b4IL0wk_7dc",
            "Anna Fedorova - Topic",
            "Anna Fedorova",
            RACH_ALBUM,
        );
        let assessment = assess(&track, &fedorova, level, MatchStage::Resolved);
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Agree,
            "{assessment:?}"
        );
        assert_eq!(assessment.action, MatchAction::Accept, "{assessment:?}");
    }
    // Another album by a credited orchestra is a different recording.
    let other = rachmaninoff_upload(
        "SPgIMPXUqpo",
        "Nordwestdeutsche Philharmonie - Topic",
        "Nordwestdeutsche Philharmonie",
        "Rachmaninoff: Complete Piano Concertos",
    );
    let assessment = assess(&track, &other, MatchLevel::Balanced, MatchStage::Resolved);
    assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
    // An uncredited performer never agrees.
    let stranger = rachmaninoff_upload("AAAAAAAAAAA", "Lang Lang - Topic", "Lang Lang", RACH_ALBUM);
    let assessment = assess(
        &track,
        &stranger,
        MatchLevel::Balanced,
        MatchStage::Resolved,
    );
    assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
}

#[test]
fn pop_request_with_a_credited_featured_artist_control() {
    let track = request("Song", "Main Artist, Other Person", 200.0);
    let wrong = extracted(
        "BBBBBBBBBBB",
        "Song",
        "Someone Else - Topic",
        &["Someone Else"],
        "X",
        200.0,
    );
    let assessment = assess(&track, &wrong, MatchLevel::Balanced, MatchStage::Resolved);
    assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
}
