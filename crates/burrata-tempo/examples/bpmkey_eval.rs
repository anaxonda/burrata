//! Evaluation harness (not shipped). Usage:
//!   cargo run --release -p burrata-tempo --features eval --example bpmkey_eval -- <cache-dir> [--quick] [--no-legacy]
//! <cache-dir> holds refset.json and pcm/<id>.raw (mono s16le 22.05 kHz excerpts).
#[path = "../eval/legacy_bpm.rs"]
mod legacy_bpm;

use burrata_tempo::key::{estimate_key_with, KeyParams, Profile};
use burrata_tempo::tempo::{analyze_tempo_with, TempoParams};
use std::collections::BTreeMap;
use std::time::Instant;

fn load(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_default();
    b.chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
        .collect()
}

fn resample_8k(x: &[f32]) -> Vec<f32> {
    // Box low-pass then linear interpolation: adequate for an energy-envelope baseline.
    let ratio = 22050.0 / 8000.0;
    let n = (x.len() as f64 / ratio) as usize;
    (0..n)
        .map(|i| {
            let c = i as f64 * ratio;
            let (a, b) = (
                c.floor() as usize,
                ((c + ratio).ceil() as usize).min(x.len()),
            );
            x[a..b].iter().sum::<f32>() / (b - a).max(1) as f32
        })
        .collect()
}

fn legacy_bpm(x: &[f32]) -> Option<f64> {
    let s = resample_8k(x);
    let mut acc = legacy_bpm::BpmEnvelopeAccumulator::default();
    for v in &s {
        acc.push(*v as f64);
    }
    acc.finish_frame();
    let (a, b) = acc.into_envelopes();
    legacy_bpm::estimate_bpm_envelopes_with_diagnostics(&a, &b)
        .0
        .map(|r| r.bpm)
}

type Key = (u8, bool); // (pitch class, minor)

fn kf_to_key(k: i32) -> Option<Key> {
    if (0..24).contains(&k) {
        Some((((9 + k / 2) % 12) as u8, k % 2 == 1))
    } else {
        None
    }
}

#[cfg(feature = "eval")]
fn legacy_key(x: &[f32]) -> (Option<Key>, Option<Key>) {
    // Whole-clip raw classification and the shipped 3-of-5 consensus rules.
    let (k, fit, margin) = burrata_keyfinder_sys::analyze(x, 22050);
    let whole = kf_to_key(k);
    let qualified = |f: f64, m: f64| f >= 0.20 && m >= 0.01;
    let mut shipped = None;
    if whole.is_some() && qualified(fit, margin) {
        let wl = (x.len() / 5).max(22050 * 8).min(22050 * 30).min(x.len());
        let mut votes: BTreeMap<i32, usize> = BTreeMap::new();
        for p in 0..5 {
            let c = x.len() * (p * 2 + 1) / 10;
            let s = c.saturating_sub(wl / 2).min(x.len() - wl);
            let (k, f, m) = burrata_keyfinder_sys::analyze(&x[s..s + wl], 22050);
            if (0..24).contains(&k) && qualified(f, m) {
                *votes.entry(k).or_default() += 1;
            }
        }
        if let Some((k2, v)) = votes.into_iter().max_by_key(|e| e.1) {
            if v >= 3 && k2 == k {
                shipped = kf_to_key(k2);
            }
        }
    }
    (whole, shipped)
}
#[cfg(not(feature = "eval"))]
fn legacy_key(_: &[f32]) -> (Option<Key>, Option<Key>) {
    (None, None)
}

fn truth_ok(t: Key, e: Key) -> f64 {
    mirex(t, e)
}

fn mirex(truth: Key, est: Key) -> f64 {
    if truth == est {
        return 1.0;
    }
    let (tp, tm) = (truth.0 as i32, truth.1);
    let (ep, em) = (est.0 as i32, est.1);
    if tm == em && ((ep - tp).rem_euclid(12) == 7 || (tp - ep).rem_euclid(12) == 7) {
        return 0.5;
    }
    // relative: major tonic = minor tonic + 3
    if !tm && em && ep == (tp + 9) % 12 {
        return 0.3;
    }
    if tm && !em && ep == (tp + 3) % 12 {
        return 0.3;
    }
    if tp == ep && tm != em {
        return 0.2;
    }
    0.0
}

#[derive(Default, Clone)]
struct BpmStat {
    n: usize,
    acc1: usize,
    acc2: usize,
    abs_err: f64,
    octave_err: usize,
    half: usize,
    double: usize,
    abstain: usize,
}
#[derive(Default, Clone)]
struct KeyStat {
    n: usize,
    score: f64,
    exact: usize,
    abstain: usize,
    answered: usize,
    answered_score: f64,
}

