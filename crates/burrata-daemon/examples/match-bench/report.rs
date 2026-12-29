use super::*;
#[derive(Serialize, Deserialize)]
pub struct Report {
    pub order: Vec<u64>,
    pub answers: Vec<CachedAnswer>,
    pub rows: Vec<Summary>,
    pub finalists: Vec<Options>,
    pub drift: Vec<usize>,
}
#[derive(Serialize, Deserialize)]
pub struct Review {
    song: String,
    number: usize,
    source: Source,
    correct: Option<bool>,
}
pub fn apply_review(tape: &mut Tape, review: &[Review]) {
    let song = tape.song.to_string();
    let labels: BTreeMap<_, _> = review
        .iter()
        .filter(|r| r.song == song)
        .filter_map(|r| Some((r.source.id.as_str(), r.correct?)))
        .collect();
    let label = |source: &Option<Source>, prior| {
        source
            .as_ref()
            .and_then(|s| labels.get(s.id.as_str()).copied())
            .or(prior)
    };
    tape.observed.correct = label(&tape.observed.source, tape.observed.correct);
    for sample in &mut tape.samples {
        for row in &mut sample.reply.rows {
            row.correct = label(&row.source, row.correct);
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Choice {
    source: Option<Source>,
    same_as_baseline: Option<bool>,
    correct: Option<bool>,
}
#[derive(Serialize, Deserialize)]
pub struct Summary {
    pub options: Options,
    profile: String,
    audio_ms: Option<[u64; 3]>,
    refusal_ms: Option<[u64; 3]>,
    played: usize,
    albums: usize,
    decoder_ms: Option<[u64; 3]>,
    predecoded_ms: Option<[u64; 3]>,
    cold_ms: Option<[u64; 3]>,
    // [unhidden, decoder startup, listener wait, wait with predecoding]
    sound_us: Vec<Option<[u64; 4]>>,
    wrong: Vec<usize>,
    wrong_plays: usize,
    unknown: usize,
    changed: Vec<usize>,
    requests: u64,
    extracts: u64,
    paid: u64,
    reused: u64,
    choices: Vec<Choice>,
    failed: Vec<usize>,
    usd: f64,
    cpu_ms: Option<u64>,
    pub missing: Vec<(usize, Vec<Key>)>,
    totals_us: u64,
    per_song_us: Vec<Option<u64>>,
    saved_ms: i64,
}
fn stats(mut v: Vec<u64>) -> Option<[u64; 3]> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let n = v.len();
    Some([
        (v[(n - 1) / 2] + v[n / 2]) / 2000,
        v[(9 * n).div_ceil(10) - 1] / 1000,
        v[n - 1] / 1000,
    ])
}
impl Summary {
    pub fn new(options: Options, profile: &str, runs: &[Run], baseline: &[Run]) -> Self {
        let mut s = Self {
            options,
            profile: profile.into(),
            played: 0,
            albums: 0,
            decoder_ms: None,
            predecoded_ms: None,
            cold_ms: None,
            sound_us: vec![],
            wrong: vec![],
            wrong_plays: 0,
            unknown: 0,
            changed: vec![],
            requests: 0,
            extracts: 0,
            paid: 0,
            reused: 0,
            choices: vec![],
            failed: vec![],
            usd: 0.,
            cpu_ms: None,
            missing: vec![],
            totals_us: 0,
            audio_ms: None,
            refusal_ms: None,
            per_song_us: vec![],
            saved_ms: 0,
        };
        let mut audio = vec![];
        let mut refusals = vec![];
        for (i, r) in runs.iter().enumerate() {
            s.choices.push(Choice {
                source: r.source.clone(),
                same_as_baseline: (!r.incomplete() && !baseline[i].incomplete())
                    .then_some(r.chosen == baseline[i].chosen),
                correct: r.correct,
            });
            if r.failed {
                s.failed.push(i + 1);
            }
            s.paid += r.paid as u64;
            s.reused += r.reused as u64;
            s.usd += r.micro_usd as f64 / 1e6;
            s.sound_us.push(
                r.chosen
                    .filter(|_| !r.incomplete())
                    .map(|_| [r.cold_us, r.decoder_us, r.us, r.predecoded_us]),
            );
            if r.incomplete() {
                s.missing.push((i + 1, r.missing.clone()));
                s.per_song_us.push(None);
                continue;
            }
            if !baseline[i].incomplete() && r.chosen != baseline[i].chosen {
                s.changed.push(i + 1)
            }
            if r.chosen.is_some() {
                s.played += 1;
                s.albums += usize::from(r.album_match);
                audio.push(r.us);
                if r.correct == Some(false) {
                    s.wrong_plays += 1;
                    s.wrong.push(i + 1)
                }
                if r.correct.is_none() {
                    s.unknown += 1
                }
            } else {
                refusals.push(r.us)
            }
            s.per_song_us.push(Some(r.us));
            if !baseline[i].incomplete() {
                s.saved_ms += (baseline[i].us as i64 - r.us as i64) / 1000;
            }
            s.totals_us += r.us;
            s.requests += r.requests as u64;
            s.extracts += r.extracts as u64;

            if let Some(cpu) = r.cpu_us {
                *s.cpu_ms.get_or_insert(0) += cpu / 1000
            }
        }
        let column = |i: usize| stats(s.sound_us.iter().flatten().map(|v| v[i]).collect());
        s.cold_ms = column(0);
        s.decoder_ms = column(1);
        s.predecoded_ms = column(3);
        s.audio_ms = stats(audio);
        s.refusal_ms = stats(refusals);
        s
    }
}
impl Report {
    fn review(&self) -> Vec<Review> {
        let mut seen = BTreeSet::new();
        let mut review = vec![];
        for row in &self.rows {
            for (i, choice) in row.choices.iter().enumerate() {
                if let Some(source) = &choice.source {
                    if !row.missing.iter().any(|m| m.0 == i + 1)
                        && seen.insert((self.order[i], source.id.clone()))
                    {
                        review.push(Review {
                            song: self.order[i].to_string(),
                            number: i + 1,
                            source: source.clone(),
                            correct: choice.correct,
                        });
                    }
                }
            }
        }
        review.sort_by_key(|r| r.number);
        review
    }
    pub fn save(&self, prefix: &str) -> Result<(), String> {
        let mut md=format!("# Match speed\n\nBaseline outside 5% or source mismatch by song number — {:?}\n\nTimes in ms, median / p90 / worst. Incomplete songs are excluded. Wait starts at the listener’s request. Predecoded assumes decoding can start during look-ahead. CPU covers measured online runs. Saved ms sums paired differences. Stars mark cold finalists.\n\n|Options|Profile|Cold|Decoder|Wait|Predecoded|Refusal|Played|Album plays|Changed|Wrong|Wrong songs|Unknown|Requests|Extractions|Paid|Reused|USD|CPU ms|Incomplete songs|Failed songs|Saved ms|\n|---|---|---|---|---|---|---|---:|---:|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|\n",self.drift);
        let default = serde_json::to_value(Options::default()).unwrap();
        for s in &self.rows {
            let opts = serde_json::to_value(s.options).unwrap();
            let mut name = opts
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, v)| default[k.as_str()] != **v)
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(", ");
            if name.is_empty() {
                name = "baseline".into()
            }
            if self.finalists.contains(&s.options) {
                name.insert_str(0, "★ ")
            }
            let time = |v: Option<[u64; 3]>| {
                v.map_or("—".to_owned(), |[a, b, c]| format!("{a}/{b}/{c}"))
            };
            md.push_str(&format!(
                "|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{}|{:?}|{}|{}|{}|{}|{}|{:.5}|{}|{}|{:?}|{}|\n",
                name,
                s.profile,
                time(s.cold_ms),
                time(s.decoder_ms),
                time(s.audio_ms),
                time(s.predecoded_ms),
                time(s.refusal_ms),
                s.played,
                s.albums,
                s.changed,
                s.wrong_plays,
                s.wrong,
                s.unknown,
                s.requests,
                s.extracts,
                s.paid,
                s.reused,
                s.usd,
                s.cpu_ms.map_or("—".into(), |n| n.to_string()),
                s.missing.len(),
                s.failed,
                s.saved_ms
            ));
        }
        write(
            &format!("{prefix}.json"),
            &serde_json::to_vec_pretty(self).unwrap(),
        )?;
        write(&format!("{prefix}.md"), md.as_bytes())?;
        write(
            &format!("{prefix}.review.json"),
            &serde_json::to_vec_pretty(&self.review()).unwrap(),
        )
    }
}
fn neighbours(o: Options) -> BTreeSet<Options> {
    let mut out = BTreeSet::new();
    macro_rules! vary {
        ($field:ident,$values:expr) => {
            for value in $values {
                out.insert(Options { $field: value, ..o });
            }
        };
    }
    vary!(album_cap, [true, false]);
    vary!(hedge_ms, [None, Some(0), Some(400), Some(800), Some(1500)]);
    vary!(lookup, 0..=2);
    vary!(speculate, 0..=2);
    vary!(ask_ms, [None, Some(0), Some(3000), Some(6000), Some(8000)]);
    vary!(play_s, [0, 3, 6, 10]);
    vary!(incremental, [true, false]);
    vary!(model, 0..=2);
    vary!(limit_s, [2, 3, 4, 6, 10, Options::default().limit_s]);
    vary!(grace_ms, [0, 500, 1500]);
    vary!(direct, [true, false]);
    vary!(overlap, [true, false]);
    vary!(labels, [true, false]);
    vary!(skip_401, [true, false]);
    vary!(ahead, 0..=3);
    vary!(good_s, [0, 300, 1200, 3600]);
    vary!(bad_s, [0, 30, 300]);
    for good_s in [300, 1200, 3600] {
        out.insert(Options {
            good_s,
            direct: true,
            ..o
        });
    }
    out.remove(&o);
    out
}

