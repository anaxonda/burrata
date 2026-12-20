//! In-memory Cloudflare Turnstile proof for Monochrome's lossless resolver.
//!
//! Monochrome asks for an `X-Turnstile-JWT` header that only a person can earn
//! by ticking the Turnstile box on monochrome.st. A managed in-app webview
//! hands the captured JWT to [`MonochromeVerification::store`]; it lives only
//! in memory (never written to disk by Burrata, never logged; a session the site itself saved in the check window's profile is only read), expires after about an
//! hour, and is renewed by repeating the check.

use crate::monochrome_playback::{
    AuthSourceFailure, MonochromeAuthSource, MonochromePlaybackFailure,
};
use crate::monochrome_resolver::{AuthConfig, ResolverFailure};
use base64::Engine;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Lifetime assumed when the token carries no usable `exp` claim.
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// Never trust a lifetime longer than this, whatever the token claims.
pub const MAX_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// A token this close to expiry is treated as already expired.
const EXPIRY_MARGIN: Duration = Duration::from_secs(30);
/// Sessions are bounded to a day whatever the site reports.
pub const MAX_SESSION_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// Where the site's own page creates playback sessions.
pub const DEFAULT_SESSION_ORIGIN: &str = "https://conductor.monochrome.st";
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
    /// Resolver origin and API bearer the monochrome.st page itself used with
    /// this proof (captured from the check window, held in memory only).
    origin: Option<String>,
    api_token: Option<String>,
}

/// The resolver origin must be monochrome.st or one of its subdomains, over HTTPS,
/// so a page that navigated elsewhere cannot point the resolver at another host.
pub fn validated_origin(origin: &str) -> Option<String> {
    let url = url::Url::parse(origin).ok()?;
    let host = url.host_str()?;
    let ok = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && (host == "monochrome.st" || host.ends_with(".monochrome.st"));
    ok.then(|| format!("https://{host}"))
}

/// Strip a leading `Bearer ` and refuse anything that is not a plain token.
fn bearer_token(value: &str) -> Option<String> {
    let token = value.trim();
    let token = token
        .strip_prefix("Bearer ")
        .or_else(|| token.strip_prefix("bearer "))
        .unwrap_or(token)
        .trim();
    (!token.is_empty() && token.len() <= 4096 && token.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| token.to_owned())
}

/// The playback session monochrome.st itself created for the person in the
/// check window (`localStorage["playback-session"]`, from `POST /session`).
/// Held in memory only; used as the `s` query value on the resolver origin.
struct SessionStored {
    session: String,
    expires_at: SystemTime,
    origin: String,
}

/// Where the check window's persistent profile lives, and the one session value the site refused (so it is not re-read from disk).
#[derive(Default)]
struct PersistedSource {
    dir: Option<PathBuf>,
    rejected: Option<String>,
}

#[derive(Default)]
pub struct MonochromeVerification(
    Mutex<Option<Stored>>,
    Mutex<Option<SessionStored>>,
    Mutex<PersistedSource>,
);

/// A persisted session must still have this much life left to be used.
const PERSISTED_MARGIN: Duration = Duration::from_secs(60);

/// The session monochrome.st itself earned and keeps in the check window's own profile
/// (`localStorage["playback-session"]` = `{"session": "...", "expires": <unix seconds>}`), read-only.
/// `profile` is the check window's data directory. The value is UTF-16LE in WebKit's SQLite `ItemTable`.
/// Returns (session, expires) when present, well formed and not about to expire. Nothing is logged or written.
pub fn read_persisted_session(profile: &Path, now: SystemTime) -> Option<(String, u64)> {
    let candidates = [
        profile
            .join("localstorage")
            .join("https_monochrome.st_0.localstorage"),
        profile.join("https_monochrome.st_0.localstorage"),
    ];
    let file = candidates.iter().find(|path| path.is_file())?;
    let connection = rusqlite::Connection::open_with_flags(
        file,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let raw: Vec<u8> = connection
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'playback-session'",
            [],
            |row| match row.get_ref(0)? {
                rusqlite::types::ValueRef::Blob(bytes) => Ok(bytes.to_vec()),
                rusqlite::types::ValueRef::Text(bytes) => Ok(bytes.to_vec()),
                _ => Err(rusqlite::Error::InvalidQuery),
            },
        )
        .ok()?;
    let text = decode_storage_value(&raw)?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let session = value.get("session")?.as_str()?.trim().to_owned();
    let expires = value.get("expires")?.as_f64()?;
    if !expires.is_finite() || expires <= 0.0 {
        return None;
    }
    let expires = expires as u64;
    if epoch_plus(expires)? <= now + PERSISTED_MARGIN {
        return None;
    }
    Some((session, expires))
}

