//! Real-time cost of passive stream loudness measurement.
//!
//!   stream_loudness_realtime <off|drain|on> [seconds]
//!
//! A paced writer pushes 44.1 kHz stereo PCM through the real `PcmTap` exactly
//! like the output callback (per-sample `push_with_position`, 441 frames every
//! 10 ms, wall-clock paced). Modes:
//!   off    no subscriber (tap only)
//!   drain  a subscriber that receives every batch and discards it (the
//!          fan-out cost any passive analysis pays)
//!   on     the stream loudness measurement fed from the subscriber
//! Prints this process's CPU seconds (utime+stime) and RSS at the end.

use burrata_engine::{
    pcm_tap::{PcmTap, PcmTapEvent},
    stream_loudness::StreamMeasurement,
};
use std::time::{Duration, Instant};

fn proc_status(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|line| line.starts_with(key))
        .and_then(|line| line.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
    let fields: Vec<&str> = after.split_whitespace().collect();
    let ticks: f64 = fields
        .get(11)
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
        + fields
            .get(12)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
    ticks / 100.0
}

fn loop_audio(rate: u32) -> Vec<f32> {
    let frames = rate as usize * 10;
    let mut out = Vec::with_capacity(frames * 2);
    let mut seed = 7u32;
    for n in 0..frames {
        let t = n as f64 / f64::from(rate);
        let beat = (0.55 + 0.45 * (2.0 * std::f64::consts::PI * 2.0 * t).sin().abs()) as f32;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 1.0;
        let tone = |hz: f64, a: f32| a * (2.0 * std::f64::consts::PI * hz * t).sin() as f32;
        let l = beat * (tone(110.0, 0.5) + tone(440.0, 0.3) + tone(3300.0, 0.15)) + 0.12 * noise;
        let r = beat * (tone(110.0, 0.5) + tone(554.0, 0.3) + tone(2900.0, 0.15)) - 0.12 * noise;
        out.push((l * 1.2).tanh() * 0.5);
        out.push((r * 1.2).tanh() * 0.5);
    }
    out
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "on".into());
    let seconds: f64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(240.0);
    let rate = 44_100u32;
    let audio = loop_audio(rate);
    let tap = PcmTap::new();
    let generation = 1u64;
    let mut writer = tap.writer(generation, rate, 2);
    let consumer = if mode == "off" {
        None
    } else {
        let mut subscription = tap.subscribe_until_verified_end(generation, 512).unwrap();
        let measure = mode == "on";
        Some(tokio::spawn(async move {
            let mut measurement = StreamMeasurement::new();
            let mut batches = 0u64;
            while let Some(event) = subscription.recv().await {
                match event {
                    PcmTapEvent::Samples {
                        sample_rate,
                        channels,
                        start_position_seconds: Some(start),
                        end_position_seconds: Some(end),
                        samples,
                        applied_gain,
                        ..
                    } => {
                        batches += 1;
                        if measure {
                            measurement.push(
                                sample_rate,
                                channels,
                                start,
                                end,
                                &samples,
                                applied_gain,
                            );
                        }
                    }
                    PcmTapEvent::Gap { .. } if measure => measurement.discontinuity(),
                    PcmTapEvent::VerifiedEnd { .. } => break,
                    _ => {}
                }
            }
            (batches, measurement.heard_seconds())
        }))
    };
    let cpu_before = cpu_seconds();
    let started = Instant::now();
    let callback_frames = 441usize;
    let total_callbacks = (seconds * 100.0) as usize;
    let mut cursor = 0usize;
    let mut position_frames = 0u64;
    for callback in 0..total_callbacks {
        for _ in 0..callback_frames {
            for channel in 0..2 {
                writer.set_applied_gain(Some(1.0));
                let position = position_frames as f64 / f64::from(rate);
                writer.push_with_position(
                    audio[cursor * 2 + channel],
                    Some(position + 1.0 / f64::from(rate)),
                );
            }
            cursor = (cursor + 1) % (audio.len() / 2);
            position_frames += 1;
        }
        let due = started + Duration::from_millis((callback as u64 + 1) * 10);
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
    }
    drop(writer);
    let _ = tap.mark_verified_end(generation, seconds);
    let result = match consumer {
        Some(handle) => tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .ok()
            .and_then(|r| r.ok()),
        None => None,
    };
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu_before;
    println!(
        "mode={mode} audio={seconds}s wall={wall:.1}s cpu={cpu:.2}s ({:.3}% of one core) VmHWM={} MB VmRSS={} MB consumer={result:?}",
        cpu / wall * 100.0,
        proc_status("VmHWM:") / 1024,
        proc_status("VmRSS:") / 1024,
    );
}
