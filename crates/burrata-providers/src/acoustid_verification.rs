//! Bounded AcoustID audio-fingerprint verification for one uncertain playback
//! candidate. It only runs after the Resolved-stage evaluator found no hard
//! conflict, on audio that playback already extracted. Only an AcoustID
//! recording that names the requested MusicBrainz recording, or one whose
//! title, artist and runtime agree with the request, can confirm identity.
//! Every failure is a silent skip; the metadata verdict is then unchanged.
use crate::{
    models::{Candidate, Track},
    recording_match::{Comparison, MatchAction, MatchAssessment, MatchReason},
    storage::Store,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};
use tokio::time::Instant;

const LOOKUP_ENDPOINT: &str = "https://api.acoustid.org/v2/lookup";
/// Whole verification (cache read, excerpt, fingerprint, lookup).
pub const TOTAL_BUDGET: Duration = Duration::from_secs(3);
/// Global client-side limit: at most two lookups per second.
const MIN_LOOKUP_INTERVAL: Duration = Duration::from_millis(500);
const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(120);
const FINGERPRINT_SECONDS: u32 = 30;
/// Fetch enough encoded audio for the fingerprint window plus decoder lead-in.
const EXCERPT_SECONDS: f64 = 36.;
const MIN_EXCERPT_BYTES: u64 = 192 * 1024;
const MAX_EXCERPT_BYTES: u64 = 3 * 1024 * 1024;
const DEFAULT_EXCERPT_BYTES: u64 = 1536 * 1024;
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MIN_SCORE: f64 = 0.80;
const MAX_REPORTED_RECORDINGS: usize = 8;

/// True when the Resolved verdict was held back only by uncertain identity
/// metadata: the title and runtime agree and nothing contradicts the request.
/// Hard conflicts (other title, artist, version, ISRC, work, preview, full
/// album, restricted source) are never eligible for fingerprinting or for an
/// explicit "Play anyway".
pub fn metadata_only_blockers(assessment: &MatchAssessment) -> bool {
    let dimensions = &assessment.dimensions;
    // An unclassified caption annotation ("[Lyric Video]", "(KOR/ENG)", an
    // album name in brackets) leaves the title comparison Unknown although
    // the base title equals the request's: that is uncertain metadata too.
    let title_agrees = dimensions.title == Comparison::Agree
        || dimensions.title == Comparison::Unknown
            && assessment
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.base_title_agrees_beside_unresolved_annotation);
    assessment.action != MatchAction::Accept
        && title_agrees
        && dimensions.runtime == Comparison::Agree
        && dimensions.artists != Comparison::Conflict
        && dimensions.guests != Comparison::Conflict
        && dimensions.version != Comparison::Conflict
        && dimensions.isrc != Comparison::Conflict
        && dimensions.work != Comparison::Conflict
        && !assessment.reasons.iter().any(|reason| {
            matches!(
                reason,
                MatchReason::TitleConflict
                    | MatchReason::ArtistConflict
                    | MatchReason::SourceIdentityConflict
                    | MatchReason::GuestConflict
                    | MatchReason::VersionConflict
                    | MatchReason::RuntimeConflict
                    | MatchReason::DurationLimitExceeded
                    | MatchReason::IsrcConflict
                    | MatchReason::SoundtrackWorkConflict
                    | MatchReason::PermissionRestricted
                    | MatchReason::PreviewTooShort
                    | MatchReason::FullAlbumContent
                    | MatchReason::ConflictingRequestIdentifiers
                    | MatchReason::ConflictingRequestVersions
                    | MatchReason::ConflictingCandidateVersions
                    | MatchReason::ParsingIncomplete
                    | MatchReason::EmptyIdentityKey
            )
        })
}

/// The recording facts an AcoustID result must agree with.
#[derive(Clone, Debug, PartialEq)]
pub struct ExpectedRecording {
    pub recording_id: Option<String>,
    title_key: String,
    /// The title without its trailing parenthetical annotation, when it has
    /// one. MusicBrainz often words the same annotation differently.
    base_title_key: Option<String>,
    artist_keys: Vec<String>,
    duration_seconds: Option<f64>,
}

/// Words that name another version of a recording. A MusicBrainz title that
/// adds one the request does not carry is not the requested recording.
const VERSION_WORDS: &[&str] = &[
    "remix",
    "mix",
    "edit",
    "acoustic",
    "instrumental",
    "karaoke",
    "cover",
    "demo",
    "remaster",
    "remastered",
    "reprise",
    "version",
    "extended",
    "radio",
    "mono",
    "stereo",
    "session",
    "rehearsal",
    "alternate",
    "alternative",
    "unplugged",
    "orchestral",
    "piano",
];

fn valid_mbid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

impl ExpectedRecording {
    pub fn from_track(track: &Track) -> Option<Self> {
        let catalog = &track.provenance["catalog"];
        let recording_id = if track.provider == "musicbrainz" {
            Some(track.provider_id.as_str())
        } else if catalog["provider"] == "musicbrainz" && catalog["verified"] == true {
            catalog["recordingId"].as_str()
        } else {
            crate::artist_credit_aliases::verified_occurrence_ids(track)
                .filter(|(release_id, _, _)| {
                    let url = format!("https://musicbrainz.org/release/{release_id}");
                    track.source_url == url
                        && track.provenance["sourceUrl"].as_str() == Some(url.as_str())
                })
                .map(|(_, recording_id, _)| recording_id)
        }
        .map(str::trim)
        .filter(|id| valid_mbid(id))
        .map(str::to_ascii_lowercase);
        let title_key =
            crate::matching::normalize_title_ignoring_intraword_apostrophes(&track.title);
        let names = crate::recording_identity::declared_credit_names(track)
            .unwrap_or_else(|| vec![track.artist.clone()]);
        let artist_keys = names
            .iter()
            .map(|name| crate::matching::normalize_single_artist_name(name))
            .filter(|key| !key.is_empty())
            .collect::<Vec<_>>();
        if title_key.is_empty() || (recording_id.is_none() && artist_keys.is_empty()) {
            return None;
        }
        let base_title_key = crate::matching::split_balanced_trailing_parenthetical(&track.title)
            .map(|(base, _)| crate::matching::normalize_title_ignoring_intraword_apostrophes(base))
            .filter(|base| !base.is_empty() && *base != title_key);
        Some(Self {
            recording_id,
            title_key,
            base_title_key,
            artist_keys,
            duration_seconds: track
                .duration_seconds
                .filter(|value| value.is_finite() && *value > 0.),
        })
    }