/// WebKit stores localStorage values as UTF-16LE; tolerate plain UTF-8 too.
fn decode_storage_value(raw: &[u8]) -> Option<String> {
    if raw.len() >= 2
        && raw.len() % 2 == 0
        && raw.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 2 >= raw.len() / 2
    {
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units).ok();
    }
    String::from_utf8(raw.to_vec()).ok()
}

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
/// `UNIX_EPOCH + secs`, or `None` when the platform cannot represent it (a garbage expiry must not panic).
fn epoch_plus(secs: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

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

    /// Keep what the check window observed: the page's own JWT plus the resolver
    /// origin and API bearer it sent with it. A bad origin or token is dropped
    /// (the proof is still kept); the resolver then reports the check as missing.
    pub fn store_capture(
        &self,
        jwt: &str,
        origin: Option<&str>,
        authorization: Option<&str>,
    ) -> Result<VerificationStatus, VerificationError> {
        self.store_capture_at(jwt, origin, authorization, SystemTime::now())
    }

    pub(crate) fn store_capture_at(
        &self,
        jwt: &str,
        origin: Option<&str>,
        authorization: Option<&str>,
        now: SystemTime,
    ) -> Result<VerificationStatus, VerificationError> {
        let status = self.store_at(jwt, now)?;
        if let Some(stored) = self.0.lock().unwrap().as_mut() {
            stored.origin = origin.and_then(validated_origin);
            stored.api_token = authorization.and_then(bearer_token);
        }
        Ok(status)
    }

    /// Resolver origin, API bearer and JWT while the proof is valid.
    pub(crate) fn current_parts_at(
        &self,
        now: SystemTime,
    ) -> Option<(Option<String>, Option<String>, String)> {
        let jwt = self.current_at(now)?;
        let guard = self.0.lock().unwrap();
        let stored = guard.as_ref()?;
        Some((stored.origin.clone(), stored.api_token.clone(), jwt))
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
            Some(exp) => epoch_plus(exp)
                .ok_or(VerificationError::Malformed)?
                .min(latest),
            None => now + DEFAULT_LIFETIME,
        };
        if expires_at <= now + EXPIRY_MARGIN {
            return Err(VerificationError::Expired);
        }
        *self.0.lock().unwrap() = Some(Stored {
            jwt: jwt.to_owned(),
            expires_at,
            origin: None,
            api_token: None,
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
        *self.1.lock().unwrap() = None;
    }

    /// Keep the playback session the site's own page created. `expires` is
    /// epoch seconds as reported by the site; the lifetime is bounded to
    /// [`MAX_SESSION_LIFETIME`]. The origin must be a monochrome.st host.
    pub fn store_session(
        &self,
        session: &str,
        expires: Option<u64>,
        origin: Option<&str>,
    ) -> Result<VerificationStatus, VerificationError> {
        self.store_session_at(session, expires, origin, SystemTime::now())
    }

    pub(crate) fn store_session_at(
        &self,
        session: &str,
        expires: Option<u64>,
        origin: Option<&str>,
        now: SystemTime,
    ) -> Result<VerificationStatus, VerificationError> {
        let session = session.trim();
        if session.is_empty()
            || session.len() > 4096
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'='))
        {
            return Err(VerificationError::Malformed);
        }
        let latest = now + MAX_SESSION_LIFETIME;
        let expires_at = match expires.filter(|exp| *exp > 0) {
            Some(exp) => epoch_plus(exp)
                .ok_or(VerificationError::Malformed)?
                .min(latest),
            None => now + DEFAULT_LIFETIME,
        };
        if expires_at <= now + EXPIRY_MARGIN {
            return Err(VerificationError::Expired);
        }
        let origin = origin
            .and_then(validated_origin)
            .unwrap_or_else(|| DEFAULT_SESSION_ORIGIN.to_owned());
        *self.1.lock().unwrap() = Some(SessionStored {
            session: session.to_owned(),
            expires_at,
            origin,
        });
        Ok(self.status_at(now))
    }

    /// Session value and resolver origin while the session is valid.
    pub(crate) fn current_session_at(&self, now: SystemTime) -> Option<(String, String)> {
        let mut guard = self.1.lock().unwrap();
        match guard.as_ref() {
            Some(stored) if stored.expires_at > now + EXPIRY_MARGIN => {
                Some((stored.session.clone(), stored.origin.clone()))
            }
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    }

    pub fn clear_session(&self) {
        *self.1.lock().unwrap() = None;
    }

    /// Where the check window keeps its persistent profile; sessions the person already earned there are reused after restarts and upgrades.
    pub fn set_persisted_profile(&self, dir: PathBuf) {
        self.2.lock().unwrap().dir = Some(dir);
    }

    /// Use the session persisted in the check window's profile when none is held in memory. The lifetime is the site's own `expires`,
    /// capped at [`MAX_SESSION_LIFETIME`] from now, never extended. A session the site already refused is not used again.
    pub fn load_persisted_session(&self) -> bool {
        self.load_persisted_session_at(SystemTime::now())
    }

    pub(crate) fn load_persisted_session_at(&self, now: SystemTime) -> bool {
        if self.current_session_at(now).is_some() {
            return true;
        }
        let (dir, rejected) = {
            let source = self.2.lock().unwrap();
            (source.dir.clone(), source.rejected.clone())
        };
        let Some(dir) = dir else { return false };
        let Some((session, expires)) = read_persisted_session(&dir, now) else {
            return false;
        };
        if rejected.as_deref() == Some(session.as_str()) {
            return false;
        }
        self.store_session_at(&session, Some(expires), None, now)
            .is_ok()
    }

    /// The site answered 401 to `session`: drop it and remember it so the persisted copy is not loaded again.
    /// A newer session obtained while that request was in flight is left alone.
    pub fn reject_session(&self, session: &str) {
        {
            let mut held = self.1.lock().unwrap();
            if held
                .as_ref()
                .is_some_and(|stored| stored.session != session)
            {
                return;
            }
            held.take();
        }
        self.2.lock().unwrap().rejected = Some(session.to_owned());
    }

    pub fn status(&self) -> VerificationStatus {
        self.status_at(SystemTime::now())
    }

    pub(crate) fn status_at(&self, now: SystemTime) -> VerificationStatus {
        let jwt_remaining = self
            .0
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|stored| stored.expires_at.duration_since(now).ok())
            .filter(|remaining| *remaining > EXPIRY_MARGIN);
        let session_remaining = self
            .1
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|stored| stored.expires_at.duration_since(now).ok())
            .filter(|remaining| *remaining > EXPIRY_MARGIN);
        let remaining = jwt_remaining.into_iter().chain(session_remaining).max();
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

