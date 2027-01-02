//! Optional, ephemeral lossless playback path for the Monochrome resolver.
//!
//! This module deliberately has no credential discovery. The application must
//! inject an authorized auth source and a bounded native relay before any
//! resolver request can occur.

use crate::{
    models::{Candidate, Track},
    monochrome_resolver::{
        assess_playback_resource_with, AuthConfig, EphemeralMediaKey, RecordingRequest,
        ResolverClient, ResolverFailure, ResolverMatchFailure, TargetQuality,
    },
    playback_util::PlaybackDeadline,
    recording_match::{MatchAssessment, MatchLevel},
};
use burrata_core::audio_source::AudioSource;
use serde_json::{json, Value};
use std::{fmt, path::PathBuf, sync::Arc};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSourceFailure {
    Unavailable,
    Failed,
}

/// Explicitly authorized source of a current or freshly refreshed resolver
/// auth lease. Implementations must not scrape browser profiles or copy
/// provider credentials implicitly.
#[async_trait::async_trait]
pub trait MonochromeAuthSource: Send + Sync {
    async fn current_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure>;

    async fn fresh_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
        Ok(None)
    }

    /// Bare HTTPS origin of the resolver, when the auth source learned one
    /// (from the person's own check). `None` uses the service's default.
    fn endpoint(&self) -> Option<String> {
        None
    }

    /// The playback session the site's own page created for the person
    /// (current monochrome.st protocol: `GET /v2/play/{id}?q=lossless&s=...`).
    async fn current_session(&self) -> Option<PlaybackSession> {
        None
    }

    /// The site refused the session; forget it and ask the person to open the
    /// site again.
    async fn session_rejected(&self, _session: &str) {}
}

/// In-memory playback session value and its HTTPS monochrome.st origin.
#[derive(Clone)]
pub struct PlaybackSession {
    pub session: String,
    pub origin: String,
}

impl fmt::Debug for PlaybackSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaybackSession")
            .field("session", &"[REDACTED]")
            .field("origin", &self.origin)
            .finish()
    }
}

/// Identifies a resolver result produced by the session play endpoint.
pub const PLAY_RESOLVER_SOURCE: &str = "play";

/// Adapts an accepted encrypted resource to the bounded native relay. The
/// concrete production adapter is expected to retain its registered lease in
/// AudioSource so preload/adoption and disposal follow normal source ownership.
#[async_trait::async_trait]
pub trait MonochromeResourceRegistrar: Send + Sync {
    async fn register_cenc(
        &self,
        generation: u64,
        track_id: &str,
        remote_url: &str,
        media_key: EphemeralMediaKey,
        ffmpeg: PathBuf,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> Result<AudioSource, String>;
}

#[derive(Debug)]
pub enum MonochromePlaybackFailure {
    AuthUnavailable,
    AuthFailed,
    Resolver(ResolverFailure),
    Match(ResolverMatchFailure),
    ResourceUnavailable,
    Cancelled,
    Deadline,
    Relay,
}

impl MonochromePlaybackFailure {
    pub fn code(&self) -> &'static str {
        match self {
            Self::AuthUnavailable => "auth_unavailable",
            Self::AuthFailed => "auth_failed",
            Self::Resolver(ResolverFailure::Unauthorized) => "resolver_unauthorized",
            Self::Resolver(ResolverFailure::Forbidden) => "resolver_forbidden",
            Self::Resolver(ResolverFailure::VerificationRequired) => {
                "resolver_verification_required"
            }
            Self::Resolver(ResolverFailure::RateLimited) => "resolver_rate_limited",
            Self::Resolver(ResolverFailure::NotFound) => "resolver_not_found",
            Self::Resolver(ResolverFailure::Http(_)) => "resolver_http_error",
            Self::Resolver(ResolverFailure::InvalidRequest) => "resolver_invalid_request",
            Self::Resolver(ResolverFailure::InvalidAuth) => "resolver_invalid_auth",
            Self::Resolver(ResolverFailure::Transport) => "resolver_transport_error",
            Self::Resolver(ResolverFailure::ResponseTooLarge) => "resolver_response_too_large",
            Self::Resolver(ResolverFailure::InvalidResponse) => "resolver_invalid_response",
            Self::Match(ResolverMatchFailure::MissingRecordingIdentity) => "match_missing_identity",
            Self::Match(ResolverMatchFailure::SourceBindingMismatch) => "match_source_binding",
            Self::Match(ResolverMatchFailure::ConflictingIsrc) => "match_conflicting_isrc",
            Self::Match(ResolverMatchFailure::UnsupportedResource) => "match_unsupported_resource",
            Self::Match(ResolverMatchFailure::MatchRejected) => "match_rejected",
            Self::ResourceUnavailable => "resource_unavailable",
            Self::Cancelled => "cancelled",
            Self::Deadline => "deadline",
            Self::Relay => "relay_failed",
        }
    }
}