    /// Also accept the family name alone for a single two-or-more-word credit.
    fn add_stage_name_alias(&mut self) {
        if let [key] = self.artist_keys.as_slice() {
            let words = key.split_whitespace().collect::<Vec<_>>();
            if let Some(family) = words
                .last()
                .filter(|f| words.len() >= 2 && f.chars().count() >= 3)
            {
                let family = family.to_string();
                self.artist_keys.push(family);
            }
        }
    }

    /// Stable cache identity for the requested recording.
    fn cache_identity(&self) -> String {
        match &self.recording_id {
            Some(id) => format!("mbid:{id}"),
            None => {
                use sha2::{Digest, Sha256};
                let mut identity = json!([
                    self.title_key,
                    self.artist_keys,
                    self.duration_seconds.map(f64::round)
                ]);
                if self.base_title_key.is_some() {
                    // v2 for annotated titles, which now accept a reworded
                    // MusicBrainz title: earlier "different recording" verdicts
                    // compared exact titles only.
                    identity.as_array_mut().unwrap().push(json!("v2"));
                }
                let digest = Sha256::digest(identity.to_string());
                format!(
                    "meta:{}",
                    digest
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>()
                )
            }
        }
    }

    /// Equal titles agree. A request whose title ends in an annotation
    /// ("Theme (From X / Live at Y / 2019)") also agrees with a recording
    /// that words it differently ("Theme from \u{201c}Z\u{201d}") when the
    /// recording title continues the unannotated base title and adds no
    /// version word the request lacks. Artist and runtime are checked by the
    /// caller.
    fn title_agrees(&self, recording_key: &str) -> bool {
        if recording_key == self.title_key {
            return true;
        }
        let Some(base) = self.base_title_key.as_deref() else {
            return false;
        };
        let Some(tail) = recording_key.strip_prefix(base) else {
            return false;
        };
        if !tail.is_empty() && !tail.starts_with(' ') {
            return false;
        }
        let requested: Vec<&str> = self.title_key.split_whitespace().collect();
        !tail
            .split_whitespace()
            .any(|word| VERSION_WORDS.contains(&word) && !requested.contains(&word))
    }

    fn agrees_with(&self, recording: &Value) -> bool {
        let Some(title) = recording["title"].as_str() else {
            return false;
        };
        let Some(expected_duration) = self.duration_seconds else {
            return false;
        };
        let title_key = crate::matching::normalize_title_ignoring_intraword_apostrophes(title);
        let Some(duration) = recording["duration"].as_f64() else {
            return false;
        };
        let artist_agrees = recording["artists"].as_array().is_some_and(|artists| {
            artists
                .iter()
                .filter_map(|artist| artist["name"].as_str())
                .any(|name| {
                    self.artist_keys
                        .contains(&crate::matching::normalize_single_artist_name(name))
                })
        });
        self.title_agrees(&title_key)
            && artist_agrees
            && (duration - expected_duration).abs()
                <= 2.0_f64.max(expected_duration.min(duration) * 0.02)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "camelCase")]
pub enum Verdict {
    /// A high-scoring AcoustID result names the requested recording.
    #[serde(rename_all = "camelCase")]
    Confirmed { recording_id: String, score: f64 },
    /// The audio is known to AcoustID as other recordings only.
    #[serde(rename_all = "camelCase")]
    Different { recording_ids: Vec<String> },
    /// AcoustID has no linked recording for this audio.
    NoMatch,
}

/// Interpret one AcoustID lookup response. `None` means the response was
/// not a usable answer, so nothing is cached.
pub fn decide(expected: &ExpectedRecording, response: &Value) -> Option<Verdict> {
    if response["status"] != "ok" {
        return None;
    }
    let results = response["results"].as_array()?;
    let mut best: Option<(String, f64)> = None;
    let mut others = Vec::new();
    for result in results.iter().take(32) {
        let score = result["score"].as_f64().unwrap_or(0.);
        if !score.is_finite() || score < MIN_SCORE {
            continue;
        }
        for recording in result["recordings"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
        {
            let Some(id) = recording["id"].as_str().map(str::to_ascii_lowercase) else {
                continue;
            };
            if !valid_mbid(&id) {
                continue;
            }
            let named = expected.recording_id.as_deref() == Some(id.as_str());
            if named || (expected.recording_id.is_none() && expected.agrees_with(recording)) {
                if best.as_ref().is_none_or(|(_, previous)| score > *previous) {
                    best = Some((id, score));
                }
            } else if !others.contains(&id) && others.len() < MAX_REPORTED_RECORDINGS {
                others.push(id);
            }
        }
    }
    Some(match best {
        Some((recording_id, score)) => Verdict::Confirmed {
            recording_id,
            score: (score * 1000.).round() / 1000.,
        },
        None if !others.is_empty() => Verdict::Different {
            recording_ids: others,
        },
        None => Verdict::NoMatch,
    })
}

/// Client-side limiter shared by every playback lookup: a fixed minimum
/// interval and an exponential backoff after HTTP 429 or 5xx.
#[derive(Debug)]
pub struct Limiter {
    next_slot: Option<Instant>,
    backoff_until: Option<Instant>,
    backoff: Duration,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            next_slot: None,
            backoff_until: None,
            backoff: INITIAL_BACKOFF,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotDenied {
    BackingOff,
    PastDeadline,
}

impl Limiter {
    /// Reserve the next lookup slot. Returns when it may start, or a reason
    /// to skip when the slot falls after `deadline` or a backoff is active.
    pub fn reserve(&mut self, now: Instant, deadline: Instant) -> Result<Instant, SlotDenied> {
        if self.backoff_until.is_some_and(|until| until > now) {
            return Err(SlotDenied::BackingOff);
        }
        let start = self.next_slot.map_or(now, |next| next.max(now));
        if start >= deadline {
            return Err(SlotDenied::PastDeadline);
        }
        self.next_slot = Some(start + MIN_LOOKUP_INTERVAL);
        Ok(start)
    }

    pub fn record_status(&mut self, now: Instant, status: u16) {
        if status == 429 || (500..=599).contains(&status) {
            self.backoff_until = Some(now + self.backoff);
            self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
        } else if (200..=299).contains(&status) {
            self.backoff = INITIAL_BACKOFF;
            self.backoff_until = None;
        }
    }
}

fn limiter() -> &'static tokio::sync::Mutex<Limiter> {
    static LIMITER: OnceLock<tokio::sync::Mutex<Limiter>> = OnceLock::new();
    LIMITER.get_or_init(Default::default)
}

/// One fingerprint at a time across the app; this is never a bulk job.
fn fingerprint_slot() -> &'static tokio::sync::Semaphore {
    static SLOT: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Semaphore::new(1))
}