// A queue projection uses the actual resolved run as preparation work.
// Only the part before decoder startup can be hidden. Repeated song IDs
// need fresh extraction, even when their verified locator is remembered.
pub async fn queue(tapes: &[Tape], o: Options, slow: bool) -> Vec<Run> {
    let mut ready = BTreeMap::<u64, (u64, Run)>::new();
    let mut starts = vec![];
    let mut runs = vec![];
    let mut now = 0u64;
    for (i, t) in tapes.iter().enumerate() {
        let previous = ready
            .get(&t.song)
            .filter(|(at, r)| {
                let ttl = if r.chosen.is_some() {
                    o.good_s
                } else {
                    o.bad_s
                };
                ttl > 0
                    && now.saturating_sub(*at) <= ttl as u64 * 1_000_000
                    && !r.marked
                    && !r.incomplete()
            })
            .cloned();
        let run = guarded(async {
            if t.observed.failed {
                return t.observed.clone();
            }
            if let Some((_, r)) = previous {
                if let Some(id) = r.chosen {
                    reuse(t, o, slow, id, r.correct).await
                } else {
                    Run::default()
                }
            } else {
                let mut r = replay(t, o, slow).await;
                if i > 0
                    && o.ahead > 0
                    && !r.marked
                    && r.paid == 0
                    && r.chosen.is_some()
                    && !r.incomplete()
                {
                    let lead = now - starts[i.saturating_sub(o.ahead)];
                    r.predecoded_us = r.cold_us.saturating_sub(lead);
                    r.us = r.predecoded_us.max(r.decoder_us);
                }
                if !r.incomplete() {
                    ready.insert(t.song, (now + r.us, r.clone()));
                }
                r
            }
        })
        .await
        .unwrap_or_else(|_| failed_run());
        if run.incomplete() {
            ready.clear();
            starts.push(now);
            runs.push(run);
            continue;
        }
        now += run.us;
        starts.push(now);
        if run.chosen.is_some() {
            now += t.seconds as u64 * 1_000_000
        }
        runs.push(run)
    }
    runs
}
pub async fn compare(tapes: &[Tape]) -> Report {
    let base = Options::default();
    let normal = queue(tapes, base, false).await;
    let slow = queue(tapes, base, true).await;
    let drift = normal
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let recorded = &tapes[i].observed;
            (r.chosen != recorded.chosen
                || recorded.incomplete()
                || r.incomplete()
                || r.us.abs_diff(recorded.us) > recorded.us / 20)
                .then_some(i + 1)
        })
        .collect();
    let mut report = Report {
        answers: tapes
            .iter()
            .flat_map(|t| &t.samples)
            .filter_map(|s| s.reply.answer.clone())
            .collect(),
        order: tapes.iter().map(|t| t.song).collect(),
        rows: vec![],
        finalists: vec![],
        drift,
    };
    let measured = tapes.iter().map(|t| t.observed.clone()).collect::<Vec<_>>();
    report
        .rows
        .push(Summary::new(base, "measured", &measured, &measured));
    let mut scores = BTreeMap::new();
    let mut centre = base;
    for _ in 0..8 {
        let mut candidates = neighbours(centre);
        if centre == base {
            candidates.insert(Options {
                hedge_ms: Some(0),
                grace_ms: 0,
                ..base
            });
            candidates.insert(Options {
                album_cap: true,
                hedge_ms: Some(800),
                lookup: 1,
                speculate: 1,
                play_s: 6,
                incremental: true,
                limit_s: 4,
                grace_ms: 500,
                overlap: true,
                labels: true,
                skip_401: true,
                ..base
            });
        }
        candidates.insert(centre);
        for o in candidates {
            if scores.contains_key(&o) {
                continue;
            }
            let a = Summary::new(o, "recorded", &queue(tapes, o, false).await, &normal);
            let b = Summary::new(o, "slow", &queue(tapes, o, true).await, &slow);
            // A broken recording is excluded for everyone. A variant-specific
            // failure still disqualifies that variant from the live shortlist.
            let invalid = tapes.iter().all(|t| t.observed.failed)
                || a.missing
                    .iter()
                    .chain(&b.missing)
                    .any(|(n, _)| !tapes[*n - 1].observed.failed);
            let score = (
                invalid,
                a.wrong.len() + b.wrong.len(),
                usize::MAX - a.played - b.played,
                a.totals_us + b.totals_us,
                a.paid + b.paid,
                a.requests + b.requests,
            );
            scores.insert(o, score);
            report.rows.extend([a, b]);
        }
        let best = *scores
            .iter()
            .filter(|(o, _)| cold(o))
            .min_by_key(|(_, score)| **score)
            .unwrap()
            .0;
        if best == centre {
            break;
        }
        centre = best;
    }
    let mut ranked = scores
        .into_iter()
        .filter(|(o, s)| !s.0 && *o != base && cold(o))
        .collect::<Vec<_>>();
    ranked.sort_by_key(|x| x.1);
    report.finalists = ranked.into_iter().take(3).map(|x| x.0).collect();
    report
}
fn cold(o: &Options) -> bool {
    o.good_s == 0 && o.bad_s == 0 && o.ahead == 0 && !o.direct
}
