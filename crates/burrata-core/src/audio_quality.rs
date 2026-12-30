//! The unified "Audio quality" choice for streaming: one place that turns the owner's settings
//! into a target, decides which lossless tier a source may be asked for, and explains a downgrade.
//! Format scoring itself stays in [`crate::audio_format_rank`].

use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    RwLock,
};

static ON_MOBILE_DATA: AtomicBool = AtomicBool::new(false);
// Unknown Android connectivity must never authorize an album download.
#[cfg(target_os = "android")]
pub static BACKGROUND: std::sync::LazyLock<tokio::sync::watch::Sender<(bool, bool, i64)>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel((true, true, 0)).0);

#[cfg(target_os = "android")]
pub static UNMETERED_NOW: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_background_conditions(metered: bool, saver: bool, network: i64) {
    BACKGROUND.send_if_modified(|state| {
        let next = (metered, saver, network);
        let changed = *state != next;
        *state = next;
        changed
    });
}

static CURRENT: RwLock<Option<QualityConfig>> = RwLock::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QualityConfig {
    quality: StreamingQuality,
    mobile: Option<StreamingQuality>,
    fallback: QualityFallback,
    cap: HiResCap,
}

/// The Android bridge reports whether the active network is metered mobile data.
pub fn set_on_mobile_data(on: bool) {
    ON_MOBILE_DATA.store(on, Ordering::Relaxed);
}

/// Remember the owner's choice for code that has no settings at hand (format selection, playback
/// info). Called whenever settings are loaded or saved.
pub fn apply_settings(settings: &crate::models::Settings) {
    if let Ok(mut current) = CURRENT.write() {
        *current = Some(QualityConfig {
            quality: settings.streaming_quality,
            mobile: settings.streaming_quality_mobile,
            fallback: settings.streaming_quality_fallback,
            cap: settings.hi_res_cap,
        });
    }
    crate::audio_format_rank::set_lossy_cap_kbps(current_target().lossy_bitrate_cap_kbps());
}

pub fn current_target() -> QualityTarget {
    let config = CURRENT.read().ok().and_then(|current| *current);
    match config {
        Some(c) => QualityTarget::resolve(
            c.quality,
            c.mobile,
            ON_MOBILE_DATA.load(Ordering::Relaxed),
            c.fallback,
            c.cap,
        ),
        None => QualityTarget::resolve(
            StreamingQuality::Best,
            None,
            false,
            QualityFallback::AllowLower,
            HiResCap::None,
        ),
    }
}