#[async_trait::async_trait]
pub trait LookupTransport: Send + Sync {
    /// Returns the HTTP status and parsed JSON body (Null when unparsable).
    async fn lookup(
        &self,
        key: &str,
        fingerprint: &str,
        duration_seconds: u32,
        deadline: Instant,
    ) -> Result<(u16, Value), ()>;
}

pub struct HttpLookup;

#[async_trait::async_trait]
impl LookupTransport for HttpLookup {
    async fn lookup(
        &self,
        key: &str,
        fingerprint: &str,
        duration_seconds: u32,
        deadline: Instant,
    ) -> Result<(u16, Value), ()> {
        let budget = deadline.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            return Err(());
        }
        static CLIENT: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
            std::sync::LazyLock::new(|| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .user_agent("Burrata/0.1 (playback verification)")
                    .build()
            });
        let client = CLIENT.as_ref().map_err(|_| ())?;
        let duration = duration_seconds.to_string();
        let mut response = client
            .post(LOOKUP_ENDPOINT)
            .timeout(budget)
            .form(&[
                ("client", key),
                ("meta", "recordings"),
                ("duration", duration.as_str()),
                ("fingerprint", fingerprint),
            ])
            .send()
            .await
            .map_err(|_| ())?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(());
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Ineligible,
    NoKey,
    NoRecordingIdentity,
    UnsupportedSource,
    NoFingerprintTool,
    Budget,
    Excerpt,
    Fingerprint,
    RateLimited,
    Transport,
    InvalidResponse,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Verdict { verdict: Verdict, cached: bool },
    Skipped(SkipReason),
}

impl Outcome {
    pub fn confirmed(&self) -> Option<(&str, f64)> {
        match self {
            Self::Verdict {
                verdict:
                    Verdict::Confirmed {
                        recording_id,
                        score,
                    },
                ..
            } => Some((recording_id.as_str(), *score)),
            _ => None,
        }
    }

    pub fn diagnostic(&self) -> Value {
        match self {
            Self::Verdict { verdict, cached } => json!({
                "fingerprintOutcome": match verdict {
                    Verdict::Confirmed { .. } => "confirmed",
                    Verdict::Different { .. } => "different_recording",
                    Verdict::NoMatch => "no_match",
                },
                "cached": cached,
                "scorePermille": match verdict {
                    Verdict::Confirmed { score, .. } => Some((score * 1000.).round() as u64),
                    _ => None,
                },
            }),
            Self::Skipped(reason) => {
                json!({"fingerprintOutcome":"skipped","fingerprintSkip":reason})
            }
        }
    }
}

/// Version of the metadata matcher whose rejection a cached non-confirming
/// verdict was recorded under. A stored "different recording" or "no match"
/// from an older matcher is ignored and re-verified; a confirmation stays valid
/// because it names the exact recording. Bump when matching can newly accept
/// candidates that earlier versions refused.
const MATCHER_LOGIC_VERSION: u64 = 2;

fn cache_key(source_id: &str, expected: &ExpectedRecording) -> String {
    format!("{source_id}|{}", expected.cache_identity())
}

fn supported_source(candidate: &Candidate) -> Option<String> {
    let (provider, id) = candidate.id.split_once(':')?;
    (matches!(provider, "youtube" | "soundcloud")
        && provider == candidate.provider
        && !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
    .then(|| candidate.id.clone())
}

/// Read a cached verdict without network access. Used to re-confirm an
/// already fingerprinted source on a warm replay.
pub fn cached_verdict(store: &Store, track: &Track, candidate: &Candidate) -> Option<Verdict> {
    let expected = ExpectedRecording::from_track(track)?;
    let source = supported_source(candidate)?;
    lookup_cached_verdict(store, &source, &expected)
}

fn lookup_cached_verdict(
    store: &Store,
    source: &str,
    expected: &ExpectedRecording,
) -> Option<Verdict> {
    read_cached_verdict(store, &cache_key(source, expected), expected).or_else(|| {
        // Release rows used to have metadata-only keys. An older positive
        // still applies if it actually names this exact recording.
        expected.recording_id.as_ref()?;
        let mut metadata = expected.clone();
        metadata.recording_id = None;
        let verdict = read_cached_verdict(store, &cache_key(source, &metadata), expected)?;
        matches!(verdict, Verdict::Confirmed { .. }).then_some(verdict)
    })
}

fn read_cached_verdict(store: &Store, key: &str, expected: &ExpectedRecording) -> Option<Verdict> {
    let value = store.retained_acoustid_verification(key).ok().flatten()?;
    let verdict = serde_json::from_value(value["verdict"].clone()).ok()?;
    if !matches!(verdict, Verdict::Confirmed { .. })
        && value["matcherVersion"].as_u64() != Some(MATCHER_LOGIC_VERSION)
    {
        return None;
    }
    if let Verdict::Confirmed { recording_id, .. } = &verdict {
        if expected
            .recording_id
            .as_ref()
            .is_some_and(|id| id != recording_id)
        {
            return None;
        }
    }
    Some(verdict)
}

/// Inputs for one fingerprint: the excerpt is produced by the caller.
pub struct Request<'a> {
    pub store: &'a Store,
    pub key: Option<String>,
    pub track: &'a Track,
    /// Independently verified original-row identity from a native crosswalk.
    pub verified_recording_id: Option<&'a str>,
    pub persist_verdict: bool,
    pub candidate: &'a Candidate,
    pub assessment: &'a MatchAssessment,
    pub candidate_duration: Option<f64>,
    pub deadline: Instant,
}

