//! Evaluation harness (not shipped): live-BPM estimator before/after octave policy.
//!   live_bpm_eval <cache-dir>   (refset-local.json + pcm/<id>.raw mono s16le 22.05 kHz)
use burrata_engine::live_bpm::estimate_with_policy;
use std::collections::BTreeMap;

fn main() {
    let dir = std::env::args().nth(1).expect("cache dir");
    let refs: serde_json::Value =
        serde_json::from_slice(&std::fs::read(format!("{dir}/refset-local.json")).unwrap())
            .unwrap();
    let rate = 22050usize;
    // genre -> policy -> (n, acc1, acc2)
    let mut table: BTreeMap<String, [(u32, u32, u32); 2]> = BTreeMap::new();
    for t in refs["tracks"].as_array().unwrap() {
        let (Some(id), Some(truth)) = (t["id"].as_str(), t["bpm"].as_f64()) else {
            continue;
        };
        let Ok(raw) = std::fs::read(format!("{dir}/pcm/{id}.raw")) else {
            continue;
        };
        let pcm: Vec<f32> = raw
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        let genre = t["cg"].as_str().unwrap_or("?").to_string();
        let win = rate * 12;
        for frac in [0.2, 0.4, 0.6, 0.8] {
            if pcm.len() < win * 2 {
                continue;
            }
            let start = (((pcm.len() - win) as f64) * frac) as usize;
            for (k, policy) in [false, true].into_iter().enumerate() {
                let e = table.entry(genre.clone()).or_default();
                e[k].0 += 1;
                let Some(est) =
                    estimate_with_policy(&pcm[start..start + win], rate as u32, 1, policy)
                else {
                    continue;
                };
                let r = est.bpm / truth;
                if (r - 1.0).abs() < 0.04 {
                    e[k].1 += 1;
                }
                if [1.0, 2.0, 0.5, 3.0, 1.0 / 3.0]
                    .iter()
                    .any(|m| (r / m - 1.0).abs() < 0.04)
                {
                    e[k].2 += 1;
                }
            }
        }
    }
    let mut all = [(0u32, 0u32, 0u32); 2];
    println!(
        "{:<14} {:>4} | before acc1 acc2 | after acc1 acc2",
        "genre", "n"
    );
    for (g, v) in &table {
        for k in 0..2 {
            all[k].0 += v[k].0;
            all[k].1 += v[k].1;
            all[k].2 += v[k].2;
        }
        let p = |c: u32, n: u32| 100.0 * c as f64 / n.max(1) as f64;
        println!(
            "{g:<14} {:>4} | {:>5.1} {:>5.1} | {:>5.1} {:>5.1}",
            v[0].0,
            p(v[0].1, v[0].0),
            p(v[0].2, v[0].0),
            p(v[1].1, v[1].0),
            p(v[1].2, v[1].0)
        );
    }
    let p = |c: u32, n: u32| 100.0 * c as f64 / n.max(1) as f64;
    println!(
        "{:<14} {:>4} | {:>5.1} {:>5.1} | {:>5.1} {:>5.1}",
        "ALL",
        all[0].0,
        p(all[0].1, all[0].0),
        p(all[0].2, all[0].0),
        p(all[1].1, all[1].0),
        p(all[1].2, all[1].0)
    );
}