/// Tells the person that Monochrome needs the check (a toast with an Open button
/// on the desktop app). `reason` is `missing`, `expired` or `rejected`.
pub trait MonochromeCheckNotifier: Send + Sync {
    fn check_needed(&self, reason: &'static str);
}

/// Resolver auth backed by the in-memory proof. It never solves or bypasses the
/// challenge: with no valid proof it asks the person (throttled) and reports the
/// auth as unavailable, so playback continues with the next source.
pub struct VerificationAuthSource {
    verification: Arc<MonochromeVerification>,
    notifier: Option<Arc<dyn MonochromeCheckNotifier>>,
    last_notice: Mutex<Option<Instant>>,
}

const NOTICE_INTERVAL: Duration = Duration::from_secs(60);

impl VerificationAuthSource {
    pub fn new(
        verification: Arc<MonochromeVerification>,
        notifier: Option<Arc<dyn MonochromeCheckNotifier>>,
    ) -> Self {
        Self {
            verification,
            notifier,
            last_notice: Mutex::new(None),
        }
    }

    fn notify(&self, reason: &'static str) {
        let Some(notifier) = &self.notifier else {
            return;
        };
        let mut last = self.last_notice.lock().unwrap();
        if last.is_some_and(|at| at.elapsed() < NOTICE_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        notifier.check_needed(reason);
    }

    fn auth_at(&self, now: SystemTime) -> Option<AuthConfig> {
        let (_, api_token, jwt) = self.verification.current_parts_at(now)?;
        Some(AuthConfig::new(api_token?, Some(jwt)))
    }
}

#[async_trait::async_trait]
impl MonochromeAuthSource for VerificationAuthSource {
    async fn current_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
        let had_proof = self.verification.status().verified;
        let auth = self.auth_at(SystemTime::now());
        if auth.is_none() {
            self.notify(if had_proof { "rejected" } else { "missing" });
        }
        Ok(auth)
    }

