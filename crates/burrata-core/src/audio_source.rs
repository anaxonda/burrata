//! Plain-data audio source description shared by the playback resolver and
//! the native output engine.

use std::path::PathBuf;

#[derive(Clone)]
pub struct AudioSource {
    pub input: String,
    pub ffmpeg: PathBuf,
    pub headers: Vec<(String, String)>,
    /// Verified metadata about the resolved source. Muxed MP4 streams can carry
    /// a container duration that Rodio/Symphonia estimates incorrectly, so they
    /// are decoded through FFmpeg while retaining the extractor's verified duration.
    pub decoder_hint: Option<AudioSourceDecoderHint>,
    /// Ephemeral key for an explicitly resolved encrypted MP4. This is never
    /// serialized or included in diagnostics; normal sources leave it unset.
    pub cenc: Option<EncryptedMp4Audio>,
    /// Where an HTTP input may be read from. Everything that fetches the
    /// input keeps this rule at every hop.
    pub transport: TransportPolicy,
}

/// The one rule for the addresses of a source, carried with it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransportPolicy {
    #[default]
    Open,
    /// HTTPS on archive.org or one of its servers, at every hop, resolved to
    /// public addresses only. No program that follows addresses on its own
    /// (FFmpeg, a web view) is given such a URL.
    ArchiveOnly,
}

impl TransportPolicy {
    pub fn allows(self, url: &url::Url) -> bool {
        match self {
            Self::Open => true,
            Self::ArchiveOnly => {
                url.scheme() == "https"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.port().is_none()
                    && url
                        .host_str()
                        .is_some_and(|host| host == "archive.org" || host.ends_with(".archive.org"))
            }
        }
    }

    /// Whether the input may be handed to a program that does its own requests.
    pub fn allows_external_reader(self) -> bool {
        self == Self::Open
    }
}

impl AudioSource {
    pub fn is_http(&self) -> bool {
        self.input.starts_with("http://") || self.input.starts_with("https://")
    }
}

impl std::fmt::Debug for AudioSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioSource")
            .field("input", &"[REDACTED]")
            .field("ffmpeg", &"[REDACTED]")
            .field("headers", &"[REDACTED]")
            .field("decoder_hint", &self.decoder_hint)
            .field("cenc", &self.cenc.as_ref().map(|_| "[REDACTED]"))
            .field("transport", &self.transport)
            .finish()
    }
}

/// A validated 128-bit CENC key. The key is intentionally not `Debug` and is
/// cleared from this owned buffer when its final clone is dropped.
pub struct CencDecryptionKey([u8; 16]);

impl Clone for CencDecryptionKey {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl CencDecryptionKey {
    pub fn from_hex(value: &str) -> Result<Self, &'static str> {
        if value.len() != 32 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("CENC key must be exactly 32 hexadecimal characters");
        }
        let mut key = [0; 16];
        for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => unreachable!("validated hexadecimal key"),
            };
            key[index] = (digit(pair[0]) << 4) | digit(pair[1]);
        }
        Ok(Self(key))
    }

    pub fn append_hex(&self, encoded: &mut String) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for byte in self.0 {
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 15) as usize] as char);
        }
    }

    pub fn redact_hex_from(&self, bytes: &mut Vec<u8>) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut needle = [0; 32];
        for (index, byte) in self.0.iter().copied().enumerate() {
            needle[index * 2] = HEX[(byte >> 4) as usize];
            needle[index * 2 + 1] = HEX[(byte & 15) as usize];
        }
        let replacement = b"[REDACTED CENC KEY]";
        let mut index = 0;
        while index + needle.len() <= bytes.len() {
            if bytes[index..].starts_with(&needle) {
                bytes.splice(index..index + needle.len(), replacement.iter().copied());
                index += replacement.len();
            } else {
                index += 1;
            }
        }
        for byte in &mut needle {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

impl std::fmt::Debug for CencDecryptionKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CencDecryptionKey([REDACTED])")
    }
}

impl Drop for CencDecryptionKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // Volatile writes keep the compiler from eliding this best-effort
            // cleanup when the key's owner is disposed.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

/// Handle to an app-registered loopback audio lease. The app owns the real
/// lease type; core only needs to ask whether it covers a given input.
pub trait NativeAudioLease: Send + Sync {
    fn matches_input(&self, input: &str) -> bool;
}

/// Explicit encrypted-MP4 transport context. It is constructed only after a
/// caller has independently obtained a legitimate key for this media resource.
#[derive(Clone)]
pub struct EncryptedMp4Audio {
    key: CencDecryptionKey,
    lease: Option<std::sync::Arc<dyn NativeAudioLease>>,
}

impl EncryptedMp4Audio {
    pub fn new(key: CencDecryptionKey) -> Self {
        Self { key, lease: None }
    }

    pub fn key(&self) -> &CencDecryptionKey {
        &self.key
    }

    pub fn with_registered_lease(
        key: CencDecryptionKey,
        lease: impl NativeAudioLease + 'static,
    ) -> Self {
        Self {
            key,
            lease: Some(std::sync::Arc::new(lease)),
        }
    }

    pub fn has_registered_lease(&self) -> bool {
        self.lease.is_some()
    }

    pub fn has_registered_lease_for_input(&self, input: &str) -> bool {
        self.lease
            .as_ref()
            .is_some_and(|lease| lease.matches_input(input))
    }
}

impl std::fmt::Debug for EncryptedMp4Audio {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("EncryptedMp4Audio { key: [REDACTED], lease: [REDACTED] }")
    }
}

#[derive(Debug, Clone)]
pub struct AudioSourceDecoderHint {
    pub mime_type: Option<String>,
    pub codec: Option<String>,
    pub duration_seconds: Option<f64>,
    pub content_length: Option<u64>,
    pub has_video: bool,
    /// Explicit decoder behavior selected only for a registered local Opus
    /// source on the native normalization path.
    pub decode_policy: AudioSourceDecodePolicy,
    /// Ephemeral SHA-256 identity of the configured FFmpeg that passed the
    /// Ogg Opus behavior probe. Never persisted or exposed in public diagnostics.
    pub decoder_fingerprint: Option<String>,
}

/// Decoder behavior is an explicit capability, never inferred from codec
/// strings or client-provided source metadata.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AudioSourceDecodePolicy {
    #[default]
    Automatic,
    /// FFmpeg applies the binary OpusHead output gain once while decoding.
    FfmpegOggOpusHeadGain,
    /// A temporary directory tune always uses the public-only native reader.
    PublicDirectoryRadio,
}