/// Verify with injected fingerprint and lookup transports. `fingerprint`
/// returns the Chromaprint string for the already extracted audio.
pub async fn verify_with<F, Fut, T>(
    request: Request<'_>,
    fingerprint: F,
    transport: &T,
    limiter: &tokio::sync::Mutex<Limiter>,
) -> Outcome
where
    F: FnOnce(Instant) -> Fut,
    Fut: std::future::Future<Output = Result<String, SkipReason>>,
    T: LookupTransport + ?Sized,
{
    if !metadata_only_blockers(request.assessment) {
        return Outcome::Skipped(SkipReason::Ineligible);
    }
    let Some(mut expected) = ExpectedRecording::from_track(request.track) else {
        return Outcome::Skipped(SkipReason::NoRecordingIdentity);
    };
    // The matcher already accepted the candidate's family-name-only credit
    // under its official-release conditions; MusicBrainz credits the same way.
    if request
        .assessment
        .evidence
        .as_ref()
        .is_some_and(|evidence| evidence.stage_name_credit_match)
    {
        expected.add_stage_name_alias();
    }
    if let Some(recording_id) = request.verified_recording_id {
        if !valid_mbid(recording_id)
            || expected
                .recording_id
                .as_deref()
                .is_some_and(|known| !known.eq_ignore_ascii_case(recording_id))
        {
            return Outcome::Skipped(SkipReason::NoRecordingIdentity);
        }
        expected.recording_id = Some(recording_id.to_ascii_lowercase());
    }
    let Some(source) = supported_source(request.candidate) else {
        return Outcome::Skipped(SkipReason::UnsupportedSource);
    };
    let key = cache_key(&source, &expected);
    if let Some(verdict) = lookup_cached_verdict(request.store, &source, &expected) {
        return Outcome::Verdict {
            verdict,
            cached: true,
        };
    }
    let Some(client_key) = request.key.filter(|key| !key.trim().is_empty()) else {
        return Outcome::Skipped(SkipReason::NoKey);
    };
    let Some(duration) = request
        .candidate_duration
        .filter(|value| value.is_finite() && *value > f64::from(FINGERPRINT_SECONDS))
        .map(|value| value.round() as u32)
    else {
        return Outcome::Skipped(SkipReason::Ineligible);
    };
    // Refuse a lookup that could not start inside the budget before any
    // network or CPU work is spent on an excerpt.
    if limiter
        .lock()
        .await
        .backoff_until
        .is_some_and(|until| until > Instant::now())
    {
        return Outcome::Skipped(SkipReason::RateLimited);
    }
    let fingerprint = match fingerprint(request.deadline).await {
        Ok(value) if !value.is_empty() && value.len() <= 64 * 1024 => value,
        Ok(_) => return Outcome::Skipped(SkipReason::Fingerprint),
        Err(reason) => return Outcome::Skipped(reason),
    };
    let start = match limiter
        .lock()
        .await
        .reserve(Instant::now(), request.deadline)
    {
        Ok(start) => start,
        Err(SlotDenied::BackingOff) => return Outcome::Skipped(SkipReason::RateLimited),
        Err(SlotDenied::PastDeadline) => return Outcome::Skipped(SkipReason::Budget),
    };
    tokio::time::sleep_until(start).await;
    let response = match tokio::time::timeout_at(
        request.deadline,
        transport.lookup(&client_key, &fingerprint, duration, request.deadline),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(())) => return Outcome::Skipped(SkipReason::Transport),
        Err(_) => return Outcome::Skipped(SkipReason::Budget),
    };
    let (status, body) = response;
    limiter.lock().await.record_status(Instant::now(), status);
    if status == 429 || (500..=599).contains(&status) {
        return Outcome::Skipped(SkipReason::RateLimited);
    }
    if status != 200 {
        return Outcome::Skipped(SkipReason::InvalidResponse);
    }
    let Some(verdict) = decide(&expected, &body) else {
        return Outcome::Skipped(SkipReason::InvalidResponse);
    };
    if request.persist_verdict {
        let _ = request.store.set_retained_acoustid_verification(
            &key,
            &json!({"schemaVersion":1,"matcherVersion":MATCHER_LOGIC_VERSION,"source":source,"recording":expected.cache_identity(),
                "verdict":verdict,"checkedAt":chrono::Utc::now().to_rfc3339()}),
        );
    }
    Outcome::Verdict {
        verdict,
        cached: false,
    }
}

