//! Shared, safe playback failure policy. Classify before redacting extractor output.
use serde::{Deserialize, Serialize};

pub const SOULSEEK_DOWNLOAD_REQUIRED: &str = "Download this Soulseek file before playing it.";
pub const YOUTUBE_PREMIERE_PENDING: &str = "This YouTube premiere has not started yet.";
pub const STARTUP_BUFFERING_TIMEOUT: &str = "Audio startup timed out while buffering.";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    Cancelled,
    Timeout,
    Network,
    RateLimited,
    SourceAccess,
    SourceUnavailable,
    SourcePrivate,
    SourceDeleted,
    NoMatch,
    RecordingIdentityMismatch,
    UnsupportedAudio,
    Output,
    Storage,
    Parser,
    Unknown,
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStage {
    Resolver,
    Extraction,
    Transport,
    Output,
    Storage,
    Unknown,
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureScope {
    Recording,
    Source,
    Global,
    Operation,
    Unknown,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackFailure {
    pub category: FailureCategory,
    pub stage: FailureStage,
    pub scope: FailureScope,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_attempts: Vec<ProviderAttemptSummary>,
}

pub const ONLY_PREVIEW: &str = "Only matching result was a preview. Choose a full recording.";
pub const UNCONFIRMED_YOUTUBE: &str = "YouTube recording unconfirmed";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeRole {
    Head,
    Tail,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeFailureKind {
    Timeout,
    Network,
    Malformed,
}

/// Closed vocabulary for the resolver's string IPC boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeFailure {
    pub role: ProbeRole,
    pub kind: ProbeFailureKind,
}

impl ProbeFailure {
    pub fn message(self) -> &'static str {
        use ProbeFailureKind::*;
        use ProbeRole::*;
        match (self.role, self.kind) {
            (Head, Timeout) => "Audio stream head check timed out",
            (Tail, Timeout) => "Audio stream tail check timed out",
            (Head, Network) => "Audio stream head check failed due to a network error",
            (Tail, Network) => "Audio stream tail check failed due to a network error",
            (Head, Malformed) => "Audio stream head request was malformed",
            (Tail, Malformed) => "Audio stream tail request was malformed",
        }
    }

    pub fn parse(reason: &str) -> Option<Self> {
        use ProbeFailureKind::*;
        for role in [ProbeRole::Head, ProbeRole::Tail] {
            for kind in [Timeout, Network, Malformed] {
                let probe = Self { role, kind };
                if reason.eq_ignore_ascii_case(probe.message()) {
                    return Some(probe);
                }
            }
        }
        None
    }
}

/// Source facts observed during one playback startup, carried across retries.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackStartupEvidence {
    pub ai_matching_unavailable: bool,
    pub attempted: bool,
    pub exact_failed: bool,
    pub verified_candidate: bool,
    pub verified_alternate: bool,
    pub deadline_elapsed: bool,
    pub missing_download: bool,
    pub verified_stream: bool,
    pub exact_extraction_timed_out: bool,
}

impl PlaybackStartupEvidence {
    pub fn include(&mut self, later: Self) {
        self.ai_matching_unavailable |= later.ai_matching_unavailable;
        self.attempted |= later.attempted;
        self.exact_failed |= later.exact_failed;
        self.verified_candidate |= later.verified_candidate;
        self.verified_alternate |= later.verified_alternate;
        self.deadline_elapsed |= later.deadline_elapsed;
        self.missing_download |= later.missing_download;
        self.verified_stream |= later.verified_stream;
        self.exact_extraction_timed_out |= later.exact_extraction_timed_out;
    }

    /// Presentation only. Retry and queue policy must still use the original error.
    pub fn terminal_message(self, reason: &str, deadline_elapsed: bool) -> Option<&'static str> {
        use FailureCategory::*;
        if reason == MONOCHROME_NO_MATCH
            || [
                MONOCHROME_UNAVAILABLE,
                UNSURE_MONOCHROME_UNAVAILABLE,
                NONE_MONOCHROME_UNAVAILABLE,
            ]
            .contains(&reason)
            || !self.attempted
            || reason == YOUTUBE_PREMIERE_PENDING
            || reason == ONLY_PREVIEW
            || reason.starts_with(UNCONFIRMED_YOUTUBE)
            || ProbeFailure::parse(reason).is_some()
        {
            return None;
        }
        let category = classify(reason).category;
        if [
            crate::playback_policy::INCOMPLETE_HTTP_AUDIO,
            "Audio stream ended before the recording finished",
        ]
        .contains(&reason)
        {
            return Some(if self.verified_alternate {
                "The verified alternate stream ended before its expected length."
            } else {
                "The selected YouTube Music stream ended before its expected length."
            });
        }
        if category == Timeout
            || (category == NoMatch && (self.deadline_elapsed || deadline_elapsed))
            // The exact upload's extractor ran out of time and the search
            // fallback then found nothing: the final error is no-match but the
            // truthful cause is the timeout, which the user can retry.
            || (category == NoMatch && self.exact_extraction_timed_out)
        {
            return Some(if self.verified_alternate {
                "The selected YouTube Music upload could not be streamed. Startup of a verified alternate timed out."
            } else if self.verified_candidate {
                "Playback of the selected YouTube Music upload timed out before audio could start."
            } else if self.exact_extraction_timed_out {
                "Audio extraction for the selected YouTube Music upload timed out."
            } else {
                "YouTube Music playback timed out before a recording could be verified."
            });
        }
        if self.verified_alternate {
            return None;
        }
        match category {
            SourcePrivate => Some("The selected YouTube Music upload is private."),
            SourceDeleted => Some("The selected YouTube Music upload was removed."),
            SourceAccess => Some("YouTube denied access to audio for the selected upload."),
            SourceUnavailable => Some("Audio for the selected YouTube Music upload is unavailable."),
            RateLimited => Some("YouTube rate-limited the request for the selected upload."),
            Network => Some("A network error prevented streaming the selected YouTube Music upload."),
            UnsupportedAudio => Some("The selected YouTube Music upload has no supported audio stream."),
            RecordingIdentityMismatch => Some("The selected YouTube Music upload could not be verified as the requested recording and version."),
            NoMatch if self.exact_failed => Some("No playable audio was found for the selected YouTube Music upload."),
            _ => None,
        }
    }
}

