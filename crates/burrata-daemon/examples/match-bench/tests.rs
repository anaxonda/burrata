use super::*;
use checks::*;
use Key::*;
use Provider::*;
#[test]
fn offline_self_check() {
    execute(vec!["self-check".into()]).unwrap();
}
#[tokio::test(start_paused = true)]
async fn repeatable_and_within_five_percent() {
    let t = fixture();
    let run = replay(&t, Options::default(), false).await;
    assert_eq!(run, replay(&t, Options::default(), false).await);
    assert_eq!(run.chosen, t.observed.chosen);
    assert!(run.missing.is_empty());
    assert!(run.us.abs_diff(t.observed.us) < t.observed.us / 20);
    let overlap = replay(
        &t,
        Options {
            overlap: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(overlap.us + 180_000 < run.us);
    let slow = replay(&t, Options::default(), true).await;
    assert!(slow.us > 10_000_000);
}
#[tokio::test(start_paused = true)]
async fn missing_probe_invalidates_run() {
    let mut t = fixture_with_empty_fallbacks();
    t.samples.retain(|s| s.key != Probe(4, false, false));
    let r = replay(&t, Options::default(), false).await;
    assert_eq!(r.missing, vec![Probe(4, false, false)]);
    for p in [Soundcloud, Bandcamp] {
        assert!(r.started.contains(&Gate(p, 0)));
    }
    assert!(r.chosen.is_none())
}
#[tokio::test(start_paused = true)]
async fn foreground_album_cutoff_is_measured_from_refusal() {
    let mut t = fixture_with_empty_fallbacks();
    t.album = true;
    t.samples.iter_mut().for_each(|s| s.reply.rows.clear());
    t.samples.push(sample(Album, 30000, vec![]));
    let baseline = replay(
        &t,
        Options {
            album_cap: false,
            ..Default::default()
        },
        false,
    )
    .await;
    let capped = replay(
        &t,
        Options {
            album_cap: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(baseline.us.abs_diff(22_000_000) < 20_000);
    assert!(capped.us.abs_diff(5_100_000) < 30_000);
    assert!(capped.missing.is_empty());
}
#[tokio::test(start_paused = true)]
async fn verified_locator_reuse_and_expiry() {
    let t = fixture();
    let tapes = [t.clone(), t];
    let warm = queue(
        &tapes,
        Options {
            good_s: 300,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(!warm[1].started.contains(&Search(Youtube, 0)));
    assert_eq!(warm[1].chosen, Some(4));
    let expired = queue(
        &tapes,
        Options {
            good_s: 100,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(expired[1].started.contains(&Search(Youtube, 0)));
}
#[test]
fn refuses_existing_data_directory() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_string_lossy().to_string();
    assert_eq!(
        execute(vec![
            "record".into(),
            "songs".into(),
            "out".into(),
            "--data-dir".into(),
            dir
        ])
        .unwrap_err(),
        USAGE
    );
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0)
}
#[test]
fn cassette_never_serializes_the_profile_or_song() {
    let song: Song = serde_json::from_value(serde_json::json!({
        "artist":"private-account","title":"https://media.invalid/?signature=test",
        "album":"Cookie: private","version":"Bearer private-key","seconds":180
    }))
    .unwrap();
    let online = Online::new(&song, Budget::new(0., 0.01).unwrap()).unwrap();
    let mut tape = online.tape();
    tape.samples = fixture().samples;
    let bytes = serde_json::to_string(&tape).unwrap();
    for marker in ["private", "signature", "Cookie", "Bearer", "https"] {
        assert!(!bytes.contains(marker))
    }
}

#[tokio::test(start_paused = true)]
async fn hedge_wins_before_slow_search_and_counts_extra_requests() {
    let mut t = fixture();
    let row = Row {
        id: 5,
        accepted: true,
        ..Default::default()
    };
    t.samples.extend([
        sample(Search(Soundcloud, 0), 150, vec![]),
        sample(Gate(Soundcloud, 0), 50, vec![row.clone()]),
        sample(Search(Bandcamp, 0), 500, vec![]),
        sample(Gate(Bandcamp, 0), 1, vec![]),
        sample(Extract(5, false, false), 200, vec![row]),
        sample(Probe(5, false, false), 100, vec![]),
        sample(Decode(5, false, false), 100, vec![]),
    ]);
    let baseline = replay(&t, Options::default(), false).await;
    let hedged = replay(
        &t,
        Options {
            hedge_ms: Some(400),
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(hedged.missing.is_empty());
    assert_eq!(hedged.chosen, Some(5));
    assert!(hedged.us < baseline.us && hedged.requests > baseline.requests);
}

#[tokio::test(start_paused = true)]
async fn extraction_overlaps_release_research_without_double_charge() {
    let mut t = fixture();
    t.lookup = true;
    t.samples.push(sample(Lookup, 2750, vec![]));
    let baseline = replay(&t, Options::default(), false).await;
    for opts in [
        Options {
            speculate: 1,
            ..Default::default()
        },
        Options {
            lookup: 1,
            ..Default::default()
        },
        Options {
            lookup: 2,
            ..Default::default()
        },
    ] {
        let r = replay(&t, opts, false).await;
        assert!(r.missing.is_empty());
        assert_eq!(r.extracts, 1);
        assert_eq!(r.chosen, baseline.chosen);
        assert!(r.us + 1_900_000 < baseline.us);
    }
}
#[tokio::test(start_paused = true)]
async fn model_escalation_needs_two_recorded_answers_and_fresh_check() {
    let mut t = fixture();
    t.ai = true;
    let row = Row {
        id: 7,
        relaxed: true,
        ..Default::default()
    };
    t.samples
        .iter_mut()
        .find(|s| s.key == Gate(Monochrome, 0))
        .unwrap()
        .reply
        .rows
        .push(row.clone());
    t.samples.extend([
        sample(Ask(false, vec![7]), 100, vec![]),
        sample(Ask(true, vec![7]), 250, vec![row.clone()]),
        sample(Extract(7, true, false), 150, vec![row]),
        sample(Probe(7, true, false), 50, vec![]),
        sample(Decode(7, true, false), 50, vec![]),
    ]);
    let o = Options {
        model: 2,
        labels: true,
        play_s: 0,
        ..Default::default()
    };
    let r = replay(&t, o, false).await;
    assert!(r.missing.is_empty());
    assert_eq!(r.chosen, Some(7));
    assert_eq!(r.micro_usd, 1880);
    assert!(r.marked);
    t.samples
        .iter_mut()
        .find(|s| s.key == Extract(7, true, false))
        .unwrap()
        .reply
        .rows
        .clear();
    assert_eq!(replay(&t, o, false).await.chosen, Some(4));
    t.samples
        .iter_mut()
        .find(|s| s.key == Ask(true, vec![7]))
        .unwrap()
        .reply
        .unpaid = true;
    let r = replay(&t, o, false).await;
    assert_eq!(r.paid, 1);
    assert_eq!(r.missing, vec![Ask(true, vec![7])]);

    let sol = t
        .samples
        .iter_mut()
        .find(|s| s.key == Ask(true, vec![7]))
        .unwrap();
    sol.reply = Reply {
        answer: Some(CachedAnswer {
            question: "fixture".into(),
            unusable: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let r = replay(&t, o, false).await;
    assert_eq!(r.paid, 2);
    assert_eq!(r.missing, vec![Ask(true, vec![7])]);
    let report = compare(&[t]).await;
    let restored: Report = serde_json::from_slice(&serde_json::to_vec(&report).unwrap()).unwrap();
    assert_eq!(restored.answers.len(), 1);
    assert_eq!(restored.answers[0].question, "fixture");
    assert!(restored.answers[0].unusable);
}

#[tokio::test(start_paused = true)]
async fn ai_timers_start_after_setup_and_refusal_releases_a_held_pick() {
    let mut t = fixture_with_empty_fallbacks();
    t.ai = true;
    t.samples.iter_mut().for_each(|s| s.reply.rows.clear());
    let row = Row {
        id: 7,
        fits: true,
        ..Default::default()
    };
    t.samples.extend([
        sample(Ask(true, vec![]), 100, vec![row.clone()]),
        sample(Extract(7, true, false), 100, vec![row]),
        sample(Probe(7, true, false), 100, vec![]),
        sample(Decode(7, true, false), 100, vec![]),
    ]);
    let o = Options {
        ask_ms: Some(1800),
        play_s: 0,
        ..Default::default()
    };
    let r = replay(&t, o, false).await;
    assert_eq!(r.chosen, Some(7));
    assert!(r.us.abs_diff(2_500_000) < 20_000);
    let held = replay(&t, Options { play_s: 10, ..o }, false).await;
    assert_eq!(held.chosen, Some(7));
    assert!(held.us.abs_diff(4_700_000) < 20_000);
}

#[tokio::test(start_paused = true)]
async fn disabled_bandcamp_is_not_a_search() {
    let mut t = fixture_with_empty_fallbacks();
    t.bandcamp = false;
    t.samples.iter_mut().for_each(|s| s.reply.rows.clear());
    let r = replay(&t, Options::default(), false).await;
    assert!(!r.started.contains(&Search(Bandcamp, 0)));
    assert_eq!(r.requests, 3);
}

#[tokio::test(start_paused = true)]
async fn slow_replay_preserves_deadlines_and_discards_late_answers() {
    let mut t = fixture_with_empty_fallbacks();
    t.bandcamp = false;
    for s in &mut t.samples {
        s.us = 0;
        s.reply.rows.clear();
        if s.key == Search(Soundcloud, 0) {
            s.us = 3_012_000;
            s.reply.failure = Some(Failure::Timeout);
        }
    }
    let opts = Options::default();
    let timeout = replay(&t, opts, true).await;
    assert!(timeout.us.abs_diff(3_000_000) < 5_000);
    assert!(!timeout.started.contains(&Gate(Soundcloud, 0)));
    let sc = t
        .samples
        .iter_mut()
        .find(|s| s.key == Search(Soundcloud, 0))
        .unwrap();
    sc.reply.failure = None;
    sc.us = 2_000_000;
    assert!(replay(&t, opts, false)
        .await
        .started
        .contains(&Gate(Soundcloud, 0)));
    let late = replay(&t, opts, true).await;
    assert!(!late.started.contains(&Gate(Soundcloud, 0)));
    assert!(late.us.abs_diff(3_000_000) < 5_000);
    t.exact_mb = true;
    assert!(replay(&t, opts, true)
        .await
        .started
        .contains(&Gate(Soundcloud, 0)));

    for (key, ms) in [
        (Decode(4, false, false), 5100),
        (Probe(4, false, false), 7600),
        (Extract(4, false, false), 7600),
    ] {
        let mut t = fixture_with_empty_fallbacks();
        t.samples.iter_mut().find(|s| s.key == key).unwrap().us = ms * 1000;
        assert_eq!(replay(&t, opts, false).await.chosen, Some(4));
        let slow = replay(&t, opts, true).await;
        assert!(slow.chosen.is_none() && !slow.incomplete());
    }
}

#[test]
fn replay_reviews_each_distinct_source_once_and_skips_bad_entries() {
    let mut t = fixture_with_empty_fallbacks();
    let source = Source {
        provider: "youtube".into(),
        id: "youtube:fixture".into(),
        title: "Fixture".into(),
        uploader: Some("Uploader".into()),
        length_ms: Some(180000),
        verified: true,
    };
    t.observed.source = Some(source.clone());
    for s in &mut t.samples {
        for r in &mut s.reply.rows {
            r.source = Some(source.clone());
        }
    }
    let alternative = Row {
        id: 5,
        accepted: true,
        source: Some(Source {
            provider: "soundcloud".into(),
            id: "soundcloud:other".into(),
            ..source
        }),
        ..Default::default()
    };
    t.samples
        .iter_mut()
        .find(|s| s.key == Gate(Soundcloud, 0))
        .unwrap()
        .reply
        .rows
        .push(alternative.clone());
    t.samples.extend([
        sample(Extract(5, false, false), 10, vec![alternative]),
        sample(Probe(5, false, false), 10, vec![]),
        sample(Decode(5, false, false), 10, vec![]),
    ]);
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name).to_string_lossy().into_owned();
    write(
        &path("tape"),
        &serde_json::to_vec(&serde_json::json!([null, t])).unwrap(),
    )
    .unwrap();
    execute(vec!["replay".into(), path("tape"), path("first")]).unwrap();
    let mut review: Vec<serde_json::Value> = read(&path("first.review.json")).unwrap();
    assert_eq!(review.len(), 2);
    for r in &mut review {
        assert_eq!(r["number"], 2);
        r["correct"] = serde_json::json!(r["source"]["id"] == "youtube:fixture");
    }
    write(&path("labels"), &serde_json::to_vec(&review).unwrap()).unwrap();
    execute(vec![
        "replay".into(),
        path("tape"),
        path("second"),
        "--review".into(),
        path("labels"),
    ])
    .unwrap();
    let report: serde_json::Value = read(&path("second.json")).unwrap();
    let rows = report["rows"].as_array().unwrap();
    assert!(rows
        .iter()
        .all(|r| r["failed"] == serde_json::json!([1]) && r["per_song_us"][0].is_null()));
    assert!(rows
        .iter()
        .any(|r| r["choices"][1]["same_as_baseline"] == false
            && r["choices"][1]["source"]["id"] == "soundcloud:other"
            && r["wrong"] == serde_json::json!([2])));
    assert!(rows.iter().any(
        |r| r["choices"][1]["same_as_baseline"] == true && r["wrong"] == serde_json::json!([])
    ));
}

#[tokio::test(start_paused = true)]
async fn recording_collects_variant_questions_once_even_when_unfunded() {
    let mut t = fixture_with_empty_fallbacks();
    t.ai = true;
    for s in &mut t.samples {
        s.reply.rows.clear();
    }
    let report = compare(std::slice::from_ref(&t)).await;
    let keys = missing_questions(&report, std::slice::from_ref(&t))
        .pop()
        .unwrap();
    assert_eq!(
        keys,
        BTreeSet::from([Ask(false, vec![]), Ask(true, vec![])])
    );
    let song: Song = serde_json::from_value(
        serde_json::json!({"artist":"Artist","title":"Fixture","seconds":180}),
    )
    .unwrap();
    let io = Online::new(&song, Budget::new(0., 0.01).unwrap()).unwrap();
    fill_missing(io, &mut t, keys).await;
    assert_eq!(t.samples.iter().filter(|s| s.reply.unpaid).count(), 2);
    assert!(missing_questions(&report, &[t])[0].is_empty());
}
