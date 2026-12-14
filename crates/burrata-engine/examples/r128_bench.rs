//! Microbenchmark of the EBU R128 meter on 4 minutes of 44.1 kHz stereo PCM.
//!
//!   cargo run --release -p burrata-engine --example r128_bench
//!
//! Prints wall time per pass (median of several), the share of one core a
//! real-time stream would need, and the allocations made during a pass (a
//! counting global allocator; `new()` allocations are listed separately).

use burrata_engine::r128::R128Meter;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct Counting;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

/// Loud, dense, music-like material: several partials, a beat envelope and
/// broadband noise, soft-limited so true peaks are frequent.
fn music(rate: u32, seconds: f64) -> Vec<f32> {
    let frames = (f64::from(rate) * seconds) as usize;
    let mut out = Vec::with_capacity(frames * 2);
    let mut seed = 0x1234_5678_u32;
    for n in 0..frames {
        let t = n as f64 / f64::from(rate);
        let beat = (0.55 + 0.45 * (2.0 * std::f64::consts::PI * 2.0 * t).sin().abs()) as f32;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 1.0;
        let tone = |hz: f64, a: f32| a * (2.0 * std::f64::consts::PI * hz * t).sin() as f32;
        let left = beat * (tone(110.0, 0.5) + tone(440.0, 0.3) + tone(3300.0, 0.15)) + 0.12 * noise;
        let right =
            beat * (tone(110.0, 0.5) + tone(554.0, 0.3) + tone(2900.0, 0.15)) - 0.12 * noise;
        out.push((left * 1.2).tanh());
        out.push((right * 1.2).tanh());
    }
    out
}

fn main() {
    let rate = 44_100u32;
    let seconds = 240.0;
    let samples = music(rate, seconds);
    println!(
        "input: {seconds} s, {rate} Hz stereo, {} MB",
        samples.len() * 4 / 1_000_000
    );
    for (label, chunk_frames) in [
        ("256-frame callback batches", 256usize),
        ("4410-frame (100 ms) chunks", 4410),
    ] {
        let mut times = Vec::new();
        let (mut allocs, mut bytes, mut new_allocs) = (0, 0, 0);
        let mut last = None;
        for _ in 0..7 {
            let before = ALLOCATIONS.load(Ordering::Relaxed);
            let mut meter = R128Meter::new(rate, 2).unwrap();
            new_allocs = ALLOCATIONS.load(Ordering::Relaxed) - before;
            let before = (
                ALLOCATIONS.load(Ordering::Relaxed),
                BYTES.load(Ordering::Relaxed),
            );
            let start = Instant::now();
            for chunk in samples.chunks(chunk_frames * 2) {
                meter.push_interleaved(chunk, 1.0);
            }
            let elapsed = start.elapsed().as_secs_f64();
            allocs = ALLOCATIONS.load(Ordering::Relaxed) - before.0;
            bytes = BYTES.load(Ordering::Relaxed) - before.1;
            times.push(elapsed);
            last = Some((
                meter.integrated_lufs(),
                meter.true_peak_dbtp(),
                meter.block_count(),
            ));
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = times[times.len() / 2];
        println!(
            "{label}: median {:.1} ms (min {:.1}, max {:.1}) = {:.0}x real time = {:.3} % of one core at 1x; \
             allocations during pass: {allocs} ({bytes} bytes), at construction: {new_allocs}; result {:?}",
            median * 1e3,
            times[0] * 1e3,
            times[times.len() - 1] * 1e3,
            seconds / median,
            median / seconds * 100.0,
            last.unwrap()
        );
    }
}