/// Safe per-provider attempt detail shared with the frontend diagnostic DTO.
/// Callers populate only fixed enums, bounded elapsed time, and HTTP status.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAttemptSummary {
    #[serde(rename = "providerClass")]
    pub provider: PlaybackProvider,
    #[serde(rename = "attemptPhase")]
    pub phase: ProviderAttemptPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_role: Option<ProbeRole>,
    pub stage: FailureStage,
    pub category: FailureCategory,
    pub retryable: bool,
    pub observed_elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackProvider {
    Youtube,
    Soundcloud,
    Monochrome,
    Bandcamp,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAttemptPhase {
    Search,
    Parser,
    Transport,
    Extraction,
    Other,
}
fn failure(
    category: FailureCategory,
    stage: FailureStage,
    scope: FailureScope,
    retryable: bool,
    http_status: Option<u16>,
) -> PlaybackFailure {
    PlaybackFailure {
        category,
        stage,
        scope,
        retryable,
        http_status,
        provider_attempts: Vec::new(),
    }
}
fn has_any(message: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|value| message.contains(value))
}
fn http_status(message: &str) -> Option<u16> {
    // Only explicit HTTP/status syntax counts; arbitrary title numbers do not.
    for (index, _) in message.char_indices() {
        let remaining = &message[index..];
        for prefix in [
            "http error ",
            "http status ",
            "http ",
            "status code ",
            "status ",
        ] {
            if let Some(tail) = remaining.strip_prefix(prefix) {
                let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
                if digits.len() == 3 {
                    if let Ok(status @ 200..=599) = digits.parse::<u16>() {
                        return Some(status);
                    }
                }
            }
        }
    }
    None
}
/// Monochrome's search address no longer answers. Alone, or added to what the
/// other sources found.
pub const MONOCHROME_UNAVAILABLE: &str = "Monochrome isn't available right now.";
pub const UNSURE_MONOCHROME_UNAVAILABLE: &str =
    "No certain match found. Monochrome isn't available right now.";
pub const NONE_MONOCHROME_UNAVAILABLE: &str =
    "No match found. Monochrome isn't available right now.";

pub const MONOCHROME_NO_MATCH: &str =
    "Monochrome needs you to sign in. No other source found a match.";

