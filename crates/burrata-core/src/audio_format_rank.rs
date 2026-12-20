//! One shared, explicit ranking for choosing a streamed audio format.
//!
//! Streaming providers (YouTube first) offer several encodings of the same
//! recording. The rule is: lossless above everything; otherwise compare the
//! *effective* bitrate (bitrate scaled by how efficient the codec is), and
//! only consider codecs the playing engine can decode on this platform.
//!
//! Opus at 128 kbps is roughly as transparent as AAC-LC at 160 kbps, which is
//! why YouTube's itag 251 (Opus, ~130-160 kbps) beats itag 140 (AAC-LC,
//! ~128 kbps) and loses only to a high-bitrate AAC such as itag 141 (256 kbps).

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecFamily {
    Lossless,
    Opus,
    Vorbis,
    Aac,
    Mp3,
    Other,
}

impl CodecFamily {
    /// Classify a yt-dlp/ffprobe codec name (`opus`, `mp4a.40.2`, `flac`, ...).
    pub fn from_codec(codec: &str) -> Self {
        let c = codec.trim().to_ascii_lowercase();
        if c.starts_with("opus") {
            Self::Opus
        } else if c.starts_with("mp4a") || c == "aac" || c.starts_with("aac.") {
            Self::Aac
        } else if c.starts_with("vorbis") {
            Self::Vorbis
        } else if c.starts_with("mp3") || c == "mp4a.6b" || c == "mp4a.69" {
            Self::Mp3
        } else if ["flac", "alac", "wav", "pcm", "aiff", "ape", "wavpack"]
            .iter()
            .any(|l| c.starts_with(l))
        {
            Self::Lossless
        } else {
            Self::Other
        }
    }

    /// Perceptual efficiency relative to AAC-LC at the same bitrate.
    fn efficiency(self) -> f64 {
        match self {
            Self::Opus => 1.25,
            Self::Aac => 1.0,
            Self::Vorbis => 1.05,
            Self::Mp3 => 0.75,
            Self::Other => 0.5,
            Self::Lossless => 1.0,
        }
    }
}

/// What the playing engine can decode on this platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeCapabilities {
    pub opus: bool,
    pub vorbis: bool,
}

impl DecodeCapabilities {
    /// Native engines (desktop, Android, headless server) decode through the
    /// bundled FFmpeg, which handles Opus/WebM and Vorbis.
    pub const NATIVE: Self = Self {
        opus: true,
        vorbis: true,
    };
    /// A browser/WebView `<audio>` element that cannot play Opus (older iOS
    /// Safari): fall back to AAC.
    pub const AAC_ONLY: Self = Self {
        opus: false,
        vorbis: false,
    };

    pub fn can_decode(self, family: CodecFamily) -> bool {
        match family {
            CodecFamily::Opus => self.opus,
            CodecFamily::Vorbis => self.vorbis,
            _ => true,
        }
    }
}

static OPUS_DECODE: AtomicBool = AtomicBool::new(true);

/// Capabilities of the engine playing on this process. Defaults to the native
/// engine; a shell whose player cannot decode Opus clears it at startup.
pub fn current_capabilities() -> DecodeCapabilities {
    if OPUS_DECODE.load(Ordering::Relaxed) {
        DecodeCapabilities::NATIVE
    } else {
        DecodeCapabilities::AAC_ONLY
    }
}

static LOSSY_CAP_KBPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Data-saver ceiling for lossy streams (0 = none); set from the owner's Audio quality choice.
pub fn set_lossy_cap_kbps(cap: Option<f64>) {
    LOSSY_CAP_KBPS.store(
        cap.map_or(0, |kbps| kbps.max(0.0) as u32),
        Ordering::Relaxed,
    );
}

pub fn lossy_cap_kbps() -> Option<u32> {
    Some(LOSSY_CAP_KBPS.load(Ordering::Relaxed)).filter(|kbps| *kbps > 0)
}