impl fmt::Display for MonochromePlaybackFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AuthUnavailable => "Monochrome resolver authorization is unavailable",
            Self::AuthFailed => "Monochrome resolver authorization could not be refreshed",
            Self::Resolver(_) => "Monochrome resolver request failed",
            Self::Match(_) => "Monochrome resolver result did not pass recording verification",
            Self::ResourceUnavailable => {
                "Monochrome resolver returned no supported lossless resource"
            }
            Self::Cancelled => "Cancelled",
            Self::Deadline => "Playback source resolution exceeded its deadline",
            Self::Relay => "Monochrome media resource could not be registered for native playback",
        })
    }
}

pub struct MonochromePlaybackService {
    client: ResolverClient,
    auth: Arc<dyn MonochromeAuthSource>,
    registrar: Arc<dyn MonochromeResourceRegistrar>,
}

impl fmt::Debug for MonochromePlaybackService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonochromePlaybackService")
            .field("client", &self.client)
            .field("auth", &"[INJECTED]")
            .field("registrar", &"[INJECTED]")
            .finish()
    }
}

pub struct MonochromeResolvedPlayback {
    pub candidate: Candidate,
    pub source: AudioSource,
    pub quality: Value,
    pub duration: Option<f64>,
}

pub fn same_resolver_identity(old: &Candidate, new: &Candidate) -> bool {
    let old_metadata = old.source_metadata.as_ref();
    let new_metadata = new.source_metadata.as_ref();
    old.provider == "monochrome"
        && new.provider == "monochrome"
        && old.id == new.id
        && old_metadata
            .and_then(|metadata| metadata.get("resolverProtocol"))
            .and_then(Value::as_str)
            == Some("v2")
        && old_metadata.and_then(|metadata| metadata.get("trackId"))
            == new_metadata.and_then(|metadata| metadata.get("trackId"))
        && old_metadata.and_then(|metadata| metadata.get("resolverSource"))
            == new_metadata.and_then(|metadata| metadata.get("resolverSource"))
        && new_metadata
            .and_then(|metadata| metadata.get("resolverProtocol"))
            .and_then(Value::as_str)
            == Some("v2")
}