/// Compatibility classifier for legacy string errors. Unknown errors never skip a recording.
pub fn classify(reason: &str) -> PlaybackFailure {
    use FailureCategory::*;
    use FailureScope::*;
    use FailureStage as Stage;
    let message = reason.trim().to_lowercase();
    let status = http_status(&message);
    if let Some(probe) = ProbeFailure::parse(reason.trim()) {
        return match probe.kind {
            ProbeFailureKind::Timeout => failure(Timeout, Stage::Transport, Global, true, None),
            ProbeFailureKind::Network => failure(Network, Stage::Transport, Global, true, None),
            ProbeFailureKind::Malformed => failure(Parser, Stage::Transport, Source, false, None),
        };
    }
    if message == "audio stream access check failed" {
        return failure(Network, Stage::Transport, Global, true, None);
    }
    if reason == ONLY_PREVIEW
        || (reason.starts_with(UNCONFIRMED_YOUTUBE) && !message.contains("drm protected"))
    {
        return failure(
            RecordingIdentityMismatch,
            Stage::Resolver,
            Recording,
            false,
            None,
        );
    }
    if reason.trim() == YOUTUBE_PREMIERE_PENDING {
        return failure(SourceUnavailable, Stage::Extraction, Source, false, None);
    }
    if message == "audio extraction helper could not start"
        || (message.contains("failed to extract")
            && (message.contains("[pyi-") || message.contains("pyinstaller")))
    {
        // The helper failed before inspecting the recording. Preserve that
        // distinction through safe error redaction and queue classification.
        return failure(Parser, Stage::Extraction, Global, true, None);
    }

    if reason == MONOCHROME_UNAVAILABLE {
        return failure(SourceUnavailable, Stage::Transport, Source, true, None);
    }
    if reason == UNSURE_MONOCHROME_UNAVAILABLE {
        return failure(
            RecordingIdentityMismatch,
            Stage::Resolver,
            Recording,
            false,
            None,
        );
    }
    if reason == NONE_MONOCHROME_UNAVAILABLE {
        return failure(NoMatch, Stage::Resolver, Recording, false, None);
    }
    let exact_no_match = reason
        == "No audio results were returned by the available providers. Open the catalog source or choose another source.";
    let exact_identity = [
        "Audio results were found, but none could be verified as the requested recording and version. Open the catalog source or choose another source.",
        "Audio results were found, but the saved recording has no duration and no source provided enough verified identity evidence. Open the catalog source or choose another source.",
    ].contains(&reason);
    let exact_verified_source_identity_mismatch = reason == "Verified source identity mismatch";
    if reason == MONOCHROME_NO_MATCH
        || exact_no_match
        || message == "no playable audio match was found"
        || message.starts_with("no playable audio match was found for ")
        || message.starts_with("no playable audio match was found.")
        || message.starts_with("no playable audio match was found:")
    {
        return failure(NoMatch, Stage::Resolver, Recording, false, None);
    }
    if exact_identity
        || exact_verified_source_identity_mismatch
        || [
            "the resolved audio source identity does not match this recording",
            "source identity changed during audio resolution; select it again",
            "source identity changed during inspection; select it again",
        ]
        .contains(&message.as_str())
    {
        return failure(
            RecordingIdentityMismatch,
            Stage::Resolver,
            Recording,
            false,
            None,
        );
    }
    if message == "this source has no supported audio stream"
        || reason == SOULSEEK_DOWNLOAD_REQUIRED
    {
        return failure(UnsupportedAudio, Stage::Resolver, Recording, false, None);
    }
    if message.starts_with("invalid monochrome catalog") {
        return failure(Parser, Stage::Resolver, Source, true, status);
    }
    if has_any(&message, &["cancel", "superseded"]) {
        return failure(Cancelled, Stage::Resolver, Operation, false, status);
    }
    // A provider's quota applies to that source. Other providers can still be tried.
    if status == Some(429) || has_any(&message, &["rate limit", "too many requests"]) {
        return failure(RateLimited, Stage::Transport, Source, true, status);
    }
    if reason == crate::playback_policy::INCOMPLETE_HTTP_AUDIO {
        return failure(SourceUnavailable, Stage::Transport, Source, true, None);
    }
    if message == "audio decoder stopped unexpectedly"
        || message.starts_with("ffmpeg exited with status signal:")
    {
        // A decoder worker/process failed, rather than the output device.
        // Keeping this source-scoped allows a bounded restart of a valid file.
        return failure(Output, Stage::Output, Source, true, status);
    }
    // Monochrome's audio host failing is one provider's problem: scope it to
    // that source so source rescue and fallback providers still run. Catalog
    // and search transports keep the shared (frontend-conformance) contract.
    if message.starts_with("monochrome audio transport ") && message.ends_with(" failed") {
        let category = if message.contains("transport timeout failed") {
            Timeout
        } else {
            Network
        };
        return failure(category, Stage::Transport, Source, true, status);
    }
    if message.contains("transport timeout failed") {
        return failure(Timeout, Stage::Transport, Global, true, status);
    }
    if has_any(
        &message,
        &[
            "transport connect failed",
            "transport body failed",
            "transport request failed",
        ],
    ) {
        return failure(Network, Stage::Transport, Global, true, status);
    }
    if message.contains("native http byte range: http ") {
        if let Some(status) = status {
            let category = match status {
                401 | 403 => SourceAccess,
                500..=599 => Network,
                _ => SourceUnavailable,
            };
            return failure(category, Stage::Transport, Source, true, Some(status));
        }
    }
    if message.contains("native http request failed:")
        || message.contains("native http byte range:")
    {
        let category = if has_any(&message, &["timed out", "timeout"]) {
            Timeout
        } else if message.contains("native http request failed:") {
            Network
        } else {
            SourceUnavailable
        };
        return failure(category, Stage::Transport, Source, true, status);
    }
    if reason.trim() == STARTUP_BUFFERING_TIMEOUT {
        return failure(Timeout, Stage::Output, Operation, true, None);
    }
    if has_any(&message, &["timed out", "timeout", "deadline"]) {
        return failure(Timeout, Stage::Resolver, Operation, true, status);
    }
    if has_any(
        &message,
        &[
            "storage",
            "disk full",
            "disk quota exceeded",
            "not enough free space for audio extraction",
            "os error 122",
            "no space left",
            "read-only file system",
            "readonly database",
            "database is locked",
            "permission denied",
            "local audio is not registered",
            "local file",
            "os error 28",
        ],
    ) {
        return failure(Storage, Stage::Storage, Global, true, status);
    }
    if has_any(
        &message,
        &[
            "output device",
            "audio output",
            "audio device",
            "audio sink",
            "cpal",
        ],
    ) {
        return failure(Output, Stage::Output, Global, true, status);
    }
    if status.is_some_and(|value| value >= 500)
        || has_any(
            &message,
            &[
                "network",
                "connection",
                "dns",
                "resolve host",
                "resolve hostname",
                "service unavailable",
                "server unavailable",
                "temporarily unavailable",
                "tls",
                "certificate",
            ],
        )
    {
        return failure(Network, Stage::Transport, Global, true, status);
    }
    if message.starts_with("audio source has no matching audio") {
        return failure(NoMatch, Stage::Extraction, Source, false, status);
    }
    if message.starts_with("audio source recording identity could not be verified") {
        return failure(
            RecordingIdentityMismatch,
            Stage::Extraction,
            Source,
            false,
            status,
        );
    }
    if has_any(
        &message,
        &["audio source is private", "audio source was removed"],
    ) {
        return failure(
            if message.contains("private") {
                SourcePrivate
            } else {
                SourceDeleted
            },
            Stage::Extraction,
            Source,
            false,
            status,
        );
    }
    if status == Some(401)
        || status == Some(403)
        || has_any(
            &message,
            &[
                "access denied",
                "access was denied",
                "refused the audio stream",
                "forbidden",
                "sign in",
                "sign-in",
                "login required",
                "not a bot",
                "challenge",
                "expired url",
                "url expired",
            ],
        )
    {
        return failure(SourceAccess, Stage::Extraction, Source, true, status);
    }
    if has_any(
        &message,
        &[
            "audio source format is unavailable",
            "requested format is not available",
            "no video formats found",
            "no suitable formats",
            "drm protected",
            "drm-protected",
        ],
    ) {
        return failure(UnsupportedAudio, Stage::Extraction, Source, true, status);
    }
    if has_any(&message, &["private video", "video is private"]) {
        let legacy_recording = ["private video", "video is private"].contains(&message.as_str());
        return failure(
            SourcePrivate,
            if legacy_recording {
                Stage::Resolver
            } else {
                Stage::Extraction
            },
            if legacy_recording { Recording } else { Source },
            false,
            status,
        );
    }
    if has_any(
        &message,
        &[
            "video has been removed",
            "video has been deleted",
            "video was deleted",
        ],
    ) {
        let legacy_recording = [
            "video has been removed",
            "video has been deleted",
            "video was deleted",
        ]
        .contains(&message.as_str());
        return failure(
            SourceDeleted,
            if legacy_recording {
                Stage::Resolver
            } else {
                Stage::Extraction
            },
            if legacy_recording { Recording } else { Source },
            false,
            status,
        );
    }
    if status == Some(404)
        || status == Some(410)
        || has_any(
            &message,
            &[
                "audio source is unavailable",
                "video unavailable",
                "source unavailable",
            ],
        )
    {
        return failure(SourceUnavailable, Stage::Transport, Source, true, status);
    }
    failure(
        FailureCategory::Unknown,
        Stage::Unknown,
        FailureScope::Unknown,
        false,
        status,
    )
}
/// Only exhausted recording outcomes advance the automatic queue.
pub fn should_skip_recording(value: &PlaybackFailure) -> bool {
    value.scope == FailureScope::Recording
        && !value.retryable
        && matches!(
            value.category,
            FailureCategory::NoMatch
                | FailureCategory::RecordingIdentityMismatch
                | FailureCategory::SourcePrivate
                | FailureCategory::SourceDeleted
                | FailureCategory::UnsupportedAudio
        )
}
/// Raw extractor failures describe one source attempt, never resolver exhaustion.
pub fn classify_extractor_failure(reason: &str) -> PlaybackFailure {
    if youtube_premiere_pending(&reason.to_ascii_lowercase()) {
        return failure(
            FailureCategory::SourceUnavailable,
            FailureStage::Extraction,
            FailureScope::Source,
            false,
            None,
        );
    }
    let mut value = classify(reason);
    if matches!(
        value.category,
        FailureCategory::SourcePrivate
            | FailureCategory::SourceDeleted
            | FailureCategory::UnsupportedAudio
            | FailureCategory::NoMatch
            | FailureCategory::RecordingIdentityMismatch
    ) {
        value.scope = FailureScope::Source;
        value.stage = FailureStage::Extraction;
        if value.category == FailureCategory::UnsupportedAudio {
            value.retryable = true;
        }
    }
    value
}

