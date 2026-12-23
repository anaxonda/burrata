//! Level statistics shared by every waveform. No dependency on the decoder or
//! analysis stack, so `scripts/playback-core-audit` can import it unchanged.

use burrata_core::analysis_model::StreamWaveformBin;

/// Keep the sum of squares until the bin is published. In particular, merging
/// partial observations must weight each by its sample count.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LevelStats {
    min: f32,
    max: f32,
    energy: f64,
    count: u64,
}
impl LevelStats {
    pub(crate) fn push(slot: &mut Option<Self>, sample: f32) {
        let v = if sample.is_finite() {
            sample.clamp(-1., 1.)
        } else {
            0.
        };
        let b = slot.get_or_insert(Self {
            min: v,
            max: v,
            energy: 0.,
            count: 0,
        });
        b.min = b.min.min(v);
        b.max = b.max.max(v);
        b.energy += f64::from(v) * f64::from(v);
        b.count += 1;
    }
    pub(crate) fn merge(self, slot: &mut Option<Self>) {
        if let Some(b) = slot {
            b.min = b.min.min(self.min);
            b.max = b.max.max(self.max);
            b.energy += self.energy;
            b.count += self.count;
        } else {
            *slot = Some(self);
        }
    }
    pub(crate) fn finish(self) -> StreamWaveformBin {
        StreamWaveformBin {
            min: self.min,
            max: self.max,
            rms: Some((self.energy / self.count as f64).sqrt() as f32),
        }
    }
}

#[test]
fn equal_peaks_preserve_distinct_rms_after_merging() {
    let mut quiet = None;
    let mut loud = None;
    for i in 0..100 {
        LevelStats::push(&mut quiet, if i < 2 { 1. } else { 0. });
        LevelStats::push(&mut loud, 1.);
    }
    let q = quiet.unwrap().finish();
    let l = loud.unwrap().finish();
    assert_eq!(q.max, l.max);
    assert!(q.rms.unwrap() < l.rms.unwrap() / 5.);
    loud.unwrap().merge(&mut quiet);
    assert!((quiet.unwrap().finish().rms.unwrap() - 0.51_f32.sqrt()).abs() < 1e-6);
    let legacy: StreamWaveformBin = serde_json::from_str(r#"{"min":-1,"max":1}"#).unwrap();
    assert_eq!(legacy.rms, None);
}
