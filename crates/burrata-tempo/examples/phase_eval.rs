//! Offline replay of the production poll cadence without linking audio backends.
#[path = "phase_eval/kernels.rs"]
mod kernels;
#[cfg(not(test))]
#[path = "../../burrata-engine/src/live_bpm.rs"]
mod live;
use serde_json::json;
const RATE: usize = 22050;
#[cfg(not(test))]
fn main() {
    let root = std::env::args().nth(1).unwrap();
    let variant = std::env::args().nth(2).unwrap_or_default();
    #[cfg(not(feature = "phase-eval"))]
    assert_ne!(
        variant, "trailing",
        "trailing mode requires --features phase-eval"
    );
    for line in std::io::stdin().lines() {
        let cpu = || {
            std::fs::read_to_string("/proc/thread-self/schedstat")
                .ok()
                .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
                .unwrap_or_default()
                * 1e-9
        };
        let row: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        #[cfg(feature = "phase-eval")]
        if variant == "activation" {
            let a: Vec<f32> = serde_json::from_value(row["activation"].clone()).unwrap();
            let t = cpu();
            let beats = burrata_tempo::tempo::fit_activation(&a);
            println!("{}", json!({"beats":beats,"cost":cpu()-t}));
            continue;
        }
        let id = row["id"].as_str().unwrap();
        let pcm: Vec<f32> = if let Some(events) = row["events"].as_array() {
            let mut x = vec![0.; RATE * 60];
            for ev in events {
                let [start, amp, hz, attack, tail]: [f64; 5] =
                    serde_json::from_value(ev.clone()).unwrap();
                for (i, v) in x
                    .iter_mut()
                    .skip((start * RATE as f64) as usize)
                    .take(RATE / 2)
                    .enumerate()
                {
                    let t = i as f64 / RATE as f64;
                    *v += (amp
                        * (1. - (-t / attack).exp())
                        * (-t / tail).exp()
                        * (std::f64::consts::TAU * hz * t).sin()) as f32;
                }
            }
            x
        } else {
            std::fs::read(format!("{root}/pcm/{id}.raw"))
                .unwrap()
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.)
                .collect()
        };
        let mut polls = vec![];
        if variant == "contrast" {
            let mut mask = vec![false];
            for end in (RATE * 9..pcm.len()).step_by(RATE * 3) {
                let x =
                    burrata_tempo::onset::onset_strength(&pcm[end.saturating_sub(12 * RATE)..end])
                        .combined;
                let avg = x.iter().sum::<f32>() / x.len() as f32;
                mask.push(
                    x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 / (avg * avg + 1e-6) < 4.,
                );
            }
            println!("{}", json!(mask));
            continue;
        }
        if variant == "production" {
            let start = cpu();
            let mut tracker = live::RollingBpm::default();
            let mut observations = Vec::new();
            for end in (RATE * 6..pcm.len()).step_by(RATE * 3) {
                let block = &pcm[end.saturating_sub(12 * RATE)..end];
                let owner = live::WindowOwner {
                    rate: RATE as u32,
                    channels: 1,
                    ..Default::default()
                };
                let fit = (end >= 8 * RATE)
                    .then(|| tracker.estimate(owner, end as u64, block))
                    .flatten();
                let estimate =
                    fit.or_else(|| live::estimate_interleaved_pcm(block, RATE as u32, 1));
                observations.push(estimate.map(|e| {
                    let mut value = json!(e);
                    value["trailingGrid"] = json!(fit.is_some());
                    value
                }));
            }
            let cost = cpu() - start;
            println!(
                "{}",
                json!({"id":id,"duration":pcm.len() as f64/RATE as f64,"window":12,"cadence":3,"cost":cost,"polls":observations})
            );
            continue;
        }
        #[cfg(feature = "phase-eval")]
        if variant == "trailing" {
            for seconds in [12, 20, 30] {
                for cadence in [2, 3, 6] {
                    let start = cpu();
                    let mut history = burrata_tempo::trailing::History::default();
                    let mut observations = Vec::new();
                    let mut cursor = 0;
                    for end in (RATE * 6..pcm.len()).step_by(RATE * cadence) {
                        let fit = history.push(&pcm[cursor..end], seconds);
                        cursor = end;
                        let e = fit
                            .map(|(bpm, age, confidence)| live::LiveBpmEstimate {
                                bpm,
                                confidence,
                                beat_phase_confidence: Some(confidence),
                                last_beat_ago_ms: Some(age),
                                window_seconds: seconds.min(end / RATE) as f64,
                                related_tempo_alternative_bpm: None,
                            })
                            .or_else(|| {
                                live::estimate_interleaved_pcm(
                                    &pcm[end.saturating_sub(12 * RATE)..end],
                                    RATE as u32,
                                    1,
                                )
                            });
                        observations.push(e);
                    }
                    let cost = cpu() - start;
                    println!(
                        "{}",
                        json!({"id":id,"duration":pcm.len() as f64/RATE as f64,"window":seconds,"cadence":cadence,"cost":cost,"polls":observations})
                    );
                }
            }
            continue;
        }
        let start = cpu();
        for end in (RATE * 6..pcm.len()).step_by(RATE * 6) {
            let chunk = &pcm[end.saturating_sub(12 * RATE)..end];
            if variant == "harmonic" {
                polls.push(kernels::harmonic(chunk));
                continue;
            }
            let mut estimate = live::estimate_interleaved_pcm(chunk, RATE as u32, 1);
            if let Some(e) = &mut estimate {
                if variant == "energy" || variant == "mel" {
                    let (x, delay) = if variant == "mel" {
                        (kernels::flux(chunk), -0.006)
                    } else {
                        (live::multiband_onsets(chunk, RATE as u32, 1, 220), 0.012)
                    };
                    if let Some((bpm, ago, conf)) =
                        kernels::plp(&x, 220. / RATE as f64, e.bpm, delay)
                    {
                        e.bpm = bpm;
                        e.last_beat_ago_ms =
                            Some(ago + (chunk.len() % 220) as f64 * 1000. / RATE as f64);
                        e.beat_phase_confidence = Some(conf);
                    }
                }
            }
            polls.push(estimate);
        }
        let cost = cpu() - start;
        let grid_start = cpu();
        let a = burrata_tempo::analyze_tempo(&pcm);
        println!(
            "{}",
            json!({"id":id,"duration":pcm.len() as f64/RATE as f64,"cost":cost,"gridCost":cpu()-grid_start,"confidence":a.as_ref().map(|g|g.confidence),"downbeat":a.as_ref().map(|g|g.downbeat_confidence),"polls":polls,"grid":a.map(|g|g.cleaned_beats())})
        );
    }
}