impl QualityTarget {
    pub fn from_settings(settings: &crate::models::Settings) -> Self {
        Self::resolve(
            settings.streaming_quality,
            settings.streaming_quality_mobile,
            ON_MOBILE_DATA.load(Ordering::Relaxed),
            settings.streaming_quality_fallback,
            settings.hi_res_cap,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum StreamingQuality {
    /// Highest available, including hi-res lossless (subject to the hi-res cap).
    #[default]
    Best,
    /// Lossless at CD quality or the hi-res cap, never larger.
    LosslessMax,
    /// Lossy, high bitrate: lossless sources are not requested.
    High,
    /// Smallest acceptable streams.
    DataSaver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum QualityFallback {
    /// Play a lower quality when the wanted one is not available (and say so).
    #[default]
    AllowLower,
    /// Skip a source that cannot deliver the wanted quality and try the next one.
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum HiResCap {
    /// No cap: hi-res lossless may be requested at any rate.
    #[default]
    None,
    /// 24-bit / 96 kHz at most.
    Hires96,
    /// CD quality (16-bit, up to 48 kHz) at most.
    Cd,
}

impl HiResCap {
    pub fn max_sample_rate_hz(self) -> Option<u32> {
        match self {
            Self::None => None,
            Self::Hires96 => Some(96_000),
            Self::Cd => Some(48_000),
        }
    }
    pub fn max_bit_depth(self) -> Option<u32> {
        (self == Self::Cd).then_some(16)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityTarget {
    pub quality: StreamingQuality,
    pub fallback: QualityFallback,
    pub hi_res_cap: HiResCap,
}

/// Lossless tier a lossless-capable source (Monochrome) should be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LosslessTier {
    /// Do not ask: lossless was not wanted.
    NotWanted,
    Lossless,
    HiRes,
}

impl QualityTarget {
    /// `mobile_quality` replaces the main choice while on mobile data.
    pub fn resolve(
        quality: StreamingQuality,
        mobile_quality: Option<StreamingQuality>,
        on_mobile_data: bool,
        fallback: QualityFallback,
        hi_res_cap: HiResCap,
    ) -> Self {
        Self {
            quality: if on_mobile_data {
                mobile_quality.unwrap_or(quality)
            } else {
                quality
            },
            fallback,
            hi_res_cap,
        }
    }

    pub fn lossless_tier(self) -> LosslessTier {
        match self.quality {
            StreamingQuality::Best if self.hi_res_cap != HiResCap::Cd => LosslessTier::HiRes,
            StreamingQuality::Best | StreamingQuality::LosslessMax => LosslessTier::Lossless,
            StreamingQuality::High | StreamingQuality::DataSaver => LosslessTier::NotWanted,
        }
    }

    pub fn wants_lossless(self) -> bool {
        self.lossless_tier() != LosslessTier::NotWanted
    }

    /// Upper bound for lossy streams in kbps (effective, before codec efficiency), if any.
    pub fn lossy_bitrate_cap_kbps(self) -> Option<f64> {
        (self.quality == StreamingQuality::DataSaver).then_some(96.0)
    }

    /// A delivered hi-res stream exceeds the owner's cap.
    pub fn exceeds_cap(self, sample_rate_hz: Option<u32>, bit_depth: Option<u32>) -> bool {
        self.hi_res_cap
            .max_sample_rate_hz()
            .is_some_and(|max| sample_rate_hz.is_some_and(|rate| rate > max))
            || self
                .hi_res_cap
                .max_bit_depth()
                .is_some_and(|max| bit_depth.is_some_and(|depth| depth > max))
    }

    /// Plain-language note for playback info when what is playing is below what was asked, or
    /// `None` when the target is met. `bitrate_kbps` is the delivered bitrate when known.
    pub fn downgrade_note(
        self,
        codec: &str,
        lossless: bool,
        bitrate_kbps: Option<f64>,
    ) -> Option<String> {
        let delivered = if lossless {
            codec.to_ascii_uppercase()
        } else {
            match bitrate_kbps.filter(|b| *b > 0.0) {
                Some(kbps) => format!("{} {:.0}", codec.to_ascii_uppercase(), kbps),
                None => codec.to_ascii_uppercase(),
            }
        };
        match self.quality {
            StreamingQuality::Best | StreamingQuality::LosslessMax if !lossless => Some(format!(
                "Lossless unavailable from this source — playing {delivered}"
            )),
            StreamingQuality::DataSaver
                if lossless || bitrate_kbps.is_some_and(|kbps| kbps > 160.0) =>
            {
                Some(format!(
                    "Higher than your data-saver choice: this source only has {delivered}"
                ))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(quality: StreamingQuality, cap: HiResCap) -> QualityTarget {
        QualityTarget::resolve(quality, None, false, QualityFallback::AllowLower, cap)
    }

    #[test]
    fn best_asks_for_hi_res_unless_capped_at_cd() {
        assert_eq!(
            target(StreamingQuality::Best, HiResCap::None).lossless_tier(),
            LosslessTier::HiRes
        );
        assert_eq!(
            target(StreamingQuality::Best, HiResCap::Hires96).lossless_tier(),
            LosslessTier::HiRes
        );
        assert_eq!(
            target(StreamingQuality::Best, HiResCap::Cd).lossless_tier(),
            LosslessTier::Lossless
        );
        assert_eq!(
            target(StreamingQuality::LosslessMax, HiResCap::None).lossless_tier(),
            LosslessTier::Lossless
        );
        assert_eq!(
            target(StreamingQuality::High, HiResCap::None).lossless_tier(),
            LosslessTier::NotWanted
        );
    }

    #[test]
    fn mobile_data_uses_its_own_choice() {
        let t = QualityTarget::resolve(
            StreamingQuality::Best,
            Some(StreamingQuality::DataSaver),
            true,
            QualityFallback::Skip,
            HiResCap::None,
        );
        assert_eq!(t.quality, StreamingQuality::DataSaver);
        assert_eq!(t.lossy_bitrate_cap_kbps(), Some(96.0));
        let wifi = QualityTarget { ..t };
        assert_eq!(
            QualityTarget::resolve(
                StreamingQuality::Best,
                Some(StreamingQuality::DataSaver),
                false,
                wifi.fallback,
                wifi.hi_res_cap
            )
            .quality,
            StreamingQuality::Best
        );
    }

    #[test]
    fn caps_and_notes() {
        let t = target(StreamingQuality::Best, HiResCap::Hires96);
        assert!(t.exceeds_cap(Some(192_000), Some(24)));
        assert!(!t.exceeds_cap(Some(96_000), Some(24)));
        assert!(target(StreamingQuality::Best, HiResCap::Cd).exceeds_cap(Some(44_100), Some(24)));
        assert_eq!(
            t.downgrade_note("aac", false, Some(256.0)).as_deref(),
            Some("Lossless unavailable from this source — playing AAC 256")
        );
        assert_eq!(t.downgrade_note("flac", true, None), None);
        assert!(target(StreamingQuality::DataSaver, HiResCap::None)
            .downgrade_note("flac", true, None)
            .is_some());
        assert_eq!(
            target(StreamingQuality::High, HiResCap::None).downgrade_note(
                "aac",
                false,
                Some(128.0)
            ),
            None
        );
    }
}
