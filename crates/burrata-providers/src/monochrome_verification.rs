//! In-memory Cloudflare Turnstile proof for Monochrome's lossless resolver.
//!
//! Monochrome asks for an `X-Turnstile-JWT` header that only a person can earn
//! by ticking the Turnstile box on monochrome.st. A managed in-app webview
//! hands the captured JWT to [`MonochromeVerification::store`]; it lives only
//! in memory (never written to disk, never logged), expires after about an
//! hour, and is renewed by repeating the check.

use crate::monochrome_playback::MonochromePlaybackFailure;
use crate::monochrome_resolver::ResolverFailure;
use base64::Engine;
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Lifetime assumed when the token carries no usable `exp` claim.
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// Never trust a lifetime longer than this, whatever the token claims.
pub const MAX_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// A token this close to expiry is treated as already expired.
const EXPIRY_MARGIN: Duration = Duration::from_secs(30);
const MAX_JWT_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationError {
    Malformed,
    Expired,
}

impl VerificationError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Malformed => "Monochrome verification result was not recognized",
            Self::Expired => "Monochrome verification already expired; please try again",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationStatus {
    pub verified: bool,
    /// Seconds until the stored proof expires; 0 when not verified.
    pub expires_in_seconds: u64,
}

struct Stored {
    jwt: String,
    expires_at: SystemTime,
}

#[derive(Default)]
pub struct MonochromeVerification(Mutex<Option<Stored>>);

impl std::fmt::Debug for MonochromeVerification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonochromeVerification")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

/// Seconds since the epoch from the JWT payload's `exp` claim, when readable.
/// The signature is not checked: the resolver does that; this only bounds how
/// long the app keeps using the token.
pub fn jwt_expiry(jwt: &str) -> Option<u64> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.get("exp")?.as_u64()
}

fn well_formed(jwt: &str) -> bool {
    let parts: Vec<&str> = jwt.split('.').collect();
    !jwt.is_empty()
        && jwt.len() <= MAX_JWT_LEN
        && parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'=')
        })
}

impl MonochromeVerification {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep a freshly captured JWT. The expiry is the token's `exp` bounded to
    /// [`MAX_LIFETIME`], or [`DEFAULT_LIFETIME`] when it has none.
    pub fn store(&self, jwt: &str) -> Result<VerificationStatus, VerificationError> {
        self.store_at(jwt, SystemTime::now())
    }

    pub(crate) fn store_at(
        &self,
        jwt: &str,
        now: SystemTime,
    ) -> Result<VerificationStatus, VerificationError> {
        let jwt = jwt.trim();
        if !well_formed(jwt) {
            return Err(VerificationError::Malformed);
        }
        let latest = now + MAX_LIFETIME;
        let expires_at = match jwt_expiry(jwt) {
            Some(exp) => (UNIX_EPOCH + Duration::from_secs(exp)).min(latest),
            None => now + DEFAULT_LIFETIME,
        };
        if expires_at <= now + EXPIRY_MARGIN {
            return Err(VerificationError::Expired);
        }
        *self.0.lock().unwrap() = Some(Stored {
            jwt: jwt.to_owned(),
            expires_at,
        });
        Ok(self.status_at(now))
    }

    /// The stored JWT while it is still valid. Callers attach it as
    /// `X-Turnstile-JWT` and must not log it.
    pub fn current(&self) -> Option<String> {
        self.current_at(SystemTime::now())
    }

