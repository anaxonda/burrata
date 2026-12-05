pub use burrata_core::playback_failure::{
    classify, classify_extractor_failure, extractor_challenge_failed, safe_extractor_error,
    sanitize_extractor_failure, should_skip_recording, FailureCategory, FailureScope, FailureStage,
    PlaybackFailure, PlaybackProvider, ProviderAttemptPhase, ProviderAttemptSummary,
    YOUTUBE_SUPPORT_OUTDATED,
};
pub(crate) use burrata_core::playback_failure::{
    extractor_diagnostic_reason, source_access_stderr_category, PlaybackStartupEvidence,
    EXTRACTOR_TEMP_STORAGE_FULL, SOULSEEK_DOWNLOAD_REQUIRED, STARTUP_BUFFERING_TIMEOUT,
    YOUTUBE_PREMIERE_PENDING,
};