fn youtube_premiere_pending(message: &str) -> bool {
    message.lines().any(|line| {
        line.split_once("error: [youtube] ")
            .and_then(|(_, description)| description.split_once(": "))
            .is_some_and(|(video_id, reason)| {
                video_id.len() == 11
                    && video_id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    && (reason.starts_with("premieres in ") || reason.starts_with("premieres on "))
            })
    })
}

/// Additional diagnostic detail only. Keep transport/queue policy unchanged;
/// these fixed labels distinguish likely remote access causes without stderr.
pub fn extractor_diagnostic_reason(raw: &str) -> &'static str {
    let message = raw.to_lowercase();
    if youtube_premiere_pending(&message) {
        "premiere_pending"
    } else if message.contains("failed to extract")
        && (message.contains("[pyi-") || message.contains("pyinstaller"))
    {
        "helper_unpack_failed"
    } else if has_any(
        &message,
        &[
            "disk quota exceeded",
            "no space left",
            "disk full",
            "not enough free space for audio extraction",
        ],
    ) {
        "storage_unavailable"
    } else if has_any(&message, &["drm protected", "drm-protected"]) {
        "drm_protected"
    } else if has_any(
        &message,
        &[
            "not available in your country",
            "not available in your region",
            "geo-restricted",
            "geographic restriction",
        ],
    ) {
        "geo_restricted"
    } else if has_any(
        &message,
        &[
            "soundcloud go+",
            "requires a subscription",
            "subscription required",
            "premium subscription",
        ],
    ) {
        "subscription_required"
    } else if has_any(
        &message,
        &[
            "unable to extract client id",
            "unable to extract client_id",
            "invalid client_id",
        ],
    ) {
        "provider_client"
    } else if has_any(
        &message,
        &[
            "certificate_verify_failed",
            "certificate verify failed",
            "ssl: certificate",
        ],
    ) {
        "tls_certificate"
    } else if classify_extractor_failure(raw).category == FailureCategory::SourceAccess
        && has_any(
            &message,
            &[
                "sign in to confirm",
                "sign-in to confirm",
                "requires sign-in verification",
            ],
        )
    {
        "sign_in_verification"
    } else if message.contains("traceback (most recent call last)") {
        "helper_exception"
    } else if has_any(
        &message,
        &[
            "unable to download json",
            "unable to download api",
            "invalid json",
        ],
    ) {
        "provider_response"
    } else if message.contains("unsupported url") {
        "unsupported_url"
    } else {
        match classify_extractor_failure(raw).category {
            FailureCategory::Cancelled => "cancelled",
            FailureCategory::Timeout => "timeout",
            FailureCategory::Network => "network",
            FailureCategory::RateLimited => "rate_limited",
            FailureCategory::SourceAccess => "access_denied",
            FailureCategory::SourcePrivate => "private",
            FailureCategory::SourceDeleted => "removed",
            FailureCategory::UnsupportedAudio => "format_unavailable",
            FailureCategory::SourceUnavailable => "source_unavailable",
            _ => "other",
        }
    }
}
/// Fixed label for the likely cause of a `source_access` extractor failure,
/// matched on known stderr phrases. Returns only an enum value, never any
/// part of the raw output (which can contain signed URLs, cookies or tokens).
pub fn source_access_stderr_category(raw: &str) -> &'static str {
    let message = raw.to_lowercase();
    if has_any(
        &message,
        &["po token", "po_token", "potoken", "proof of origin"],
    ) {
        "po_token"
    } else if has_any(
        &message,
        &[
            "sign in to confirm",
            "sign-in to confirm",
            "requires sign-in verification",
            "not a bot",
            "confirm you\u{2019}re not a bot",
        ],
    ) {
        "bot_challenge"
    } else if has_any(
        &message,
        &[
            "age-restricted",
            "age restricted",
            "confirm your age",
            "inappropriate for some users",
        ],
    ) {
        "age_restricted"
    } else if message.contains("403") || message.contains("forbidden") {
        "http_403"
    } else if has_any(
        &message,
        &["video unavailable", "is unavailable", "not available"],
    ) {
        "unavailable"
    } else {
        "other"
    }
}