/// Production entry point: fingerprint the start of the already extracted
/// stream with the bundled `fpcalc` and look it up within `TOTAL_BUDGET`.
pub async fn verify(
    request: Request<'_>,
    audio: &crate::acquisition::PreviewAudio,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Outcome {
    let deadline = request.deadline.min(Instant::now() + TOTAL_BUDGET);
    let request = Request {
        deadline,
        ..request
    };
    let fingerprint = |deadline: Instant| async move {
        let Ok(_slot) = fingerprint_slot().try_acquire() else {
            return Err(SkipReason::Budget);
        };
        tokio::select! {
            biased;
            _ = crate::playback_util::wait_for_cancellation(cancel) => Err(SkipReason::Cancelled),
            result = fingerprint_stream(audio, deadline) => result,
        }
    };
    verify_with(request, fingerprint, &HttpLookup, limiter()).await
}

fn fpcalc_path() -> Option<std::path::PathBuf> {
    crate::tools::bundled_executable("fpcalc")
        .or_else(|| Some(crate::tools::executable("system:fpcalc", "fpcalc")))
        .filter(|path| path.is_file())
}

fn excerpt_bytes(bitrate_kbps: Option<f64>) -> u64 {
    bitrate_kbps
        .filter(|value| value.is_finite() && *value > 0.)
        .map(|kbps| (kbps * 1000. / 8. * EXCERPT_SECONDS) as u64)
        .unwrap_or(DEFAULT_EXCERPT_BYTES)
        .clamp(MIN_EXCERPT_BYTES, MAX_EXCERPT_BYTES)
}

async fn fingerprint_stream(
    audio: &crate::acquisition::PreviewAudio,
    deadline: Instant,
) -> Result<String, SkipReason> {
    let fpcalc = fpcalc_path().ok_or(SkipReason::NoFingerprintTool)?;
    let url = reqwest::Url::parse(&audio.url).map_err(|_| SkipReason::Excerpt)?;
    if url.scheme() != "https" {
        return Err(SkipReason::Excerpt);
    }
    let limit = excerpt_bytes(audio.bitrate_kbps);
    let budget = deadline.saturating_duration_since(Instant::now());
    if budget < Duration::from_millis(600) {
        return Err(SkipReason::Budget);
    }
    static CLIENT: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
        std::sync::LazyLock::new(|| reqwest::Client::builder().build());
    let client = CLIENT.as_ref().map_err(|_| SkipReason::Excerpt)?;
    let mut request = client
        .get(url)
        .timeout(budget)
        .header(reqwest::header::RANGE, format!("bytes=0-{}", limit - 1));
    for (name, value) in &audio.headers {
        if !name.eq_ignore_ascii_case("range") {
            request = request.header(name.as_str(), value.as_str());
        }
    }
    let mut response = tokio::time::timeout_at(deadline, request.send())
        .await
        .map_err(|_| SkipReason::Budget)?
        .map_err(|_| SkipReason::Excerpt)?;
    if !matches!(response.status().as_u16(), 200 | 206) {
        return Err(SkipReason::Excerpt);
    }
    let directory = tempfile::Builder::new()
        .prefix("burrata-fingerprint-")
        .tempdir()
        .map_err(|_| SkipReason::Excerpt)?;
    let path = directory.path().join("excerpt");
    let mut bytes = Vec::with_capacity(limit as usize);
    loop {
        let chunk = tokio::time::timeout_at(deadline, response.chunk())
            .await
            .map_err(|_| SkipReason::Budget)?
            .map_err(|_| SkipReason::Excerpt)?;
        let Some(chunk) = chunk else { break };
        let room = (limit as usize).saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if bytes.len() as u64 >= limit {
            break;
        }
    }
    drop(response);
    if (bytes.len() as u64) < MIN_EXCERPT_BYTES / 2 {
        return Err(SkipReason::Excerpt);
    }
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|_| SkipReason::Excerpt)?;
    let mut command = tokio::process::Command::new(fpcalc);
    crate::tools::configure_no_console_tokio(&mut command);
    command
        .arg("-json")
        .arg("-length")
        .arg(FINGERPRINT_SECONDS.to_string())
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout_at(deadline, command.output())
        .await
        .map_err(|_| SkipReason::Budget)?
        .map_err(|_| SkipReason::Fingerprint)?;
    // fpcalc exits non-zero on a truncated container even after decoding the
    // requested window, so parse its JSON rather than trusting the status.
    let value: Value =
        serde_json::from_slice(&output.stdout).map_err(|_| SkipReason::Fingerprint)?;
    value["fingerprint"]
        .as_str()
        .filter(|fingerprint| !fingerprint.is_empty())
        .map(str::to_owned)
        .ok_or(SkipReason::Fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording_match::{MatchDimensions, MatchRelationship, ProofStrength};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };

    const REQUESTED: &str = "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec";
    const OTHER: &str = "0f0f0f0f-1111-2222-3333-444444444444";

    fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        (directory, store)
    }

    fn kunzel() -> Track {
        Track {
            id: format!("musicbrainz:{REQUESTED}"),
            provider: "musicbrainz".into(),
            provider_id: REQUESTED.into(),
            title: "Clair de lune".into(),
            artist: "Erich Kunzel and the Cincinnati Pops Orchestra".into(),
            duration_seconds: Some(331.973),
            provenance: json!({"catalog":{"provider":"musicbrainz","recordingId":REQUESTED,"verified":true,
                "artists":[{"name":"Erich Kunzel","joinPhrase":" and the ","role":"artist credit"},
                    {"name":"Cincinnati Pops Orchestra","role":"artist credit"}]}}),
            ..Track::default()
        }
    }

    fn candidate() -> Candidate {
        Candidate {
            id: "youtube:ELgXv4InYgE".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=ELgXv4InYgE".into(),
            title: "Erich Kunzel - Suite bergamasque, L. 75: III. Clair de lune (Transcr. L. Stokowsky) (Official Audio)".into(),
            duration_seconds: Some(332.),
            ..Candidate::default()
        }
    }

    fn uncertain() -> MatchAssessment {
        MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Enrich,
            alternative_kind: None,
            reasons: vec![MatchReason::TitleAgrees, MatchReason::RuntimeAgrees],
            dimensions: MatchDimensions {
                title: Comparison::Agree,
                artists: Comparison::Unknown,
                guests: Comparison::Unknown,
                version: Comparison::Unknown,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            },
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
            playback_only: false,
        }
    }

    struct MockTransport {
        responses: Mutex<Vec<(u16, Value)>>,
        calls: AtomicUsize,
    }

    impl MockTransport {
        fn new(responses: Vec<(u16, Value)>) -> Self {
            Self {
                responses: Mutex::new(responses),
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl LookupTransport for MockTransport {
        async fn lookup(
            &self,
            key: &str,
            fingerprint: &str,
            duration: u32,
            _: Instant,
        ) -> Result<(u16, Value), ()> {
            assert_eq!(key, "test-key");
            assert_eq!(fingerprint, "AQAAfingerprint");
            assert_eq!(duration, 332);
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut responses = self.responses.lock().unwrap();
            if responses.is_empty() {
                return Err(());
            }
            Ok(responses.remove(0))
        }
    }

    fn result(score: f64, id: &str, title: &str) -> Value {
        json!({"id":"acoustid-1","score":score,"recordings":[{"id":id,"title":title,"duration":332,
            "artists":[{"name":"Erich Kunzel"},{"name":"Cincinnati Pops Orchestra"}]}]})
    }

    async fn run(
        store: &Store,
        track: &Track,
        assessment: &MatchAssessment,
        key: Option<&str>,
        transport: &MockTransport,
        limiter: &tokio::sync::Mutex<Limiter>,
    ) -> Outcome {
        let fingerprinted = AtomicUsize::new(0);
        let outcome = verify_with(
            Request {
                store,
                key: key.map(str::to_owned),
                track,
                verified_recording_id: None,
                persist_verdict: true,
                candidate: &candidate(),
                assessment,
                candidate_duration: Some(332.),
                deadline: Instant::now() + TOTAL_BUDGET,
            },
            |_| {
                fingerprinted.fetch_add(1, Ordering::SeqCst);
                std::future::ready(Ok("AQAAfingerprint".to_owned()))
            },
            transport,
            limiter,
        )
        .await;
        outcome
    }

    #[tokio::test]
    async fn matching_musicbrainz_recording_is_confirmed_and_cached_permanently() {
        let (_directory, store) = store();
        let limiter = tokio::sync::Mutex::new(Limiter::default());
        let transport = MockTransport::new(vec![(
            200,
            json!({"status":"ok","results":[result(0.97, REQUESTED, "Clair de lune")]}),
        )]);
        let outcome = run(
            &store,
            &kunzel(),
            &uncertain(),
            Some("test-key"),
            &transport,
            &limiter,
        )
        .await;
        assert_eq!(outcome.confirmed(), Some((REQUESTED, 0.97)));
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
        // A replay of the same source and recording needs no network.
        let outcome = run(&store, &kunzel(), &uncertain(), None, &transport, &limiter).await;
        assert!(matches!(outcome, Outcome::Verdict { cached: true, .. }));
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            cached_verdict(&store, &kunzel(), &candidate()),
            Some(Verdict::Confirmed { .. })
        ));
    }

    #[tokio::test]
    async fn transient_verification_requires_the_bound_recording_and_caches_no_verdict() {
        let (_directory, store) = store();
        let mut track = kunzel();
        track.provider = "spotify".into();
        track.provenance = json!({});
        let candidate = candidate();
        let assessment = uncertain();
        let mut expected = ExpectedRecording::from_track(&track).unwrap();
        expected.recording_id = Some(REQUESTED.into());
        let key = cache_key(&supported_source(&candidate).unwrap(), &expected);
        for (id, confirmed) in [(OTHER, false), (REQUESTED, true)] {
            let limiter = tokio::sync::Mutex::new(Limiter::default());
            let transport = MockTransport::new(vec![(
                200,
                json!({"status":"ok","results":[result(0.97, id, "Clair de lune")]}),
            )]);
            let outcome = verify_with(
                Request {
                    store: &store,
                    key: Some("test-key".into()),
                    track: &track,
                    verified_recording_id: Some(REQUESTED),
                    persist_verdict: false,
                    candidate: &candidate,
                    assessment: &assessment,
                    candidate_duration: Some(332.0),
                    deadline: Instant::now() + TOTAL_BUDGET,
                },
                |_| std::future::ready(Ok("AQAAfingerprint".into())),
                &transport,
                &limiter,
            )
            .await;
            assert_eq!(outcome.confirmed().is_some(), confirmed);
            assert!(store
                .retained_acoustid_verification(&key)
                .unwrap()
                .is_none());
        }
    }

    fn marion_request() -> Track {
        Track {
            id: "deezer:4364601611".into(),
            provider: "deezer".into(),
            provider_id: "4364601611".into(),
            title: "Marion's Theme (From \"Raiders of the Lost Ark\" / Live at Walt Disney Concert Hall, Los Angeles / 2019)".into(),
            artist: "Los Angeles Philharmonic".into(),
            duration_seconds: Some(251.),
            ..Track::default()
        }
    }

    fn marion_response(title: &str, artist: &str, duration: f64) -> Value {
        json!({"status":"ok","results":[{"id":"acoustid-1","score":0.97,"recordings":[
            {"id":REQUESTED,"title":title,"duration":duration,
             "artists":[{"name":artist}]}]}]})
    }

    #[test]
    fn annotated_request_accepts_a_reworded_musicbrainz_title_of_the_same_recording() {
        let expected = ExpectedRecording::from_track(&marion_request()).unwrap();
        // MusicBrainz: "Marion\u{2019}s Theme from \u{201c}Indiana Jones\u{201d}", 251.386 s.
        let body = marion_response(
            "Marion\u{2019}s Theme from \u{201c}Indiana Jones\u{201d}",
            "Los Angeles Philharmonic",
            251.386,
        );
        assert!(matches!(
            decide(&expected, &body),
            Some(Verdict::Confirmed { .. })
        ));
        // The earlier exact-title cache entry must not be reused.
        let mut unannotated = marion_request();
        unannotated.title = "Marion's Theme".into();
        let plain = ExpectedRecording::from_track(&unannotated).unwrap();
        assert_ne!(expected.cache_identity(), plain.cache_identity());
        // A request without an annotation keeps exact-title agreement.
        assert!(matches!(
            decide(&plain, &body),
            Some(Verdict::Different { .. })
        ));
        for (title, artist, duration) in [
            // another version word the request lacks
            (
                "Marion\u{2019}s Theme (Remix)",
                "Los Angeles Philharmonic",
                251.386,
            ),
            (
                "Marion\u{2019}s Theme from Indiana Jones Piano Version",
                "Los Angeles Philharmonic",
                251.386,
            ),
            // another title that merely starts alike
            (
                "Marion\u{2019}s Themes",
                "Los Angeles Philharmonic",
                251.386,
            ),
            ("Raiders March", "Los Angeles Philharmonic", 251.386),
            // other performer or runtime
            (
                "Marion\u{2019}s Theme from \u{201c}Indiana Jones\u{201d}",
                "Berliner Philharmoniker",
                251.386,
            ),
            (
                "Marion\u{2019}s Theme from \u{201c}Indiana Jones\u{201d}",
                "Los Angeles Philharmonic",
                305.,
            ),
        ] {
            let verdict = decide(&expected, &marion_response(title, artist, duration));
            assert!(
                matches!(verdict, Some(Verdict::Different { .. })),
                "{title} {artist} {duration}: {verdict:?}"
            );
        }
    }

    #[test]
    fn stage_name_alias_applies_only_with_the_matcher_evidence() {
        let mut request = marion_request();
        request.title = "Marion's Theme (from \"Raiders of the Lost Ark\")".into();
        request.artist = "Stjepan Hauser".into();
        let mut expected = ExpectedRecording::from_track(&request).unwrap();
        let body = marion_response(
            "Marion\u{2019}s Theme (from \u{201c}Raiders of the Lost Ark\u{201d})",
            "HAUSER",
            251.0,
        );
        assert!(matches!(
            decide(&expected, &body),
            Some(Verdict::Different { .. })
        ));
        let plain_identity = expected.cache_identity();
        expected.add_stage_name_alias();
        assert_ne!(plain_identity, expected.cache_identity());
        assert!(matches!(
            decide(&expected, &body),
            Some(Verdict::Confirmed { .. })
        ));
        // Only the family name is added, never another word.
        let other = marion_response(
            "Marion\u{2019}s Theme (from \u{201c}Raiders of the Lost Ark\u{201d})",
            "Stjepan",
            251.0,
        );
        assert!(matches!(
            decide(&expected, &other),
            Some(Verdict::Different { .. })
        ));
        // A single-word request artist has no family name.
        request.artist = "Cher".into();
        let mut single = ExpectedRecording::from_track(&request).unwrap();
        single.add_stage_name_alias();
        assert_eq!(single.artist_keys, vec!["cher".to_owned()]);
    }

    #[tokio::test]
    async fn different_recording_or_low_score_never_confirms() {
        let (_directory, store) = store();
        let limiter = tokio::sync::Mutex::new(Limiter::default());
        // Same title and artist, but another recording ID with a different
        // runtime: the audio belongs to another performance.
        let mut other = result(0.98, OTHER, "Clair de lune");
        other["recordings"][0]["duration"] = json!(290);
        let transport = MockTransport::new(vec![(200, json!({"status":"ok","results":[other]}))]);
        let outcome = run(
            &store,
            &kunzel(),
            &uncertain(),
            Some("test-key"),
            &transport,
            &limiter,
        )
        .await;
        assert_eq!(
            outcome,
            Outcome::Verdict {
                verdict: Verdict::Different {
                    recording_ids: vec![OTHER.into()]
                },
                cached: false
            }
        );
        let expected = ExpectedRecording::from_track(&kunzel()).unwrap();
        let low = json!({"status":"ok","results":[result(0.5, REQUESTED, "Clair de lune")]});
        assert_eq!(decide(&expected, &low), Some(Verdict::NoMatch));
        assert_eq!(decide(&expected, &json!({"status":"error"})), None);
        // Shared metadata cannot confirm another recording of the same song.
        let duplicate = json!({"status":"ok","results":[result(0.95, OTHER, "Clair de Lune")]});
        assert_eq!(
            decide(&expected, &duplicate),
            Some(Verdict::Different {
                recording_ids: vec![OTHER.into()]
            })
        );
        let both = json!({"status":"ok","results":[
            result(0.99, OTHER, "Clair de Lune"),
            result(0.95, REQUESTED, "Clair de Lune"),
        ]});
        assert!(
            matches!(decide(&expected, &both), Some(Verdict::Confirmed { recording_id, .. })
            if recording_id == REQUESTED)
        );
    }

    #[tokio::test]
    async fn musicbrainz_release_row_ignores_legacy_confirmation_of_a_different_recording() {
        let (_directory, store) = store();
        let limiter = tokio::sync::Mutex::new(Limiter::default());
        let release = "d0b8d1b1-05c3-4422-ae75-a5aae859d8dd";
        let release_url = format!("https://musicbrainz.org/release/{release}");
        let provider_id = format!("musicbrainz:{release}:1:2:1:{REQUESTED}");
        let track = Track {
            id: format!("catalog:{provider_id}"),
            provider: "catalog".into(),
            provider_id,
            source_url: release_url.clone(),
            provenance: json!({
                "sourceKind":"catalog", "catalogProvider":"musicbrainz", "sourceUrl":release_url,
                "releaseId":release, "recordingId":REQUESTED, "trackGuid":OTHER, "mediumPosition":1,
                "trackPosition":"2", "occurrence":1,
            }),
            ..kunzel()
        };
        let expected = ExpectedRecording::from_track(&track).unwrap();
        assert_eq!(expected.recording_id.as_deref(), Some(REQUESTED));
        let key = cache_key(&candidate().id, &expected);
        let stale = Verdict::Confirmed {
            recording_id: OTHER.into(),
            score: 0.99,
        };
        store
            .set_retained_acoustid_verification(&key, &json!({"verdict":stale}))
            .unwrap();
        assert!(cached_verdict(&store, &track, &candidate()).is_none());
        let transport = MockTransport::new(vec![(
            200,
            json!({"status":"ok","results":[
                result(0.95, REQUESTED, "Clair de lune"),
            ]}),
        )]);
        assert!(matches!(
            run(&store, &track, &uncertain(), Some("test-key"), &transport, &limiter).await,
            Outcome::Verdict { verdict: Verdict::Confirmed { recording_id, .. }, cached: false }
                if recording_id == REQUESTED
        ));
    }

    #[test]
    fn cached_rejection_from_an_older_matcher_is_ignored_but_current_ones_hold() {
        let (_directory, store) = store();
        let track = kunzel();
        let expected = ExpectedRecording::from_track(&track).unwrap();
        let key = cache_key(&candidate().id, &expected);
        let different = Verdict::Different {
            recording_ids: vec![OTHER.into()],
        };
        // Recorded before the matcher version existed (the live Rachmaninoff
        // failure): re-verify instead of trusting it.
        store
            .set_retained_acoustid_verification(&key, &json!({"verdict":different}))
            .unwrap();
        assert!(cached_verdict(&store, &track, &candidate()).is_none());
        store
            .set_retained_acoustid_verification(
                &key,
                &json!({"matcherVersion":MATCHER_LOGIC_VERSION - 1,"verdict":different}),
            )
            .unwrap();
        assert!(cached_verdict(&store, &track, &candidate()).is_none());
        store
            .set_retained_acoustid_verification(
                &key,
                &json!({"matcherVersion":MATCHER_LOGIC_VERSION,"verdict":different}),
            )
            .unwrap();
        assert_eq!(
            cached_verdict(&store, &track, &candidate()),
            Some(different)
        );
        // A confirmation names the exact recording and survives any version.
        let confirmed = Verdict::Confirmed {
            recording_id: REQUESTED.into(),
            score: 0.97,
        };
        store
            .set_retained_acoustid_verification(&key, &json!({"verdict":confirmed}))
            .unwrap();
        assert!(matches!(
            cached_verdict(&store, &track, &candidate()),
            Some(Verdict::Confirmed { .. })
        ));
    }

    #[tokio::test]
    async fn no_key_hard_conflict_or_short_audio_skip_without_work() {
        let (_directory, store) = store();
        let limiter = tokio::sync::Mutex::new(Limiter::default());
        let transport = MockTransport::new(Vec::new());
        assert_eq!(
            run(&store, &kunzel(), &uncertain(), None, &transport, &limiter).await,
            Outcome::Skipped(SkipReason::NoKey)
        );
        let mut conflict = uncertain();
        conflict.dimensions.version = Comparison::Conflict;
        conflict.reasons.push(MatchReason::VersionConflict);
        assert_eq!(
            run(
                &store,
                &kunzel(),
                &conflict,
                Some("test-key"),
                &transport,
                &limiter
            )
            .await,
            Outcome::Skipped(SkipReason::Ineligible)
        );
        let mut runtime = uncertain();
        runtime.dimensions.runtime = Comparison::Conflict;
        assert!(!metadata_only_blockers(&runtime));
        let mut accepted = uncertain();
        accepted.action = MatchAction::Accept;
        assert!(!metadata_only_blockers(&accepted));
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn rate_limit_response_backs_off_later_lookups() {
        let (_directory, store) = store();
        let limiter = tokio::sync::Mutex::new(Limiter::default());
        let transport = MockTransport::new(vec![(429, Value::Null)]);
        assert_eq!(
            run(
                &store,
                &kunzel(),
                &uncertain(),
                Some("test-key"),
                &transport,
                &limiter
            )
            .await,
            Outcome::Skipped(SkipReason::RateLimited)
        );
        assert_eq!(
            run(
                &store,
                &kunzel(),
                &uncertain(),
                Some("test-key"),
                &transport,
                &limiter
            )
            .await,
            Outcome::Skipped(SkipReason::RateLimited)
        );
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
        assert!(cached_verdict(&store, &kunzel(), &candidate()).is_none());
    }

    #[test]
    fn limiter_spaces_lookups_and_doubles_backoff_until_success() {
        let now = Instant::now();
        let far = now + Duration::from_secs(60);
        let mut limiter = Limiter::default();
        assert_eq!(limiter.reserve(now, far), Ok(now));
        assert_eq!(limiter.reserve(now, far), Ok(now + MIN_LOOKUP_INTERVAL));
        assert_eq!(
            limiter.reserve(now, now + MIN_LOOKUP_INTERVAL),
            Err(SlotDenied::PastDeadline)
        );
        limiter.record_status(now, 503);
        assert_eq!(
            limiter.reserve(now + Duration::from_secs(1), far),
            Err(SlotDenied::BackingOff)
        );
        let after = now + INITIAL_BACKOFF;
        assert!(limiter.reserve(after, far).is_ok());
        limiter.record_status(after, 429);
        assert_eq!(
            limiter.reserve(after + INITIAL_BACKOFF, far),
            Err(SlotDenied::BackingOff)
        );
        let later = after + INITIAL_BACKOFF * 2;
        assert!(limiter
            .reserve(later, far + Duration::from_secs(60))
            .is_ok());
        limiter.record_status(later, 200);
        assert_eq!(limiter.backoff, INITIAL_BACKOFF);
    }

    #[test]
    fn spotify_request_without_mbid_uses_title_artist_runtime_agreement() {
        let track = Track {
            id: "spotify:abc".into(),
            provider: "spotify".into(),
            provider_id: "abc".into(),
            title: "Totem".into(),
            artist: "Lamomali".into(),
            duration_seconds: Some(179.6),
            ..Track::default()
        };
        let expected = ExpectedRecording::from_track(&track).unwrap();
        assert!(expected.recording_id.is_none());
        let response = |title: &str, artist: &str, duration: f64| {
            json!({"status":"ok","results":[{"score":0.93,"recordings":[{"id":OTHER,"title":title,
                "duration":duration,"artists":[{"name":artist}]}]}]})
        };
        assert!(matches!(
            decide(&expected, &response("Totem", "Lamomali", 180.)),
            Some(Verdict::Confirmed { .. })
        ));
        assert!(matches!(
            decide(&expected, &response("Totem (Live)", "Lamomali", 180.)),
            Some(Verdict::Different { .. })
        ));
        assert!(matches!(
            decide(&expected, &response("Totem", "Other Band", 180.)),
            Some(Verdict::Different { .. })
        ));
        assert!(matches!(
            decide(&expected, &response("Totem", "Lamomali", 200.)),
            Some(Verdict::Different { .. })
        ));
        assert_eq!(excerpt_bytes(Some(128.)), 576_000);
        assert_eq!(excerpt_bytes(None), DEFAULT_EXCERPT_BYTES);
    }
}
