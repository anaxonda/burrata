//! Offline replay of the production poll cadence without linking audio backends.
#[path = "../../burrata-engine/src/live_bpm.rs"]
mod live;
use serde_json::json;
const RATE: usize = 22050;
fn main() {
    let root = std::env::args().nth(1).unwrap();
    for line in std::io::stdin().lines() {
        let row: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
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
        let start = std::time::Instant::now();
        for end in (RATE * 6..pcm.len()).step_by(RATE * 6) {
            polls.push(live::estimate_interleaved_pcm(
                &pcm[end.saturating_sub(12 * RATE)..end],
                RATE as u32,
                1,
            ));
        }
        let cost = start.elapsed().as_secs_f64();
        let a = burrata_tempo::analyze_tempo(&pcm);
        println!(
            "{}",
            json!({"id":id,"duration":pcm.len() as f64/RATE as f64,"cost":cost,"polls":polls,"grid":a.map(|g|g.cleaned_beats())})
        );
    }
}
