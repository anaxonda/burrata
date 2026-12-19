//! Output buffer policy: keep local sinks low-latency, give network/virtual
//! sinks (AirPlay bridges, null sinks captured by another process, Snapcast,
//! combined/loopback nodes) a larger device buffer so scheduling hiccups in the
//! capturing process do not become audible gaps.
//!
//! Detection is Linux/PipeWire(-pulse) only for now; other platforms report
//! `Local` and keep their defaults (see docs/api-improvements.md).

use burrata_core::models::OutputBufferMode;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Large buffer target: about 340-370 ms at 44.1/48 kHz.
pub const LARGE_BUFFER_FRAMES: u32 = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkKind {
    Local,
    Network,
}

static MODE: AtomicU8 = AtomicU8::new(0);
static UNDERRUNS: AtomicU64 = AtomicU64::new(0);
static BUFFER_FRAMES: AtomicU32 = AtomicU32::new(0);
static BUFFER_RATE: AtomicU32 = AtomicU32::new(0);
static LARGE_ACTIVE: AtomicU8 = AtomicU8::new(0);
static SINK_NETWORK: AtomicU8 = AtomicU8::new(0);

pub fn set_mode(mode: OutputBufferMode) {
    MODE.store(
        match mode {
            OutputBufferMode::Automatic => 0,
            OutputBufferMode::Low => 1,
            OutputBufferMode::Large => 2,
        },
        Ordering::Relaxed,
    );
}

pub fn mode() -> OutputBufferMode {
    match MODE.load(Ordering::Relaxed) {
        1 => OutputBufferMode::Low,
        2 => OutputBufferMode::Large,
        _ => OutputBufferMode::Automatic,
    }
}

/// Whether the large buffer applies for this mode and sink.
pub fn wants_large_buffer(mode: OutputBufferMode, sink: SinkKind) -> bool {
    match mode {
        OutputBufferMode::Large => true,
        OutputBufferMode::Low => false,
        OutputBufferMode::Automatic => sink == SinkKind::Network,
    }
}

/// Power-of-two frame count for the device buffer, or `None` to keep the
/// backend default.
pub fn buffer_frames(mode: OutputBufferMode, sink: SinkKind) -> Option<u32> {
    wants_large_buffer(mode, sink).then_some(LARGE_BUFFER_FRAMES)
}

pub fn record_underrun() {
    UNDERRUNS.fetch_add(1, Ordering::Relaxed);
}

pub fn underrun_count() -> u64 {
    UNDERRUNS.load(Ordering::Relaxed)
}

/// Record what the open sink actually uses. `frames == None` is the default.
pub fn record_open(frames: Option<u32>, sample_rate: u32, sink: SinkKind) {
    BUFFER_FRAMES.store(frames.unwrap_or(0), Ordering::Relaxed);
    BUFFER_RATE.store(sample_rate, Ordering::Relaxed);
    LARGE_ACTIVE.store(u8::from(frames.is_some()), Ordering::Relaxed);
    SINK_NETWORK.store(u8::from(sink == SinkKind::Network), Ordering::Relaxed);
}

/// Extra output latency (seconds) that the consumed-sample clock runs ahead of
/// the audible position, beyond the default buffer. Zero for the default
/// buffer so existing local behavior is unchanged.
pub fn extra_latency_seconds() -> f64 {
    let frames = BUFFER_FRAMES.load(Ordering::Relaxed);
    let rate = BUFFER_RATE.load(Ordering::Relaxed);
    if frames == 0 || rate == 0 {
        0.0
    } else {
        f64::from(frames) / f64::from(rate)
    }
}

/// Compensate a consumed-sample position for the large device buffer.
pub fn audible_position(consumed: f64, base: f64, latency_seconds: f64) -> f64 {
    (consumed - latency_seconds).max(base.min(consumed))
}

pub fn status() -> Value {
    let latency = extra_latency_seconds();
    json!({
        "mode": mode(),
        "sinkKind": if SINK_NETWORK.load(Ordering::Relaxed) == 1 { "network" } else { "local" },
        "largeBufferActive": LARGE_ACTIVE.load(Ordering::Relaxed) == 1,
        "bufferFrames": BUFFER_FRAMES.load(Ordering::Relaxed),
        "bufferLatencyMs": (latency * 1000.0).round(),
        "underrunCount": underrun_count(),
    })
}

const NETWORK_NAME_HINTS: &[&str] = &[
    "raop",
    "airplay",
    "snapcast",
    "snapclient",
    "sonos",
    "chromecast",
    "dlna",
    "upnp",
    "roc_",
    "rtp_",
    "rtp-",
    "tunnel",
    "squeezelite",
    "null_sink",
    "null-sink",
    "sink_null",
    "loopback",
];