pub fn set_opus_decode_supported(supported: bool) {
    OPUS_DECODE.store(supported, Ordering::Relaxed);
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioFormat {
    pub format_id: String,
    pub codec: String,
    pub bitrate_kbps: Option<f64>,
}

/// Higher is better; `None` means the format cannot be played here.
pub fn score(format: &AudioFormat, caps: DecodeCapabilities) -> Option<f64> {
    let family = CodecFamily::from_codec(&format.codec);
    if !caps.can_decode(family) {
        return None;
    }
    if family == CodecFamily::Lossless {
        return Some(1.0e6 + format.bitrate_kbps.unwrap_or(0.0));
    }
    // Unknown bitrate sorts below any known one but above nothing.
    Some(format.bitrate_kbps.filter(|b| *b > 0.0).unwrap_or(1.0) * family.efficiency())
}

/// Index of the best playable format and the recorded reason.
pub fn select_best(formats: &[AudioFormat], caps: DecodeCapabilities) -> Option<(usize, String)> {
    let (index, best) = formats
        .iter()
        .enumerate()
        .filter_map(|(i, f)| score(f, caps).map(|s| (i, s)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let f = &formats[index];
    let reason = format!(
        "{} {} kbps: highest effective quality ({best:.0}) among playable formats",
        f.codec,
        f.bitrate_kbps.map_or("?".into(), |b| format!("{b:.0}"))
    );
    Some((index, reason))
}

/// yt-dlp `--format` selector for streaming. `alternate` flips the preferred
/// family for the one retry after a source-access/decode failure. yt-dlp's own
/// default sort already orders codecs lossless > opus > vorbis > aac > mp3, so
/// the Opus-capable selector simply does not restrict the container.
pub fn ytdlp_audio_selector(
    caps: DecodeCapabilities,
    alternate: bool,
    allow_muxed: bool,
) -> String {
    const HTTP: &str = "[protocol^=http][protocol!*=dash]";
    let any = format!("bestaudio{HTTP}");
    let aac = format!("bestaudio[ext=m4a]{HTTP}");
    let opus = format!("bestaudio[ext=webm]{HTTP}");
    let mut chain: Vec<String> = Vec::new();
    // Data saver: the best stream at or under the cap first, then the normal chain.
    if let Some(cap) = lossy_cap_kbps() {
        chain.push(format!("bestaudio[abr<={cap}]{HTTP}"));
    }
    let prefer_opus = caps.opus && !alternate;
    if prefer_opus {
        chain.extend([opus, any.clone(), aac]);
    } else if caps.opus {
        chain.extend([aac, opus, any.clone()]);
    } else {
        // Never select a codec the engine cannot decode, even as a fallback.
        let no_opus = format!("bestaudio[acodec!*=opus][acodec!*=vorbis]{HTTP}");
        chain.extend([aac, no_opus]);
    }
    if caps.opus {
        chain.push("bestaudio".into());
    } else {
        chain.push("bestaudio[acodec!*=opus][acodec!*=vorbis]".into());
    }
    if allow_muxed {
        chain.push(format!("worst[ext=mp4][acodec!=none][vcodec!=none]{HTTP}"));
    }
    chain.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(id: &str, codec: &str, kbps: f64) -> AudioFormat {
        AudioFormat {
            format_id: id.into(),
            codec: codec.into(),
            bitrate_kbps: Some(kbps),
        }
    }

    fn youtube() -> Vec<AudioFormat> {
        vec![
            f("139", "mp4a.40.5", 48.0),
            f("140", "mp4a.40.2", 129.5),
            f("251", "opus", 134.0),
        ]
    }

    fn pick(formats: &[AudioFormat], caps: DecodeCapabilities) -> String {
        formats[select_best(formats, caps).unwrap().0]
            .format_id
            .clone()
    }

    #[test]
    fn opus_beats_aac_at_similar_bitrate_when_decodable() {
        assert_eq!(pick(&youtube(), DecodeCapabilities::NATIVE), "251");
    }

    #[test]
    fn aac_only_platform_never_selects_opus() {
        assert_eq!(pick(&youtube(), DecodeCapabilities::AAC_ONLY), "140");
        assert!(score(&f("251", "opus", 500.0), DecodeCapabilities::AAC_ONLY).is_none());
    }

    #[test]
    fn high_bitrate_aac_beats_standard_opus() {
        let mut formats = youtube();
        formats.push(f("141", "mp4a.40.2", 256.0));
        assert_eq!(pick(&formats, DecodeCapabilities::NATIVE), "141");
    }

    #[test]
    fn lossless_beats_everything_playable() {
        let mut formats = youtube();
        formats.push(f("x", "flac", 900.0));
        assert_eq!(pick(&formats, DecodeCapabilities::NATIVE), "x");
        assert_eq!(pick(&formats, DecodeCapabilities::AAC_ONLY), "x");
    }

    #[test]
    fn mp3_ranks_below_aac_at_equal_bitrate() {
        let formats = vec![f("a", "mp3", 128.0), f("b", "mp4a.40.2", 128.0)];
        assert_eq!(pick(&formats, DecodeCapabilities::NATIVE), "b");
    }

    #[test]
    fn unknown_bitrate_loses_to_known_and_empty_list_is_none() {
        let formats = vec![
            AudioFormat {
                format_id: "a".into(),
                codec: "opus".into(),
                bitrate_kbps: None,
            },
            f("b", "mp4a.40.2", 96.0),
        ];
        assert_eq!(pick(&formats, DecodeCapabilities::NATIVE), "b");
        assert!(select_best(&[], DecodeCapabilities::NATIVE).is_none());
    }

    #[test]
    fn reason_names_codec_and_bitrate() {
        let (_, reason) = select_best(&youtube(), DecodeCapabilities::NATIVE).unwrap();
        assert!(reason.starts_with("opus 134 kbps"), "{reason}");
    }

    #[test]
    fn selectors_follow_capability_matrix() {
        let n = DecodeCapabilities::NATIVE;
        let a = DecodeCapabilities::AAC_ONLY;
        assert!(ytdlp_audio_selector(n, false, false).starts_with("bestaudio[ext=webm]"));
        assert!(ytdlp_audio_selector(n, true, false).starts_with("bestaudio[ext=m4a]"));
        assert!(ytdlp_audio_selector(a, false, false).starts_with("bestaudio[ext=m4a]"));
        // AAC-only never falls back to an Opus/Vorbis stream, alternate or not.
        for alt in [false, true] {
            let s = ytdlp_audio_selector(a, alt, true);
            assert!(
                !s.split('/')
                    .any(|p| p == "bestaudio" || p.starts_with("bestaudio[ext=webm]")),
                "{s}"
            );
            assert!(s.contains("acodec!*=opus"));
            assert!(s.ends_with(
                "worst[ext=mp4][acodec!=none][vcodec!=none][protocol^=http][protocol!*=dash]"
            ));
        }
        assert!(!ytdlp_audio_selector(n, false, false).contains("worst"));
    }

    #[test]
    fn muxed_video_format_is_only_ever_the_last_alternative() {
        for caps in [DecodeCapabilities::NATIVE, DecodeCapabilities::AAC_ONLY] {
            for alt in [false, true] {
                let selector = ytdlp_audio_selector(caps, alt, true);
                let parts: Vec<&str> = selector.split('/').collect();
                let (last, audio) = parts.split_last().unwrap();
                assert!(last.starts_with("worst[ext=mp4]"), "{selector}");
                assert!(
                    audio.iter().all(|p| p.starts_with("bestaudio")),
                    "{selector}"
                );
            }
        }
    }

    #[test]
    fn codec_families() {
        assert_eq!(CodecFamily::from_codec("mp4a.40.2"), CodecFamily::Aac);
        assert_eq!(CodecFamily::from_codec("Opus"), CodecFamily::Opus);
        assert_eq!(CodecFamily::from_codec("flac"), CodecFamily::Lossless);
        assert_eq!(CodecFamily::from_codec("mp3"), CodecFamily::Mp3);
    }
}