    /// The resolver refused the proof (401/428): forget it and ask again. A new
    /// proof only exists after the person completes the check.
    async fn fresh_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
        self.verification.clear();
        self.notify("expired");
        Ok(None)
    }

    fn endpoint(&self) -> Option<String> {
        self.verification
            .current_parts_at(SystemTime::now())
            .and_then(|(origin, _, _)| origin)
    }

    async fn current_session(&self) -> Option<crate::monochrome_playback::PlaybackSession> {
        self.verification.load_persisted_session();
        self.verification
            .current_session_at(SystemTime::now())
            .map(
                |(session, origin)| crate::monochrome_playback::PlaybackSession { session, origin },
            )
    }

    /// The site refused the session (401): forget it and ask the person again.
    async fn session_rejected(&self, session: &str) {
        self.verification.reject_session(session);
        self.notify("expired");
    }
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
    fn session_is_kept_in_memory_with_bounded_lifetime_and_origin() {
        let v = MonochromeVerification::new();
        let now = at(1_000_000);
        let exp = 1_000_000 + 3600;
        let status = v
            .store_session_at(
                "abc.DEF-123",
                Some(exp),
                Some("https://conductor.monochrome.st"),
                now,
            )
            .unwrap();
        assert!(status.verified);
        let (session, origin) = v.current_session_at(now).unwrap();
        assert_eq!(session, "abc.DEF-123");
        assert_eq!(origin, "https://conductor.monochrome.st");
        // A foreign origin falls back to the site's own; bad values are refused.
        v.store_session_at("abc", Some(exp), Some("https://evil.example"), now)
            .unwrap();
        assert_eq!(v.current_session_at(now).unwrap().1, DEFAULT_SESSION_ORIGIN);
        assert_eq!(
            v.store_session_at("a b", Some(exp), None, now).unwrap_err(),
            VerificationError::Malformed
        );
        assert_eq!(
            v.store_session_at("abc", Some(1_000_000 + 5), None, now)
                .unwrap_err(),
            VerificationError::Expired
        );
        // Lifetime is capped at a day.
        v.store_session_at("abc", Some(1_000_000 + 10 * 86_400), None, now)
            .unwrap();
        assert!(v
            .current_session_at(now + Duration::from_secs(25 * 3600))
            .is_none());
        v.store_session_at("abc", Some(exp), None, now).unwrap();
        v.clear_session();
        assert!(v.current_session_at(now).is_none());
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

    #[test]
    fn capture_keeps_origin_and_bearer_and_rejects_foreign_hosts() {
        let store = MonochromeVerification::new();
        let now = at(1_700_000_000);
        let jwt = jwt_with(r#"{"exp":1700000600}"#);
        store
            .store_capture_at(
                &jwt,
                Some("https://api.monochrome.st"),
                Some("Bearer tok_en-1"),
                now,
            )
            .unwrap();
        let (origin, token, held) = store.current_parts_at(now).unwrap();
        assert_eq!(origin.as_deref(), Some("https://api.monochrome.st"));
        assert_eq!(token.as_deref(), Some("tok_en-1"));
        assert_eq!(held, jwt);
        for bad in [
            "http://monochrome.st",
            "https://evil.example",
            "https://monochrome.st.evil.example",
            "https://monochrome.st:8443",
            "https://user@monochrome.st",
            "not a url",
        ] {
            assert_eq!(validated_origin(bad), None, "{bad}");
        }
        assert_eq!(
            validated_origin("https://monochrome.st/some/path").as_deref(),
            Some("https://monochrome.st")
        );
        // A foreign origin is dropped, never used.
        store
            .store_capture_at(&jwt, Some("https://evil.example"), Some("x"), now)
            .unwrap();
        assert_eq!(store.current_parts_at(now).unwrap().0, None);
    }

    struct Counting(std::sync::atomic::AtomicUsize, Mutex<Vec<&'static str>>);
    impl MonochromeCheckNotifier for Counting {
        fn check_needed(&self, reason: &'static str) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.1.lock().unwrap().push(reason);
        }
    }

    fn live_jwt() -> String {
        let exp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1800;
        jwt_with(&format!(r#"{{"exp":{exp}}}"#))
    }

    #[tokio::test]
    async fn auth_source_asks_once_then_reuses_the_proof_and_asks_again_on_refusal() {
        let verification = Arc::new(MonochromeVerification::new());
        let notifier = Arc::new(Counting(Default::default(), Default::default()));
        let source = VerificationAuthSource::new(verification.clone(), Some(notifier.clone()));
        // No proof: auth unavailable, one notice, throttled afterwards.
        assert!(source.current_auth().await.unwrap().is_none());
        assert!(source.current_auth().await.unwrap().is_none());
        assert_eq!(notifier.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(notifier.1.lock().unwrap()[0], "missing");
        assert_eq!(source.endpoint(), None);

        // The person completes the check: the proof is reused, with the page's origin.
        verification
            .store_capture(&live_jwt(), Some("https://api.monochrome.st"), Some("tok"))
            .unwrap();
        assert!(source.current_auth().await.unwrap().is_some());
        assert!(source.current_auth().await.unwrap().is_some());
        assert_eq!(
            source.endpoint().as_deref(),
            Some("https://api.monochrome.st")
        );
        assert_eq!(notifier.0.load(std::sync::atomic::Ordering::SeqCst), 1);

        // The resolver refused it: proof dropped, no new proof offered.
        *source.last_notice.lock().unwrap() = None;
        assert!(source.fresh_auth().await.unwrap().is_none());
        assert!(!verification.status().verified);
        assert_eq!(notifier.1.lock().unwrap()[1], "expired");
        assert!(source.current_auth().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn proof_without_a_bearer_is_not_usable_and_expiry_asks_again() {
        let verification = Arc::new(MonochromeVerification::new());
        let source = VerificationAuthSource::new(verification.clone(), None);
        verification.store_capture(&live_jwt(), None, None).unwrap();
        assert!(source.current_auth().await.unwrap().is_none());
        let now = SystemTime::now();
        verification
            .store_capture_at(&live_jwt(), None, Some("tok"), now)
            .unwrap();
        assert!(source.auth_at(now).is_some());
        assert!(source.auth_at(now + Duration::from_secs(3600)).is_none());
    }

    fn fixture(dir: &std::path::Path, value: Option<Vec<u8>>) -> std::path::PathBuf {
        let folder = dir.join("localstorage");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("https_monochrome.st_0.localstorage");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL);").unwrap();
        if let Some(value) = value {
            db.execute(
                "INSERT INTO ItemTable (key, value) VALUES ('playback-session', ?1)",
                [value],
            )
            .unwrap();
        }
        dir.to_path_buf()
    }
    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }
    fn json(session: &str, expires: u64) -> String {
        format!(r#"{{"session":"{session}","expires":{expires}}}"#)
    }

    #[test]
    fn persisted_session_is_read_from_the_check_profile_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(1_000_000);
        // 30 h of life left: used, but capped at 24 h from now.
        fixture(
            dir.path(),
            Some(utf16(&json("abc.DEF-123", 1_000_000 + 30 * 3600))),
        );
        let v = MonochromeVerification::new();
        v.set_persisted_profile(dir.path().to_path_buf());
        assert!(v.load_persisted_session_at(now));
        let (session, _) = v.current_session_at(now).unwrap();
        assert_eq!(session, "abc.DEF-123");
        assert!(
            v.current_session_at(at(1_000_000 + 24 * 3600 + 120))
                .is_none(),
            "never extended past the 24 h cap"
        );
        assert!(
            !format!("{v:?}").contains("abc.DEF-123"),
            "the value is never printed"
        );
    }

    #[test]
    fn persisted_session_expired_malformed_or_missing_is_ignored() {
        let now = at(1_000_000);
        for value in [
            Some(utf16(&json("old", 1_000_000 - 5))),
            Some(utf16(&json("soon", 1_000_000 + 30))),
            Some(utf16("not json")),
            Some(utf16(r#"{"session":"has spaces!","expires":2000000}"#)),
            Some(utf16(r#"{"expires":2000000}"#)),
            None,
        ] {
            let dir = tempfile::tempdir().unwrap();
            fixture(dir.path(), value);
            let v = MonochromeVerification::new();
            v.set_persisted_profile(dir.path().to_path_buf());
            assert!(!v.load_persisted_session_at(now));
            assert!(v.current_session_at(now).is_none());
        }
        let empty = tempfile::tempdir().unwrap();
        let v = MonochromeVerification::new();
        v.set_persisted_profile(empty.path().to_path_buf());
        assert!(!v.load_persisted_session_at(now), "no storage file at all");
        assert!(
            !MonochromeVerification::new().load_persisted_session_at(now),
            "no profile configured"
        );
    }

    #[test]
    fn a_rejected_persisted_session_is_not_loaded_again_but_a_new_one_is() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(1_000_000);
        fixture(dir.path(), Some(utf16(&json("first", 1_000_000 + 7200))));
        let v = MonochromeVerification::new();
        v.set_persisted_profile(dir.path().to_path_buf());
        assert!(v.load_persisted_session_at(now));
        v.reject_session("first");
        assert!(
            !v.load_persisted_session_at(now),
            "401: the same value is not reused"
        );
        fixture(dir.path(), Some(utf16(&json("second", 1_000_000 + 7200))));
        assert!(v.load_persisted_session_at(now));
        assert_eq!(v.current_session_at(now).unwrap().0, "second");
    }

    #[test]
    fn a_late_rejection_of_an_old_session_keeps_the_newer_one() {
        let now = at(1_000_000);
        let v = MonochromeVerification::new();
        v.store_session_at("old", Some(1_000_000 + 7200), None, now)
            .unwrap();
        v.store_session_at("new", Some(1_000_000 + 7200), None, now)
            .unwrap();
        v.reject_session("old");
        assert_eq!(v.current_session_at(now).unwrap().0, "new");
        v.reject_session("new");
        assert!(v.current_session_at(now).is_none());
    }

    #[test]
    fn an_unrepresentable_expiry_is_rejected_without_panicking() {
        let now = at(1_000_000);
        let v = MonochromeVerification::new();
        assert_eq!(
            v.store_session_at("abc", Some(u64::MAX), None, now)
                .unwrap_err(),
            VerificationError::Malformed
        );
        let dir = tempfile::tempdir().unwrap();
        fixture(
            dir.path(),
            Some(utf16(r#"{"session":"abc","expires":1e30}"#)),
        );
        v.set_persisted_profile(dir.path().to_path_buf());
        assert!(!v.load_persisted_session_at(now));
    }

    #[test]
    fn in_memory_session_wins_over_the_persisted_one() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(1_000_000);
        fixture(
            dir.path(),
            Some(utf16(&json("persisted", 1_000_000 + 7200))),
        );
        let v = MonochromeVerification::new();
        v.set_persisted_profile(dir.path().to_path_buf());
        v.store_session_at("live", Some(1_000_000 + 3600), None, now)
            .unwrap();
        assert!(v.load_persisted_session_at(now));
        assert_eq!(v.current_session_at(now).unwrap().0, "live");
    }
}