/// Classify one PulseAudio/PipeWire sink from its name and properties.
pub fn classify_sink(name: &str, properties: &serde_json::Map<String, Value>) -> SinkKind {
    let text = |key: &str| {
        properties
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let api = text("device.api");
    if matches!(api.as_str(), "raop" | "airplay" | "tunnel") {
        return SinkKind::Network;
    }
    if text("node.virtual") == "true" || text("factory.name") == "support.null-audio-sink" {
        return SinkKind::Network;
    }
    let haystack = [
        name.to_ascii_lowercase(),
        text("node.name"),
        text("node.description"),
        text("device.description"),
    ];
    if haystack
        .iter()
        .any(|value| NETWORK_NAME_HINTS.iter().any(|hint| value.contains(hint)))
    {
        return SinkKind::Network;
    }
    SinkKind::Local
}

/// Classify the default sink from `pactl --format=json list sinks` output and
/// the `pactl get-default-sink` name.
pub fn classify_default_sink(sinks_json: &str, default_name: &str) -> SinkKind {
    let Ok(Value::Array(sinks)) = serde_json::from_str::<Value>(sinks_json) else {
        return SinkKind::Local;
    };
    let default_name = default_name.trim();
    sinks
        .iter()
        .find(|sink| sink["name"].as_str() == Some(default_name))
        .map(|sink| {
            let empty = serde_json::Map::new();
            classify_sink(
                default_name,
                sink["properties"].as_object().unwrap_or(&empty),
            )
        })
        .unwrap_or(SinkKind::Local)
}

/// Detect whether the system default sink is a network/virtual one. Local on
/// any failure, on a hung audio server (bounded wait) and on non-Linux.
pub fn detect_default_sink() -> SinkKind {
    #[cfg(target_os = "linux")]
    {
        use std::{process::Command, sync::mpsc, time::Duration};
        fn run(args: &'static [&'static str]) -> Option<String> {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let output = Command::new("pactl").args(args).output().ok();
                let _ = tx.send(output);
            });
            let output = rx.recv_timeout(Duration::from_millis(1500)).ok()??;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        }
        let (Some(name), Some(sinks)) = (
            run(&["get-default-sink"]),
            run(&["--format=json", "list", "sinks"]),
        ) else {
            return SinkKind::Local;
        };
        classify_default_sink(&sinks, &name)
    }
    #[cfg(not(target_os = "linux"))]
    {
        SinkKind::Local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn automatic_enlarges_only_network_sinks() {
        use OutputBufferMode::*;
        assert_eq!(buffer_frames(Automatic, SinkKind::Local), None);
        assert_eq!(
            buffer_frames(Automatic, SinkKind::Network),
            Some(LARGE_BUFFER_FRAMES)
        );
        assert_eq!(buffer_frames(Low, SinkKind::Network), None);
        assert_eq!(
            buffer_frames(Large, SinkKind::Local),
            Some(LARGE_BUFFER_FRAMES)
        );
    }

    #[test]
    fn large_buffer_is_200_to_400_ms_at_common_rates() {
        for rate in [44_100.0, 48_000.0] {
            let ms = f64::from(LARGE_BUFFER_FRAMES) / rate * 1000.0;
            assert!((200.0..=400.0).contains(&ms), "{ms}");
        }
    }

    #[test]
    fn classifies_airplay_null_and_virtual_sinks_as_network() {
        assert_eq!(
            classify_sink(
                "airplay_paired_449194eb",
                &props(json!({"device.api": "alsa"}))
            ),
            SinkKind::Network
        );
        assert_eq!(
            classify_sink("x", &props(json!({"device.api": "raop"}))),
            SinkKind::Network
        );
        assert_eq!(
            classify_sink(
                "x",
                &props(json!({"factory.name": "support.null-audio-sink"}))
            ),
            SinkKind::Network
        );
        assert_eq!(
            classify_sink("x", &props(json!({"node.virtual": "true"}))),
            SinkKind::Network
        );
    }

    #[test]
    fn real_hardware_sinks_stay_local() {
        assert_eq!(
            classify_sink(
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
                &props(json!({"device.api": "alsa", "device.bus": "pci",
                    "node.description": "Built-in Audio Analog Stereo"}))
            ),
            SinkKind::Local
        );
        assert_eq!(
            classify_sink(
                "bluez_output.AA_BB.1",
                &props(json!({"device.api": "bluez5", "device.description": "Headphones"}))
            ),
            SinkKind::Local
        );
    }

    #[test]
    fn default_sink_is_looked_up_by_name_and_garbage_is_local() {
        let sinks = json!([
            {"name": "alsa_output.analog", "properties": {"device.api": "alsa"}},
            {"name": "airplay_living", "properties": {"device.api": "alsa"}}
        ])
        .to_string();
        assert_eq!(
            classify_default_sink(&sinks, "airplay_living\n"),
            SinkKind::Network
        );
        assert_eq!(
            classify_default_sink(&sinks, "alsa_output.analog"),
            SinkKind::Local
        );
        assert_eq!(classify_default_sink(&sinks, "missing"), SinkKind::Local);
        assert_eq!(classify_default_sink("not json", "x"), SinkKind::Local);
    }

    #[test]
    fn audible_position_subtracts_latency_without_going_below_the_start() {
        assert!((audible_position(10.0, 0.0, 0.37) - 9.63).abs() < 1e-9);
        assert_eq!(audible_position(0.2, 0.0, 0.37), 0.0);
        // After a seek to 30 s the clock starts at the seek base.
        assert_eq!(audible_position(30.1, 30.0, 0.37), 30.0);
        assert_eq!(audible_position(5.0, 0.0, 0.0), 5.0);
    }
}