/// Fixed safe messages preserve failure classes without exposing stderr/URLs/account material.
pub const EXTRACTOR_TEMP_STORAGE_FULL: &str =
    "Not enough free space for audio extraction. Free up disk space and retry.";

/// Shown when yt-dlp could not solve YouTube's player challenges. That happens
/// when YouTube changes its player before the installed yt-dlp supports it; the
/// stream URL is then refused (often as HTTP 403), which otherwise reads as an
/// access problem with this one source.
pub const YOUTUBE_SUPPORT_OUTDATED: &str =
    "YouTube support may be out of date; update yt-dlp in Settings → Troubleshooting";

/// Coarse label for the outdated-extractor signature in raw extractor output,
/// if any. YouTube changed its player in a way the installed yt-dlp cannot
/// follow: challenge solving, nsig, or the player/initial data not parsing.
pub fn extractor_outdated_signature(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("signature solving failed")
        || lower.contains("n challenge solving failed")
        || lower.contains("challenge solving failed")
        || (lower.contains("javascript runtime") && lower.contains("challenge"))
    {
        Some("challenge_solving")
    } else if lower.contains("nsig extraction failed") {
        Some("nsig")
    } else if lower.contains("unable to extract player response")
        || lower.contains("failed to extract any player response")
    {
        Some("player_response")
    } else if lower.contains("unable to extract initial data")
        || lower.contains("unable to extract yt initial data")
    {
        Some("initial_data")
    } else if lower.contains("precondition check failed") {
        Some("precondition")
    } else {
        None
    }
}

pub fn extractor_challenge_failed(raw: &str) -> bool {
    extractor_outdated_signature(raw).is_some()
}

/// Structured replacement for exact-string matching of the outdated message.
pub fn needs_ytdlp_update(reason: &str) -> bool {
    reason.trim() == YOUTUBE_SUPPORT_OUTDATED
}

