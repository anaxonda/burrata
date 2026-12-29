use super::*;
use Key::*;
use Provider::*;
pub(super) fn sample(key: Key, ms: u64, rows: Vec<Row>) -> Sample {
    Sample {
        key,
        us: ms * 1000,
        reply: Reply {
            ok: true,
            rows,
            ..Default::default()
        },
    }
}
pub(super) fn fixture() -> Tape {
    let row = Row {
        id: 4,
        accepted: true,
        correct: Some(true),
        ..Default::default()
    };
    Tape {
        song: 1,
        bandcamp: true,
        seconds: 180,
        samples: vec![
            sample(Startup, 300, vec![]),
            sample(Search(Monochrome, 0), 1000, vec![]),
            sample(Gate(Monochrome, 0), 100, vec![]),
            sample(Search(Youtube, 0), 2000, vec![]),
            sample(Gate(Youtube, 0), 100, vec![row.clone()]),
            sample(Extract(4, false, false), 2500, vec![row]),
            sample(Probe(4, false, false), 200, vec![]),
            sample(Decode(4, false, false), 500, vec![]),
        ],
        observed: Run {
            us: 5_600_000,
            chosen: Some(4),
            ..Default::default()
        },
        ..Default::default()
    }
}
pub(super) fn fixture_with_empty_fallbacks() -> Tape {
    let mut t = fixture();
    for p in [Soundcloud, Bandcamp] {
        t.samples.push(sample(Search(p, 0), 1000, vec![]));
        t.samples.push(sample(Gate(p, 0), 100, vec![]));
    }
    t
}

pub(super) async fn check() -> Result<(), String> {
    let album = check_online().await?;
    let mut t = fixture_with_empty_fallbacks();
    t.album = true;
    t.samples.iter_mut().for_each(|s| s.reply.rows.clear());
    let id = album.id;
    t.samples.extend([
        sample(Album, 100, vec![album.clone()]),
        sample(
            Extract(id, false, false),
            10,
            vec![Row {
                id,
                ..Default::default()
            }],
        ),
        sample(Probe(id, false, false), 10, vec![]),
        sample(Decode(id, false, false), 10, vec![]),
    ]);
    let opts = Options::default();
    let run = replay(&t, opts, false).await;
    let summary = Summary::new(
        opts,
        "fixture",
        std::slice::from_ref(&run),
        std::slice::from_ref(&run),
    );
    if run.chosen != Some(id) || serde_json::to_value(summary).unwrap()["albums"] != 1 {
        return Err("Album count check failed.".into());
    }
    for s in &mut t.samples {
        if matches!(s.key, Search(..)) {
            s.reply.failure = Some(Failure::Access);
        }
    }
    if replay(&t, opts, false).await.started.contains(&Album) {
        return Err("Access failure triggered album discovery.".into());
    }
    for overlap in [false, true] {
        let opts = Options {
            overlap,
            ahead: 1,
            ..opts
        };
        for lead in [0, 5, 10] {
            let mut first = fixture();
            first.seconds = lead;
            let runs = queue(&[first, fixture()], opts, false).await;
            let r = &runs[1];
            if r.chosen != Some(4)
                || r.decoder_us.abs_diff(500_000) > 10_000
                || r.predecoded_us != r.cold_us.saturating_sub(u64::from(lead) * 1_000_000)
                || r.us != r.predecoded_us.max(r.decoder_us)
            {
                return Err("Look-ahead timing check failed.".into());
            }
        }
    }
    let mut input = fixture_with_empty_fallbacks();
    input.ai = true;
    input.samples.iter_mut().for_each(|s| s.reply.rows.clear());
    let mut luna = sample(Ask(false, vec![]), 10, vec![]);
    luna.reply.names = vec![11, 12];
    let mut sol = sample(Ask(true, vec![]), 10, vec![]);
    sol.reply.names = vec![13];
    input.samples.extend([luna, sol]);
    let row = Row {
        id: 8,
        fits: true,
        ..Default::default()
    };
    for q in [11, 12, 13] {
        for p in [Monochrome, Youtube, Soundcloud, Bandcamp] {
            if q == 12 && matches!(p, Youtube | Bandcamp) {
                continue;
            }
            let rows = if q == 12 && p == Soundcloud {
                vec![row.clone()]
            } else {
                vec![]
            };
            input.samples.extend([
                sample(Search(p, q), 20, vec![]),
                sample(Gate(p, q), 10, rows),
            ]);
        }
    }
    input.samples.extend([
        sample(Ask(false, vec![8]), 10, vec![row.clone()]),
        sample(Ask(true, vec![8]), 10, vec![]),
    ]);
    for separate in [true, false] {
        input.samples.extend([
            sample(Extract(8, separate, false), 20, vec![row.clone()]),
            sample(Probe(8, separate, false), 20, vec![]),
            sample(Decode(8, separate, false), 20, vec![]),
        ]);
    }
    let mut recorded = record_fixture(&input).await;
    let opts = Options {
        model: 1,
        ask_ms: Some(0),
        play_s: 0,
        ..opts
    };
    let r = replay(&recorded, opts, false).await;
    if !r.missing.is_empty()
        || r.chosen != Some(8)
        || r.paid != 2
        || r.us < 1_400_000
        || !recorded.samples.iter().any(|s| s.key == Gate(Youtube, 13))
    {
        return Err("Model switch check failed.".into());
    }
    recorded.samples.retain(|s| s.key != Search(Soundcloud, 12));
    let broken = replay(&recorded, opts, false).await;
    let summary = serde_json::to_value(Summary::new(opts, "fixture", &[broken], &[r])).unwrap();
    if summary["missing"][0][0] != 1
        || !summary["refusal_ms"].is_null()
        || !summary["per_song_us"][0].is_null()
    {
        return Err("Incomplete replay counted as a refusal.".into());
    }
    Ok(())
}
