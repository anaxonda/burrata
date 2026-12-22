//! Linux process CPU for 40 six-second polls on sparse 48 kHz stereo.
#[cfg(not(test))]
#[path = "../../burrata-engine/src/live_bpm.rs"]
mod live;
#[cfg(not(test))]
fn ticks() -> u64 {
    std::fs::read_to_string("/proc/self/stat")
        .unwrap()
        .split_whitespace()
        .skip(13)
        .take(2)
        .map(|x| x.parse::<u64>().unwrap())
        .sum()
}
#[cfg(not(test))]
fn main() {
    let x: Vec<f32> = (0..48000 * 12 * 2)
        .map(|i| {
            if i % 48000 < 1200 {
                (i as f32 * 0.01).sin()
            } else {
                0.
            }
        })
        .collect();
    let t = ticks();
    for _ in 0..40 {
        std::hint::black_box(live::estimate_interleaved_pcm(&x, 48000, 2).unwrap());
    }
    println!("CPU ticks for 240 seconds of playback: {}", ticks() - t);
}
