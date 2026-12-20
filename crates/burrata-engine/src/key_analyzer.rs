//! App-side key detector binding. The providers crate defines `KeyAnalyzer`;
//! every caller that can reach key analysis receives this implementation
//! explicitly. Since the 2026-12-18 BPM/key rework this is the pure-Rust
//! tuning-corrected chroma detector in `burrata-tempo` (no native library).

use burrata_providers::media::KeyAnalyzer;
use std::sync::Arc;

pub struct NativeKeyAnalyzer;

impl KeyAnalyzer for NativeKeyAnalyzer {
    fn analyze(&self, samples: &[f32], sample_rate: u32) -> (i32, f64, f64) {
        CancellableKey(&|| true).analyze(samples, sample_rate)
    }
}

pub(crate) struct CancellableKey<'a>(pub &'a (dyn Fn() -> bool + Sync));
impl KeyAnalyzer for CancellableKey<'_> {
    fn analyze(&self, samples: &[f32], sample_rate: u32) -> (i32, f64, f64) {
        if sample_rate != burrata_providers::media::KEY_SAMPLE_RATE {
            return (-1, 0.0, 0.0);
        }
        match burrata_tempo::key::estimate_key_while(samples, &Default::default(), self.0) {
            // Enum compatible with the previous detector: 0 = A major, 1 = A minor, 2 = Bb major ...
            Some(key) => (
                ((i32::from(key.tonic) + 12 - 9) % 12) * 2 + i32::from(key.minor),
                key.fit,
                key.margin,
            ),
            None => (24, 0.0, 0.0),
        }
    }
}

pub fn native() -> Arc<dyn KeyAnalyzer> {
    Arc::new(NativeKeyAnalyzer)
}

/// These need the real detector, which providers tests do not link.
#[cfg(test)]
mod tests {
    use super::*;
    use burrata_providers::media::{self, estimate_key, estimate_key_with_diagnostics};

    #[test]
    fn key_estimate_accepts_tonal_audio_and_rejects_silence_and_clicks() {
        let sample_rate = media::KEY_SAMPLE_RATE as usize;
        let duration = sample_rate * 40;
        let chord = |frequencies: [f64; 3]| {
            (0..duration)
                .map(|index| {
                    let time = index as f64 / sample_rate as f64;
                    (frequencies
                        .iter()
                        .map(|frequency| (std::f64::consts::TAU * frequency * time).sin())
                        .sum::<f64>()
                        / 3.0) as f32
                })
                .collect::<Vec<_>>()
        };
        for (expected, frequencies) in [
            ("C", [130.8128, 164.8138, 196.0]),
            ("Am", [220.0, 261.6256, 329.6276]),
        ] {
            let samples = chord(frequencies);
            let (detected, diagnostics) =
                estimate_key_with_diagnostics(&NativeKeyAnalyzer, &samples);
            let detected =
                detected.unwrap_or_else(|| panic!("clear {expected} fixture should be classified"));
            assert_eq!(detected.key, expected, "{detected:?}");
            assert_eq!(detected.window_keys.iter().flatten().count(), 5);
            assert_eq!(diagnostics.windows.len(), 5);
            assert_eq!(diagnostics.consensus_key.as_deref(), Some(expected));
            assert_eq!(diagnostics.rejection_reason, None);
            assert!(diagnostics
                .whole_track
                .as_ref()
                .unwrap()
                .profile_fit
                .is_some());
        }

        let (silent_estimate, silent_diagnostics) =
            estimate_key_with_diagnostics(&NativeKeyAnalyzer, &vec![0.0; duration]);
        assert!(silent_estimate.is_none());
        assert_eq!(
            silent_diagnostics.rejection_reason,
            Some("whole_classifier_no_key")
        );
        assert_eq!(silent_diagnostics.windows.len(), 5);
        let silent_track = media::add_key_analysis(
            &burrata_core::models::Track::default(),
            silent_estimate,
            Some(silent_diagnostics),
            None,
        );
        assert!(silent_track.key.is_none());
        assert_eq!(
            silent_track.provenance["keyAnalysis"]["status"],
            "no_confident_estimate"
        );
        assert_eq!(
            silent_track.provenance["keyAnalysis"]["diagnostics"]["rejectionReason"],
            "whole_classifier_no_key"
        );
        let mut clicks = vec![0.0; duration];
        for offset in (0..duration).step_by(sample_rate / 2) {
            for (sample_index, sample) in clicks[offset..offset + 64].iter_mut().enumerate() {
                *sample = if sample_index % 2 == 0 { 0.8 } else { -0.8 };
            }
        }
        assert!(
            estimate_key(&NativeKeyAnalyzer, &clicks).is_none(),
            "percussion-only signal was labeled a key"
        );
    }

    #[test]
    fn overlapping_key_windows_support_twenty_second_tonal_tracks() {
        let sample_rate = media::KEY_SAMPLE_RATE as usize;
        let samples = (0..sample_rate * 20)
            .map(|index| {
                let time = index as f64 / sample_rate as f64;
                ([220.0, 261.6256, 329.6276]
                    .iter()
                    .map(|frequency| (std::f64::consts::TAU * frequency * time).sin())
                    .sum::<f64>()
                    / 3.0) as f32
            })
            .collect::<Vec<_>>();
        let (analysis, diagnostics) = estimate_key_with_diagnostics(&NativeKeyAnalyzer, &samples);
        let analysis =
            analysis.expect("20s sustained A minor exceeds the minimum analysis duration");
        assert_eq!(analysis.key, "Am");
        assert_eq!(analysis.window_keys.len(), 5);
        assert_eq!(diagnostics.rejection_reason, None);
        let (short, short_diagnostics) =
            estimate_key_with_diagnostics(&NativeKeyAnalyzer, &samples[..sample_rate * 10]);
        assert!(
            short.is_none(),
            "short track must not get five duplicate key votes"
        );
        assert_eq!(short_diagnostics.rejection_reason, Some("minimum_duration"));
    }
}