pub fn safe_extractor_error(raw: &str) -> String {
    let value = classify_extractor_failure(raw);
    use FailureCategory::*;
    if extractor_challenge_failed(raw)
        && !matches!(
            value.category,
            Cancelled
                | Timeout
                | Network
                | RateLimited
                | Storage
                | Output
                | SourcePrivate
                | SourceDeleted
        )
    {
        return YOUTUBE_SUPPORT_OUTDATED.to_owned();
    }
    let message = match value.category {
        Cancelled => "Cancelled",
        Timeout => "Audio source extraction timed out",
        Network => "Audio source network connection failed",
        RateLimited => "Audio source rate limit reached",
        SourceAccess if extractor_diagnostic_reason(raw) == "sign_in_verification" => {
            "The provider requires sign-in verification for this source. Choose another source."
        }
        SourceAccess => "Audio source access was denied; refresh or choose another source",
        SourcePrivate => "Audio source is private; choose another source",
        SourceDeleted => "Audio source was removed; choose another source",
        SourceUnavailable
            if raw.trim() == YOUTUBE_PREMIERE_PENDING
                || extractor_diagnostic_reason(raw) == "premiere_pending" =>
        {
            YOUTUBE_PREMIERE_PENDING
        }
        SourceUnavailable => "Audio source is unavailable; choose another source",
        UnsupportedAudio if extractor_diagnostic_reason(raw) == "drm_protected" => {
            "Audio source is DRM protected; choose another source"
        }
        UnsupportedAudio => "Audio source format is unavailable; refresh or choose another source",
        NoMatch => "Audio source has no matching audio; choose another source",
        RecordingIdentityMismatch => {
            "Audio source recording identity could not be verified; choose another source"
        }
        Parser
            if extractor_diagnostic_reason(raw) == "helper_unpack_failed"
                || raw
                    .trim()
                    .eq_ignore_ascii_case("Audio extraction helper could not start") =>
        {
            "Audio extraction helper could not start"
        }
        Storage
            if raw
                .to_ascii_lowercase()
                .contains("not enough free space for audio extraction") =>
        {
            EXTRACTOR_TEMP_STORAGE_FULL
        }
        Storage => "Audio source storage operation failed",
        Output => "Audio output device failed",
        _ => "Audio source extraction failed",
    };
    match value.http_status {
        Some(status) => format!("{message} (HTTP {status})"),
        None => message.to_owned(),
    }
}
pub fn sanitize_extractor_failure(raw: &str) -> String {
    safe_extractor_error(raw)
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_playback_startup_evidence_distinguishes_same_video_from_verified_alternate() {
        let no_results = "No audio results were returned by the available providers. Open the catalog source or choose another source.";
        assert_eq!(
            PlaybackStartupEvidence::default().terminal_message(no_results, true),
            None
        );
        let mut evidence = PlaybackStartupEvidence {
            attempted: true,
            exact_failed: true,
            ..Default::default()
        };
        assert_eq!(
            evidence.terminal_message(no_results, false),
            Some("No playable audio was found for the selected YouTube Music upload.")
        );
        assert!(evidence
            .terminal_message(no_results, true)
            .unwrap()
            .contains("before a recording could be verified"));
        let timed_out = PlaybackStartupEvidence {
            attempted: true,
            exact_failed: true,
            exact_extraction_timed_out: true,
            ..Default::default()
        };
        assert_eq!(
            timed_out.terminal_message(no_results, false),
            Some("Audio extraction for the selected YouTube Music upload timed out.")
        );
        evidence.verified_candidate = true;
        assert!(!evidence
            .terminal_message(no_results, true)
            .unwrap()
            .contains("alternate"));
        evidence.include(PlaybackStartupEvidence {
            verified_alternate: true,
            ..Default::default()
        });
        assert!(evidence
            .terminal_message(no_results, true)
            .unwrap()
            .contains("verified alternate timed out"));
        assert_eq!(evidence.terminal_message("Cancelled", true), None);
        assert_eq!(
            evidence.terminal_message(
                "The resolved audio source identity does not match this recording",
                true
            ),
            None
        );
    }

    #[test]
    fn exact_youtube_music_startup_names_an_observed_extraction_timeout_or_short_stream() {
        let evidence = PlaybackStartupEvidence {
            attempted: true,
            exact_failed: true,
            exact_extraction_timed_out: true,
            ..Default::default()
        };
        assert_eq!(
            evidence.terminal_message("yt-dlp operation timed out", true),
            Some("Audio extraction for the selected YouTube Music upload timed out.")
        );
        assert_eq!(
            evidence.terminal_message("Video is private", true),
            Some("The selected YouTube Music upload is private.")
        );
        assert_eq!(
            evidence.terminal_message(crate::playback_policy::INCOMPLETE_HTTP_AUDIO, false),
            Some("The selected YouTube Music stream ended before its expected length.")
        );
        assert_eq!(
            evidence.terminal_message("Audio output device is unavailable", true),
            None
        );
    }

    #[test]
    fn challenge_solving_failure_suggests_updating_youtube_support() {
        let raw = "WARNING: [youtube] _l1DbqVacBc: Signature solving failed: Some formats may be missing. Ensure you have a supported JavaScript runtime and challenge solver script distribution installed.\nERROR: unable to download video data: HTTP Error 403: Forbidden";
        assert_eq!(
            super::safe_extractor_error(raw),
            super::YOUTUBE_SUPPORT_OUTDATED
        );
        // Without challenge markers a 403 keeps the ordinary access message.
        assert_ne!(
            super::safe_extractor_error(
                "ERROR: unable to download video data: HTTP Error 403: Forbidden"
            ),
            super::YOUTUBE_SUPPORT_OUTDATED
        );
    }

    #[test]
    fn widened_outdated_signatures_are_recognised() {
        for (raw, label) in [
            (
                "ERROR: [youtube] abc: nsig extraction failed: Some formats may be missing",
                "nsig",
            ),
            (
                "ERROR: [youtube] abc: Unable to extract player response",
                "player_response",
            ),
            (
                "ERROR: [youtube] abc: Failed to extract any player response",
                "player_response",
            ),
            (
                "ERROR: [youtube] abc: Unable to extract initial data; please report",
                "initial_data",
            ),
            (
                "ERROR: [youtube] abc: Precondition check failed",
                "precondition",
            ),
        ] {
            assert_eq!(extractor_outdated_signature(raw), Some(label), "{raw}");
            assert_eq!(safe_extractor_error(raw), YOUTUBE_SUPPORT_OUTDATED, "{raw}");
            assert!(needs_ytdlp_update(&safe_extractor_error(raw)));
        }
        assert_eq!(extractor_outdated_signature("Video unavailable"), None);
        assert!(!needs_ytdlp_update("Audio source access was denied"));
        // A private video stays private even with an extractor-looking message.
        assert_ne!(
            safe_extractor_error("ERROR: Private video. Unable to extract player response"),
            YOUTUBE_SUPPORT_OUTDATED
        );
    }

    #[test]
    fn monochrome_audio_transport_failures_are_source_scoped() {
        for (message, category) in [
            (
                "Monochrome audio transport timeout failed",
                FailureCategory::Timeout,
            ),
            (
                "Monochrome audio transport connect failed",
                FailureCategory::Network,
            ),
            (
                "Monochrome audio transport body failed",
                FailureCategory::Network,
            ),
        ] {
            let value = classify(message);
            assert_eq!(value.category, category, "{message}");
            assert_eq!(value.scope, FailureScope::Source, "{message}");
            assert_eq!(value.stage, FailureStage::Transport, "{message}");
            assert!(value.retryable);
            assert!(!should_skip_recording(&value));
        }
        // The shared catalog/search contract is unchanged.
        assert_eq!(
            classify("Monochrome search transport connect failed").scope,
            FailureScope::Global
        );
    }

    #[test]
    fn upcoming_youtube_premiere_is_reported_without_retry_or_raw_stderr() {
        let raw = "yt-dlp failed (exit 1): ERROR: [youtube] obKEphN9qSA: Premieres in 3 days";
        let failure = classify_extractor_failure(raw);
        assert_eq!(failure.category, FailureCategory::SourceUnavailable);
        assert_eq!(failure.scope, FailureScope::Source);
        assert_eq!(failure.stage, FailureStage::Extraction);
        assert!(!failure.retryable);
        assert_eq!(extractor_diagnostic_reason(raw), "premiere_pending");
        let safe = safe_extractor_error(raw);
        assert_eq!(safe, YOUTUBE_PREMIERE_PENDING);
        assert_eq!(classify(&safe), failure);
        assert_ne!(
            extractor_diagnostic_reason("Track title: Premieres in 3 days"),
            "premiere_pending"
        );
    }

    #[test]
    fn decoder_termination_is_retryable_but_distinct_from_device_and_format_failures() {
        for message in [
            "Audio decoder stopped unexpectedly",
            "ffmpeg exited with status signal: 9 (SIGKILL):",
        ] {
            let value = classify(message);
            assert_eq!(value.category, FailureCategory::Output);
            assert_eq!(value.scope, FailureScope::Source);
            assert!(value.retryable);
        }
        assert_eq!(
            classify("audio output device disconnected").scope,
            FailureScope::Global
        );
        assert!(!classify("ffmpeg exited with status exit status: 1: invalid data").retryable);
    }
    use super::*;
    #[test]
    fn helper_unpack_failure_survives_safe_redaction_without_blame_on_recording() {
        let raw = "yt-dlp failed exit 255: [PYI-123:ERROR] Failed to extract private/file: decompression failed";
        let safe = safe_extractor_error(raw);
        assert_eq!(safe, "Audio extraction helper could not start");
        for value in [classify_extractor_failure(raw), classify(&safe)] {
            assert_eq!(value.category, FailureCategory::Parser);
            assert_eq!(value.stage, FailureStage::Extraction);
            assert_eq!(value.scope, FailureScope::Global);
            assert!(value.retryable);
        }
        assert_ne!(
            classify("Unable to extract video data").scope,
            FailureScope::Global
        );
    }
    #[test]
    fn extractor_details_distinguish_remote_debugging_failures_without_text() {
        assert_eq!(
            extractor_diagnostic_reason(
                "[PYI-123:ERROR] Failed to extract private/file: decompression failed"
            ),
            "helper_unpack_failed"
        );
        assert_eq!(
            extractor_diagnostic_reason("Disk quota exceeded: /private"),
            "storage_unavailable"
        );
        assert_eq!(
            classify("Disk quota exceeded (os error 122)").category,
            FailureCategory::Storage
        );
        assert_eq!(
            safe_extractor_error("Disk quota exceeded /private/token"),
            "Audio source storage operation failed"
        );
        assert_eq!(
            extractor_diagnostic_reason("certificate_verify_failed https://private/?token=secret"),
            "tls_certificate"
        );
        assert_eq!(
            extractor_diagnostic_reason("Traceback (most recent call last): private account"),
            "helper_exception"
        );
        assert_eq!(
            extractor_diagnostic_reason("Unable to download JSON metadata"),
            "provider_response"
        );
        assert!(
            !safe_extractor_error("Traceback (most recent call last): token=secret")
                .contains("secret")
        );
    }

    #[test]
    fn extractor_sign_in_verification_is_distinct_and_remains_retryable() {
        let raw = "Traceback (most recent call last): YouTube says Sign in to confirm you're not a bot. https://private/?token=secret";
        let safe = safe_extractor_error(raw);
        assert_eq!(extractor_diagnostic_reason(raw), "sign_in_verification");
        assert_eq!(
            safe,
            "The provider requires sign-in verification for this source. Choose another source."
        );
        assert_eq!(safe_extractor_error(&safe), safe);
        assert_eq!(classify(&safe).category, FailureCategory::SourceAccess);
        assert_eq!(classify(&safe).scope, FailureScope::Source);
        assert!(classify(&safe).retryable);
        assert!(!should_skip_recording(&classify(&safe)));
        assert_eq!(
            extractor_diagnostic_reason("HTTP Error 403: Forbidden"),
            "access_denied"
        );
    }

    #[test]
    fn extractor_diagnostic_reasons_distinguish_remote_access_without_raw_output() {
        for (message, expected) in [
            (
                "This track is not available in your country",
                "geo_restricted",
            ),
            (
                "This track requires a subscription",
                "subscription_required",
            ),
            ("Unable to extract client id", "provider_client"),
            ("Unsupported URL", "unsupported_url"),
            ("HTTP Error 403", "access_denied"),
            ("Requested format is not available", "format_unavailable"),
            ("HTTP Error 429", "rate_limited"),
            ("Unrecognized failure", "other"),
            ("This video is DRM protected", "drm_protected"),
        ] {
            let raw = format!(
                "{message} https://private.invalid/media?token=secret Authorization: Bearer secret"
            );
            assert_eq!(extractor_diagnostic_reason(&raw), expected);
        }
    }
    #[test]
    fn source_access_stderr_category_uses_fixed_labels_only() {
        for (message, expected) in [
            ("HTTP Error 403: Forbidden", "http_403"),
            ("Sign in to confirm you're not a bot", "bot_challenge"),
            (
                "The following content is not available on this app. po_token",
                "po_token",
            ),
            (
                "This video may be inappropriate for some users",
                "age_restricted",
            ),
            ("Video unavailable", "unavailable"),
            ("Something else entirely", "other"),
        ] {
            let raw = format!("{message} https://private.invalid/v?sig=secret Cookie: secret");
            assert_eq!(source_access_stderr_category(&raw), expected, "{message}");
        }
    }
    #[test]
    fn extractor_messages_are_safe_and_preserve_classes() {
        for raw in [
            "ERROR HTTP Error 403 https://private.invalid/stream?token=secret Authorization: Bearer secret",
            "HTTP Error 429 cookie=secret /home/user/secret",
            "network connection failed token=secret",
            "Private video token=secret",
            "Requested format is not available file:///private/secret",
            "ERROR: [soundcloud] 123456: This video is DRM protected token=secret",
            "Cancelled token=secret",
            "No playable audio match was found",
            "The resolved audio source identity does not match this recording",
        ] {
            let safe = safe_extractor_error(raw);
            assert!(!safe.contains("secret") && !safe.contains("private.invalid"));
            let before = classify_extractor_failure(raw);
            let after = classify(&safe);
            assert_eq!(before, after, "{raw}");
            assert!(!should_skip_recording(&after));
        }
    }
    #[test]
    fn verified_internal_identity_mismatch_is_an_exact_terminal_recording_failure() {
        let exact = classify("Verified source identity mismatch");
        assert_eq!(
            exact,
            failure(
                FailureCategory::RecordingIdentityMismatch,
                FailureStage::Resolver,
                FailureScope::Recording,
                false,
                None,
            )
        );
        assert!(should_skip_recording(&exact));
        for near_miss in [
            "verified source identity mismatch",
            "Verified source identity mismatch: extra detail",
            "HTTP 403 unavailable",
        ] {
            let value = classify(near_miss);
            assert!(!should_skip_recording(&value), "{near_miss}");
        }
    }

    #[test]
    fn frontend_and_native_policy_share_contract() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../src/lib/playback-failure-conformance.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let value = classify(case["reason"].as_str().unwrap());
            assert_eq!(
                serde_json::to_value(&value).unwrap(),
                case["failure"],
                "{}",
                case["reason"]
            );
            assert_eq!(
                should_skip_recording(&value),
                case["skip"].as_bool().unwrap()
            );
        }
    }

    #[test]
    fn provider_attempt_summary_has_only_the_shared_safe_dto_fields() {
        let summary = ProviderAttemptSummary {
            provider: PlaybackProvider::Monochrome,
            phase: ProviderAttemptPhase::Transport,
            probe_role: None,
            stage: FailureStage::Transport,
            category: FailureCategory::Timeout,
            retryable: true,
            observed_elapsed_ms: 120,
            phase_elapsed_ms: Some(40),
            http_status: None,
        };
        assert_eq!(
            serde_json::to_value(summary).unwrap(),
            serde_json::json!({
                "providerClass": "monochrome",
                "attemptPhase": "transport",
                "stage": "transport",
                "category": "timeout",
                "retryable": true,
                "observedElapsedMs": 120,
                "phaseElapsedMs": 40
            })
        );
    }
}