fn bpm_score(truth: f64, est: Option<f64>, s: &mut BpmStat) {
    s.n += 1;
    let Some(e) = est else {
        s.abstain += 1;
        return;
    };
    let r = e / truth;
    s.abs_err += (e - truth).abs();
    if (r - 1.0).abs() <= 0.04 {
        s.acc1 += 1;
        s.acc2 += 1;
        return;
    }
    for (m, tag) in [
        (2.0, 2),
        (0.5, 1),
        (3.0, 3),
        (1.0 / 3.0, 3),
        (1.5, 3),
        (2.0 / 3.0, 3),
    ] {
        if (r / m - 1.0).abs() <= 0.04 {
            s.acc2 += 1;
            s.octave_err += 1;
            if tag == 2 {
                s.double += 1
            } else if tag == 1 {
                s.half += 1
            }
            return;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args.get(1).expect("cache dir").clone();
    let quick = args.iter().any(|a| a == "--quick");
    let legacy = !args.iter().any(|a| a == "--no-legacy");
    let mut params = TempoParams::default();
    for a in &args {
        if let Some(v) = a.strip_prefix("--center=") {
            params.prior_center_bpm = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--sigma=") {
            params.prior_sigma_octaves = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--tight=") {
            params.dp_tightness = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--double=") {
            params.double_threshold = v.parse().unwrap();
        }
    }
    let mut kp = KeyParams::default();
    let mut kfw = 0.0f64;
    for a in &args {
        if let Some(v) = a.strip_prefix("--hw=") {
            kp.harmonic_weight = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--bw=") {
            kp.bass_weight = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--kfw=") {
            kfw = v.parse().unwrap();
        }
        if let Some(v) = a.strip_prefix("--profile=") {
            kp.profile = match v {
                "kk" => Profile::KrumhanslKessler,
                "tp" => Profile::Temperley,
                "sh" => Profile::Shaath,
                _ => Profile::Blend,
            };
        }
    }
    let mut key_new: BTreeMap<String, KeyStat> = BTreeMap::new();
    let mut key_ens: BTreeMap<String, KeyStat> = BTreeMap::new();
    let mut key_rule: BTreeMap<String, KeyStat> = BTreeMap::new();
    let mut key_ms = 0.0f64;
    let mut sharp: Vec<(f64, f64, f64)> = Vec::new();
    let set: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/refset.json")).unwrap())
            .unwrap();
    let quick_ids: Vec<String> = set["quick"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let mut bpm_old: BTreeMap<String, BpmStat> = BTreeMap::new();
    let mut bpm_new: BTreeMap<String, BpmStat> = BTreeMap::new();
    let mut key_old: BTreeMap<String, KeyStat> = BTreeMap::new();
    let mut key_raw: BTreeMap<String, KeyStat> = BTreeMap::new();
    let mut rows = Vec::new();
    let (mut new_ms, mut old_ms, mut audio_s) = (0.0f64, 0.0f64, 0.0f64);
    let mut calib: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for t in set["tracks"].as_array().unwrap() {
        let id = t["id"].as_str().unwrap();
        if quick && !quick_ids.iter().any(|q| q == id) {
            continue;
        }
        let x = load(&format!("{dir}/pcm/{id}.raw"));
        if x.len() < 22050 * 20 {
            continue;
        }
        let genre = t["cg"].as_str().unwrap().to_string();
        let src = t["bpmSource"].as_str().unwrap_or("").to_string();
        audio_s += x.len() as f64 / 22050.0;
        if let (Some(truth), false) = (t["bpm"].as_f64(), args.iter().any(|a| a == "--nobpm")) {
            let t0 = Instant::now();
            let old = if legacy { legacy_bpm(&x) } else { None };
            old_ms += t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let new = analyze_tempo_with(&x, &params);
            new_ms += t1.elapsed().as_secs_f64() * 1000.0;
            let nb = new.as_ref().map(|a| a.bpm);
            for k in [genre.clone(), "ALL".into(), format!("src:{src}")] {
                if legacy {
                    bpm_score(truth, old, bpm_old.entry(k.clone()).or_default());
                }
                bpm_score(truth, nb, bpm_new.entry(k).or_default());
            }
            if let Some(a) = &new {
                let ok = nb.map_or(false, |e| (e / truth - 1.0).abs() <= 0.04);
                let bin = (a.confidence * 5.0).floor().min(4.0) as u32;
                let e = calib.entry(bin).or_default();
                e.0 += 1;
                if ok {
                    e.1 += 1;
                }
            }
            rows.push(format!(
                "{id},{genre},{src},{truth:.2},{},{}",
                old.map_or(String::new(), |v| format!("{v:.1}")),
                nb.map_or(String::new(), |v| format!("{v:.2}"))
            ));
        }
        if let (Some(k), Some(m)) = (t["key"].as_array(), Some(())) {
            let _ = m;
            let truth: Key = (k[0].as_u64().unwrap() as u8, k[1].as_u64().unwrap() == 1);
            let (raw, shipped) = if args.iter().any(|a| a == "--nokf") {
                (None, None)
            } else {
                legacy_key(&x)
            };
            let t2 = Instant::now();
            let est = estimate_key_with(&x, &kp);
            key_ms += t2.elapsed().as_secs_f64() * 1000.0;
            if let Some(e) = &est {
                sharp.push((e.sharpness, e.fit, truth_ok(truth, (e.tonic, e.minor))));
            }
            let ours = est.as_ref().map(|e| (e.tonic, e.minor));
            if args.iter().any(|a| a == "--keyrows") {
                println!(
                    "KEYROW {id} {genre} truth={} est={} mirex={:.1}",
                    burrata_tempo::key::key_name(truth.0, truth.1),
                    ours.map_or("-".into(), |k| burrata_tempo::key::key_name(k.0, k.1)),
                    ours.map_or(0.0, |k| mirex(truth, k))
                );
            }
            // Production acceptance rule with the new analyzer: whole-clip key accepted
            // unless fewer than 2 of 5 distributed windows agree with it.
            let rule = est.as_ref().and_then(|e| {
                let wl = (x.len() / 5).max(22050 * 8).min(x.len());
                let mut agree = 0;
                for p in 0..5 {
                    let c = x.len() * (p * 2 + 1) / 10;
                    let s = c.saturating_sub(wl / 2).min(x.len() - wl);
                    if let Some(w) = estimate_key_with(&x[s..s + wl], &kp) {
                        if (w.tonic, w.minor) == (e.tonic, e.minor) {
                            agree += 1;
                        }
                    }
                }
                (agree >= 2).then_some((e.tonic, e.minor))
            });
            let ens = est.as_ref().map(|e| {
                let mut s = e.scores;
                if let Some((p, m)) = raw {
                    s[p as usize + 12 * m as usize] += kfw;
                }
                let b = (0..24).max_by(|a, c| s[*a].total_cmp(&s[*c])).unwrap();
                ((b % 12) as u8, b >= 12)
            });
            for name in [genre.clone(), "ALL".into()] {
                for (map, est) in [
                    (&mut key_old, shipped),
                    (&mut key_raw, raw),
                    (&mut key_new, ours),
                    (&mut key_ens, ens),
                    (&mut key_rule, rule),
                ] {
                    let s = map.entry(name.clone()).or_default();
                    s.n += 1;
                    match est {
                        Some(e) => {
                            let sc = mirex(truth, e);
                            s.score += sc;
                            s.answered += 1;
                            s.answered_score += sc;
                            if e == truth {
                                s.exact += 1
                            }
                        }
                        None => s.abstain += 1,
                    }
                }
            }
        }
    }
    println!("== BPM (n, Acc1, Acc2, MAE, half/double octave errs, abstain)");
    for (label, m) in [("legacy", &bpm_old), ("new", &bpm_new)] {
        for (g, s) in m {
            let p = |a: usize| 100.0 * a as f64 / s.n.max(1) as f64;
            println!("{label:6} {g:20} n={:3} acc1={:5.1}% acc2={:5.1}% mae={:6.2} halfErr={} dblErr={} abst={}", s.n, p(s.acc1), p(s.acc2), s.abs_err / (s.n - s.abstain).max(1) as f64, s.half, s.double, s.abstain);
        }
    }
    println!("== KEY (MIREX score over all, exact %, abstain, score when answered)");
    for (label, m) in [
        ("shipped", &key_old),
        ("kf-raw", &key_raw),
        ("new", &key_new),
        ("ensemble", &key_ens),
        ("new+rule", &key_rule),
    ] {
        for (g, s) in m {
            println!(
                "{label:8} {g:20} n={:3} mirex={:.3} exact={:5.1}% abst={} answeredScore={:.3}",
                s.n,
                s.score / s.n.max(1) as f64,
                100.0 * s.exact as f64 / s.n.max(1) as f64,
                s.abstain,
                s.answered_score / s.answered.max(1) as f64
            );
        }
    }
    sharp.sort_by(|a, b| a.0.total_cmp(&b.0));
    for q in [0usize, 5, 10, 25, 50] {
        let i = sharp.len() * q / 100;
        println!(
            "sharpness p{q}: {:.3} (fit {:.2}, score {:.1})",
            sharp[i].0, sharp[i].1, sharp[i].2
        );
    }
    println!("key cost new: {:.1} ms/min", key_ms / (audio_s / 60.0));
    println!("== new-BPM confidence calibration (bin: n, acc1)");
    for (b, (n, ok)) in &calib {
        println!(
            "conf {:.1}-{:.1}: n={n} acc1={:.0}%",
            *b as f64 / 5.0,
            (*b + 1) as f64 / 5.0,
            100.0 * *ok as f64 / *n as f64
        );
    }
    println!(
        "cost: new {:.1} ms/min audio, legacy {:.1} ms/min (audio {:.0}s)",
        new_ms / (audio_s / 60.0),
        old_ms / (audio_s / 60.0),
        audio_s
    );
    let _ = std::fs::write(format!("{dir}/last_bpm_rows.csv"), rows.join("\n"));
}
