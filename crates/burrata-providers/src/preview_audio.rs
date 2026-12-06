//! Resolved preview-audio description shared by acquisition and the provider
//! clients that produce direct streams.

use burrata_core::models::Chapter;
use serde::Serialize;
use serde_json::Value;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Debug, Clone)]
pub struct ProviderSessionStamp {
    pub epoch: Arc<AtomicU64>,
    pub expected: u64,
}
impl ProviderSessionStamp {
    pub fn is_current(&self) -> bool {
        self.epoch.load(Ordering::SeqCst) == self.expected
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewAudio {
    #[serde(skip)]
    pub provider_session: Option<ProviderSessionStamp>,
    pub url: String,
    pub mime_type: String,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<f64>,
    pub duration_seconds: Option<f64>,
    /// Selected extractor format identifier (for example `140` or `251`). This is
    /// safe diagnostic metadata; the signed media URL remains private.
    #[serde(skip_serializing)]
    pub selected_format_id: Option<String>,
    /// Whether yt-dlp selected a muxed stream containing video as well as audio.
    #[serde(skip_serializing)]
    pub selected_format_has_video: bool,
    /// Small identity-only metadata from the same full yt-dlp response used to
    /// resolve the stream. Never serialize descriptions or signed stream URLs.
    #[serde(skip_serializing)]
    pub source_metadata: Option<Value>,
    /// Stable identity fields from the extractor's full metadata response. These
    /// are kept separate from search-result metadata for playback verification.
    #[serde(skip_serializing)]
    pub resolved_title: Option<String>,
    #[serde(skip_serializing)]
    pub resolved_provider_id: Option<String>,
    /// `Some(empty)` means the full metadata lookup completed and found no
    /// chapters, so playback does not need a second inspection request.
    #[serde(skip_serializing)]
    pub chapters: Option<Vec<Chapter>>,
    #[serde(skip_serializing)]
    pub expected_content_length: Option<u64>,
    #[serde(skip_serializing)]
    pub headers: Vec<(String, String)>,
}

impl PreviewAudio {
    pub fn provider_session_current(&self) -> bool {
        self.provider_session
            .as_ref()
            .is_none_or(ProviderSessionStamp::is_current)
    }
}
