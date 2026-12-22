//! What the "Beat detection" setting runs, and when live analysis is needed.

use crate::live_bpm::{estimate_interleaved_pcm, LiveBpmEstimate, RollingBpm, WindowOwner};
use burrata_core::models::{BeatDetectionMode, Settings};

/// Live analysis needed right now. `tempo` carries the method to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveDemand {
    pub tempo: Option<BeatDetectionMode>,
    pub key: bool,
}

impl LiveDemand {
    pub fn is_empty(self) -> bool {
        self.tempo.is_none() && !self.key
    }
}

/// `beats` says a beat view is open. The BPM number alone uses the light method.
pub fn live_demand(settings: &Settings, beats: bool) -> LiveDemand {
    let mode = settings.beat_detection_mode;
    let tempo = if beats && mode != BeatDetectionMode::Off {
        Some(mode)
    } else {
        settings
            .live_bpm_enabled
            .then_some(BeatDetectionMode::Light)
    };
    LiveDemand {
        tempo,
        key: settings.live_key_enabled,
    }
}

/// Tempo and beat position of the latest window; the flag marks a fitted grid.
pub(crate) fn detect_live_tempo(
    mode: BeatDetectionMode,
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> (Option<LiveBpmEstimate>, bool) {
    match mode {
        BeatDetectionMode::Off => (None, false),
        BeatDetectionMode::Light => light_tempo(history, owner, received, samples),
        BeatDetectionMode::Accurate => accurate_tempo(history, owner, received, samples),
    }
}

/// Where the small beat model plugs in. TODO: not integrated, so this runs the
/// light method.
fn accurate_tempo(
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> (Option<LiveBpmEstimate>, bool) {
    light_tempo(history, owner, received, samples)
}

fn light_tempo(
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> (Option<LiveBpmEstimate>, bool) {
    let (rate, channels) = (owner.rate, owner.channels);
    let fit = history.estimate(owner, received, samples);
    let trailing_grid = fit.is_some();
    let bpm = fit.or_else(|| estimate_interleaved_pcm(samples, rate, channels));
    (bpm, trailing_grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_analysis_runs_only_for_what_is_asked() {
        use BeatDetectionMode::{Accurate, Light, Off};
        let demand = |bpm, key, mode, beats| {
            let settings = Settings {
                live_bpm_enabled: bpm,
                live_key_enabled: key,
                beat_detection_mode: mode,
                ..Settings::default()
            };
            let demand = live_demand(&settings, beats);
            (demand.tempo, demand.key)
        };
        // Nothing shown and no beat view: nothing runs, whatever the mode.
        assert_eq!(demand(false, false, Accurate, false), (None, false));
        // Key only never runs tempo; BPM only never runs key.
        assert_eq!(demand(false, true, Accurate, false), (None, true));
        assert_eq!(demand(true, false, Accurate, false), (Some(Light), false));
        assert_eq!(
            demand(false, false, Accurate, true),
            (Some(Accurate), false)
        );
        assert_eq!(demand(false, false, Light, true), (Some(Light), false));
        // Off: a beat view adds nothing, the BPM number still works.
        assert_eq!(demand(false, false, Off, true), (None, false));
        assert_eq!(demand(true, false, Off, true), (Some(Light), false));
    }
}