impl MonochromePlaybackService {
    pub fn new(
        endpoint: &str,
        auth: Arc<dyn MonochromeAuthSource>,
        registrar: Arc<dyn MonochromeResourceRegistrar>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            client: ResolverClient::new(endpoint)?,
            auth,
            registrar,
        })
    }

    /// Resolve one verified lossless CENC resource. `Ok(None)` means the
    /// resolver did not produce an eligible path; errors are stable and safe
    /// for logs. No auth or media data is persisted by this service.
    pub async fn resolve(
        &self,
        requested: &Track,
        level: MatchLevel,
        assess: &(dyn Fn(&Candidate) -> MatchAssessment + Sync),
        ffmpeg: PathBuf,
        generation: u64,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
        target: burrata_core::audio_quality::QualityTarget,
    ) -> Result<Option<MonochromeResolvedPlayback>, MonochromePlaybackFailure> {
        use burrata_core::audio_quality::LosslessTier;
        let mut tier = match target.lossless_tier() {
            LosslessTier::HiRes => TargetQuality::HiResLossless,
            _ => TargetQuality::Lossless,
        };
        if let Some(session) =
            bounded(deadline, cancel.clone(), self.auth.current_session()).await?
        {
            return self
                .resolve_with_session(requested, &session, assess, ffmpeg, deadline, cancel)
                .await;
        }
        let auth = bounded(deadline, cancel.clone(), self.auth.current_auth())
            .await?
            .map_err(|_| MonochromePlaybackFailure::AuthFailed)?
            .ok_or(MonochromePlaybackFailure::AuthUnavailable)?;

        let client = match self.auth.endpoint() {
            Some(endpoint) => {
                ResolverClient::new(&endpoint).map_err(|_| MonochromePlaybackFailure::AuthFailed)?
            }
            None => self.client.clone(),
        };
        let request = RecordingRequest {
            title: requested.title.clone(),
            artists: vec![requested.artist.clone()],
            album: requested.album.clone(),
            isrc: requested.isrc.clone(),
            duration_seconds: requested.duration_seconds,
            quality: tier,
        };
        let mut response =
            match bounded(deadline, cancel.clone(), client.resolve(&request, &auth)).await? {
                Ok(response) => response,
                Err(error) if error.needs_turnstile_refresh() => {
                    let fresh = bounded(deadline, cancel.clone(), self.auth.fresh_auth())
                        .await?
                        .map_err(|_| MonochromePlaybackFailure::AuthFailed)?
                        // No new proof: keep the resolver's own refusal so the caller
                        // can tell it needs the person's check.
                        .ok_or(MonochromePlaybackFailure::Resolver(error))?;
                    bounded(deadline, cancel.clone(), client.resolve(&request, &fresh))
                        .await?
                        .map_err(MonochromePlaybackFailure::Resolver)?
                }
                Err(error) => return Err(MonochromePlaybackFailure::Resolver(error)),
            };
        // Hi-res above the owner's cap: ask once more for plain lossless.
        if matches!(tier, TargetQuality::HiResLossless)
            && response
                .resources
                .iter()
                .any(|r| target.exceeds_cap(r.sample_rate_hz, r.bit_depth))
        {
            tier = TargetQuality::Lossless;
            let retry = RecordingRequest {
                quality: tier,
                ..request.clone()
            };
            if let Ok(Ok(smaller)) =
                bounded(deadline, cancel.clone(), client.resolve(&retry, &auth)).await
            {
                response = smaller;
            }
        }
        // The caller's assessment applies the user's matching level, Flexible
        // options and alias context, as the main source pipeline does.
        let assessed = match assess_playback_resource_with(requested, &response, assess) {
            Ok(value) => value,
            Err(ResolverMatchFailure::UnsupportedResource) => return Ok(None),
            Err(error) => return Err(MonochromePlaybackFailure::Match(error)),
        };
        let Some(key) = assessed.resource.media_key.clone() else {
            return Ok(None);
        };
        let track_id = assessed
            .candidate
            .source_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("trackId"))
            .and_then(Value::as_str)
            .ok_or(MonochromePlaybackFailure::ResourceUnavailable)?;
        let source = bounded(
            deadline,
            cancel.clone(),
            self.registrar.register_cenc(
                generation,
                track_id,
                &assessed.resource.url,
                key,
                ffmpeg,
                deadline,
                cancel,
            ),
        )
        .await?
        .map_err(|_| MonochromePlaybackFailure::Relay)?;

        let candidate = assessed.candidate.clone();
        let resource = assessed.resource;
        let quality = json!({
            "provider": "monochrome",
            "resourceKind": resource.kind,
            "delivery": "direct",
            "codec": resource.codec,
            "container": resource.container,
            "mimeType": resource.mime_type,
            "lossless": resource.lossless,
            "quality": resource.quality,
            "bitDepth": resource.bit_depth,
            "sampleRateHz": resource.sample_rate_hz,
            "channels": resource.channels,
            "bitrateKbps": resource.bitrate_kbps,
            "source": resource.source,
            "matchLevel": format!("{level:?}").to_ascii_lowercase(),
            "qualityNote": target.downgrade_note(
                resource.codec.as_deref().unwrap_or(""),
                resource.lossless == Some(true),
                resource.bitrate_kbps.map(f64::from),
            ).or_else(|| {
                (matches!(target.lossless_tier(), LosslessTier::HiRes)
                    && !matches!(tier, TargetQuality::HiResLossless)
                    && resource.sample_rate_hz.is_some_and(|rate| rate <= 48_000))
                .then(|| "Hi-res unavailable from this source — playing lossless".to_owned())
            }),
        });
        Ok(Some(MonochromeResolvedPlayback {
            duration: candidate.duration_seconds,
            candidate,
            source,
            quality,
        }))
    }

    async fn next_session(
        &self,
        failed: &PlaybackSession,
        refreshed: &mut bool,
    ) -> Result<PlaybackSession, MonochromePlaybackFailure> {
        self.auth.session_rejected(&failed.session).await;
        if !std::mem::replace(refreshed, true) {
            if let Some(next) = self
                .auth
                .current_session()
                .await
                .filter(|next| next.session != failed.session)
            {
                return Ok(next);
            }
        }
        Err(MonochromePlaybackFailure::Resolver(
            ResolverFailure::Unauthorized,
        ))
    }

    /// Current monochrome.st protocol: find the catalog entry (shared match
    /// policy), ask `/v2/play/{id}?q=lossless` with the person's own session,
    /// and play the returned direct URL. Only a lossless result is used; the
    /// normal source plays otherwise.
    async fn resolve_with_session(
        &self,
        requested: &Track,
        session: &PlaybackSession,
        assess: &(dyn Fn(&Candidate) -> MatchAssessment + Sync),
        ffmpeg: PathBuf,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<MonochromeResolvedPlayback>, MonochromePlaybackFailure> {
        let catalog =
            crate::monochrome::Client::new().map_err(|_| MonochromePlaybackFailure::Relay)?;
        let (candidates, _) = bounded(deadline, cancel.clone(), async {
            catalog
                .candidates_for_tracks_until(
                    std::slice::from_ref(requested),
                    cancel.clone(),
                    deadline.instant(),
                )
                .await
        })
        .await?;
        let chosen = candidates.into_iter().take(8).find_map(|mut candidate| {
            let id = candidate.id.strip_prefix("monochrome:")?.to_owned();
            let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
            metadata["resolverProtocol"] = json!("v2");
            metadata["trackId"] = json!(id);
            metadata["resolverSource"] = json!(PLAY_RESOLVER_SOURCE);
            (assess(&candidate).action == crate::recording_match::MatchAction::Accept)
                .then_some((id, candidate))
        });
        let Some((id, candidate)) = chosen else {
            return Err(MonochromePlaybackFailure::Match(
                ResolverMatchFailure::MatchRejected,
            ));
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|_| MonochromePlaybackFailure::Relay)?;
        let mut session = session.clone();
        let mut refreshed = false;
        let response = loop {
            let mut play = url::Url::parse(&session.origin)
                .and_then(|base| base.join(&format!("/v2/play/{id}")))
                .map_err(|_| MonochromePlaybackFailure::AuthFailed)?;
            play.query_pairs_mut()
                .append_pair("q", "lossless")
                .append_pair("s", &session.session);
            let response = bounded(deadline, cancel.clone(), async {
                client
                    .get(play)
                    .header(reqwest::header::ACCEPT, "application/json")
                    .send()
                    .await
            })
            .await?
            .map_err(|_| MonochromePlaybackFailure::Resolver(ResolverFailure::Transport))?;
            if response.status().as_u16() != 401 {
                break response;
            }
            session = bounded(
                deadline,
                cancel.clone(),
                self.next_session(&session, &mut refreshed),
            )
            .await??;
        };
        match response.status().as_u16() {
            200..=299 => {}
            404 => return Ok(None),
            429 => {
                return Err(MonochromePlaybackFailure::Resolver(
                    ResolverFailure::RateLimited,
                ))
            }
            code => {
                return Err(MonochromePlaybackFailure::Resolver(ResolverFailure::Http(
                    code,
                )))
            }
        }
        let body: Value = bounded(deadline, cancel.clone(), response.json::<Value>())
            .await?
            .map_err(|_| MonochromePlaybackFailure::Resolver(ResolverFailure::InvalidResponse))?;
        let url = body["url"]
            .as_str()
            .filter(|url| !url.is_empty() && url.len() <= 4096)
            .ok_or(MonochromePlaybackFailure::Resolver(
                ResolverFailure::InvalidResponse,
            ))?;
        let parsed = url::Url::parse(url)
            .ok()
            .filter(|parsed| parsed.scheme() == "https" && parsed.username().is_empty())
            .ok_or(MonochromePlaybackFailure::ResourceUnavailable)?;
        crate::acquisition::validate_source_url(parsed.as_str(), "direct")
            .map_err(|_| MonochromePlaybackFailure::ResourceUnavailable)?;
        let lossless = body["lossless"].as_bool() == Some(true)
            || body["quality"]
                .as_str()
                .is_some_and(|q| q.eq_ignore_ascii_case("lossless"));
        if !lossless {
            return Ok(None);
        }
        // The page appends its session to URLs on the site's own host.
        let mut stream = parsed;
        if stream
            .host_str()
            .is_some_and(|host| host == "monochrome.st" || host.ends_with(".monochrome.st"))
        {
            stream.query_pairs_mut().append_pair("s", &session.session);
        }
        let source = AudioSource {
            input: stream.to_string(),
            ffmpeg,
            headers: Vec::new(),
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        let quality = json!({
            "provider": "monochrome",
            "delivery": "direct",
            // What was asked for. The site names no codec, so only the opened
            // stream can say what came and whether it is lossless.
            "quality": "lossless",
            "source": PLAY_RESOLVER_SOURCE,
            "protocol": "play",
        });
        Ok(Some(MonochromeResolvedPlayback {
            duration: candidate.duration_seconds,
            candidate,
            source,
            quality,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct NoAuth(AtomicUsize);
    #[async_trait::async_trait]
    impl MonochromeAuthSource for NoAuth {
        async fn current_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }
    }

    struct NeverRegister;
    #[async_trait::async_trait]
    impl MonochromeResourceRegistrar for NeverRegister {
        async fn register_cenc(
            &self,
            _: u64,
            _: &str,
            _: &str,
            _: EphemeralMediaKey,
            _: PathBuf,
            _: PlaybackDeadline,
            _: watch::Receiver<bool>,
        ) -> Result<AudioSource, String> {
            panic!("registrar must not be reached without auth")
        }
    }

    fn candidate(id: &str, source: &str) -> Candidate {
        Candidate {
            id: format!("monochrome:{id}"),
            provider: "monochrome".into(),
            source_metadata: Some(json!({
                "resolverProtocol":"v2",
                "trackId":id,
                "resolverSource":source,
            })),
            ..Candidate::default()
        }
    }

    #[tokio::test]
    async fn a_rejected_session_can_be_replaced_only_once() {
        struct Sessions(AtomicUsize);
        #[async_trait::async_trait]
        impl MonochromeAuthSource for Sessions {
            async fn current_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
                Ok(None)
            }
            async fn current_session(&self) -> Option<PlaybackSession> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Some(PlaybackSession {
                    session: "second".into(),
                    origin: "https://resolver.example".into(),
                })
            }
        }
        let auth = Arc::new(Sessions(AtomicUsize::new(0)));
        let service = MonochromePlaybackService::new(
            "https://resolver.example",
            auth.clone(),
            Arc::new(NeverRegister),
        )
        .unwrap();
        let first = PlaybackSession {
            session: "first".into(),
            origin: "https://resolver.example".into(),
        };
        let mut refreshed = false;
        let second = service.next_session(&first, &mut refreshed).await.unwrap();
        assert!(service.next_session(&second, &mut refreshed).await.is_err());
        assert_eq!(auth.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn resolver_refresh_is_limited_to_auth_challenges() {
        assert!(ResolverFailure::Unauthorized.needs_turnstile_refresh());
        assert!(ResolverFailure::VerificationRequired.needs_turnstile_refresh());
        assert!(!ResolverFailure::Forbidden.needs_turnstile_refresh());
        assert!(!ResolverFailure::RateLimited.needs_turnstile_refresh());
    }

    #[test]
    fn recovery_requires_same_stable_v2_id_and_source() {
        let old = candidate("B0ABC123", "amazon");
        assert!(same_resolver_identity(
            &old,
            &candidate("B0ABC123", "amazon")
        ));
        assert!(!same_resolver_identity(
            &old,
            &candidate("B0ABC124", "amazon")
        ));
        assert!(!same_resolver_identity(
            &old,
            &candidate("B0ABC123", "tidal")
        ));
        let legacy = Candidate {
            provider: "monochrome".into(),
            ..Candidate::default()
        };
        assert!(!same_resolver_identity(&legacy, &old));
    }

    #[tokio::test]
    async fn route_is_inert_without_explicit_auth_and_honors_cancel() {
        let auth = Arc::new(NoAuth(AtomicUsize::new(0)));
        let service = MonochromePlaybackService::new(
            "https://resolver.example",
            auth.clone(),
            Arc::new(NeverRegister),
        )
        .unwrap();
        let track = Track {
            title: "Title".into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        let deadline = PlaybackDeadline::after(std::time::Duration::from_secs(3));
        let (_cancel_tx, cancel) = watch::channel(false);
        let result = service
            .resolve(
                &track,
                MatchLevel::Balanced,
                &|candidate| {
                    crate::recording_match::assess(
                        &track,
                        candidate,
                        MatchLevel::Balanced,
                        crate::recording_match::MatchStage::Resolved,
                    )
                },
                PathBuf::new(),
                1,
                deadline,
                cancel,
                burrata_core::audio_quality::current_target(),
            )
            .await;
        assert!(matches!(
            result,
            Err(MonochromePlaybackFailure::AuthUnavailable)
        ));
        assert_eq!(auth.0.load(Ordering::SeqCst), 1);

        let (cancel_tx, cancel) = watch::channel(false);
        cancel_tx.send_replace(true);
        let result = service
            .resolve(
                &track,
                MatchLevel::Balanced,
                &|candidate| {
                    crate::recording_match::assess(
                        &track,
                        candidate,
                        MatchLevel::Balanced,
                        crate::recording_match::MatchStage::Resolved,
                    )
                },
                PathBuf::new(),
                1,
                deadline,
                cancel,
                burrata_core::audio_quality::current_target(),
            )
            .await;
        assert!(matches!(result, Err(MonochromePlaybackFailure::Cancelled)));
        assert_eq!(auth.0.load(Ordering::SeqCst), 1);
    }
}

async fn bounded<T, F>(
    deadline: PlaybackDeadline,
    cancel: watch::Receiver<bool>,
    future: F,
) -> Result<T, MonochromePlaybackFailure>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        _ = crate::playback_util::wait_for_cancellation(cancel) => Err(MonochromePlaybackFailure::Cancelled),
        _ = tokio::time::sleep_until(deadline.instant()) => Err(MonochromePlaybackFailure::Deadline),
        result = future => Ok(result),
    }
}