    pub(crate) fn current_at(&self, now: SystemTime) -> Option<String> {
        let mut guard = self.0.lock().unwrap();
        match guard.as_ref() {
            Some(stored) if stored.expires_at > now + EXPIRY_MARGIN => Some(stored.jwt.clone()),
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    pub fn status(&self) -> VerificationStatus {
        self.status_at(SystemTime::now())
    }

    pub(crate) fn status_at(&self, now: SystemTime) -> VerificationStatus {
        let remaining = self
            .0
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|stored| stored.expires_at.duration_since(now).ok())
            .filter(|remaining| *remaining > EXPIRY_MARGIN);
        VerificationStatus {
            verified: remaining.is_some(),
            expires_in_seconds: remaining.map_or(0, |d| d.as_secs()),
        }
    }
}

/// Whether a Monochrome playback failure is fixed by the person completing the
/// Turnstile check (shown as the "Monochrome needs a quick check" notice).
pub fn needs_user_verification(failure: &MonochromePlaybackFailure) -> bool {
    matches!(
        failure,
        MonochromePlaybackFailure::AuthUnavailable
            | MonochromePlaybackFailure::Resolver(
                ResolverFailure::VerificationRequired | ResolverFailure::Unauthorized
            )
    )
}

pub const NOTICE_TEXT: &str = "Monochrome needs a quick check";
/// Shown where no webview exists (web, server, Android without an in-app browser).
pub const UNSUPPORTED_HOST_TEXT: &str =
    "Monochrome lossless needs a quick check that can only be done in the Burrata desktop app";

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt_with(payload: &str) -> String {
        let enc = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!(
            "{}.{}.sig_nature-1",
            enc(r#"{"alg":"HS256"}"#),
            enc(payload)
        )
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn reads_exp_and_rejects_malformed_tokens() {
        let token = jwt_with(r#"{"exp":1700003600}"#);
        assert_eq!(jwt_expiry(&token), Some(1_700_003_600));
        assert_eq!(jwt_expiry(&jwt_with(r#"{"sub":"x"}"#)), None);
        let store = MonochromeVerification::new();
        for bad in ["", "abc", "a.b", "a.b.c.d", "a b.c.d", "a..c", "a.b.c\nx"] {
            assert_eq!(
                store.store_at(bad, at(1_700_000_000)),
                Err(VerificationError::Malformed),
                "{bad:?}"
            );
        }
        assert!(!store.status_at(at(1_700_000_000)).verified);
    }

    #[test]
    fn expiry_is_bounded_to_one_hour_and_lapses() {
        let store = MonochromeVerification::new();
        let now = at(1_700_000_000);
        // A far-future exp is clamped to one hour.
        let far = jwt_with(r#"{"exp":1800000000}"#);
        let status = store.store_at(&far, now).unwrap();
        assert!(status.verified);
        assert_eq!(status.expires_in_seconds, 3600);
        assert_eq!(store.current_at(now).as_deref(), Some(far.as_str()));
        // Near the end it counts as expired and the token is dropped.
        assert!(store.current_at(now + Duration::from_secs(3580)).is_none());
        assert!(!store.status_at(now).verified);
        // No exp claim uses the default hour.
        let plain = jwt_with(r#"{"sub":"x"}"#);
        assert_eq!(
            store.store_at(&plain, now).unwrap().expires_in_seconds,
            3600
        );
        // A short exp is honoured.
        let short = jwt_with(r#"{"exp":1700000600}"#);
        assert_eq!(store.store_at(&short, now).unwrap().expires_in_seconds, 600);
        // Already-expired tokens are refused and keep nothing.
        store.clear();
        let old = jwt_with(r#"{"exp":1699999000}"#);
        assert_eq!(store.store_at(&old, now), Err(VerificationError::Expired));
        assert!(store.current_at(now).is_none());
    }

    #[test]
    fn repeating_the_check_replaces_the_proof_and_debug_never_shows_it() {
        let store = MonochromeVerification::new();
        let now = at(1_700_000_000);
        store
            .store_at(&jwt_with(r#"{"exp":1700000600}"#), now)
            .unwrap();
        let fresh = jwt_with(r#"{"exp":1700003000}"#);
        store.store_at(&fresh, now).unwrap();
        assert_eq!(store.current_at(now).as_deref(), Some(fresh.as_str()));
        let debug = format!("{store:?}");
        assert!(
            !debug.contains(&fresh) && !debug.contains("sig_nature"),
            "{debug}"
        );
        store.clear();
        assert_eq!(store.status_at(now).expires_in_seconds, 0);
    }

    #[test]
    fn only_verification_failures_ask_for_the_check() {
        assert!(needs_user_verification(
            &MonochromePlaybackFailure::AuthUnavailable
        ));
        assert!(needs_user_verification(
            &MonochromePlaybackFailure::Resolver(ResolverFailure::VerificationRequired)
        ));
        assert!(!needs_user_verification(
            &MonochromePlaybackFailure::Resolver(ResolverFailure::RateLimited)
        ));
        assert!(!needs_user_verification(
            &MonochromePlaybackFailure::Cancelled
        ));
    }
}
