//! Spotify: who does this `sp_dc` cookie header belong to? The same calls the web player makes:
//! server time, a TOTP derived from the current secret, a web-player token for the cookie, and
//! the `profileAttributes` query for the profile id. The TOTP secret list is data, not code:
//! it is read from the community registry gist (`TOTP_REGISTRY_URL`), cached for a day, and the
//! newest valid version is used. The query hash comes from `HASH_REGISTRY_URL` with the pinned
//! hash as a fallback. See `docs/specs/provider-sessions.md` ("Verification").
use crate::http::{Http, HttpRequest};
use crate::keeper::VerifyError;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha1::Sha1;
use std::sync::Mutex;
use std::time::Duration;

pub const TOTP_REGISTRY_URL: &str = "https://api.github.com/gists/22ed9c6ba463899e933427f7de1f0eef";
pub const HASH_REGISTRY_URL: &str =
    "https://francescograzioso.github.io/Meld/spotify-gql-hashes.json";
/// The `profileAttributes` persisted-query hash known to work; used when the registry has none.
pub const PINNED_PROFILE_ATTRIBUTES_HASH: &str =
    "53bcb064f6cd18c23f752bc324a791194d20df612d8e1239c735144ab0399ced";
const MAX_REGISTRY_BYTES: usize = 128 * 1024;
const CACHE_MS: u64 = 24 * 60 * 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpSecret {
    pub secret: String,
    pub version: u32,
}

pub fn decode_base32(secret: &str) -> Result<Vec<u8>, String> {
    let normalized = secret.trim().to_uppercase();
    let normalized = normalized.trim_end_matches('=');
    if normalized.len() < 8 || normalized.len() > 128 {
        return Err("Spotify TOTP secret is malformed.".into());
    }
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let (mut buffer, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for byte in normalized.bytes() {
        // Characters outside RFC 4648 Base32 are ignored, as the web player's own decoder does.
        let Some(value) = alphabet.iter().position(|c| *c == byte) else {
            continue;
        };
        buffer = (buffer << 5) | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    if out.len() < 5 {
        return Err("Spotify TOTP secret is too short.".into());
    }
    Ok(out)
}

/// The newest valid secret in a registry payload: `{"files": {name: {"content": "[{s, v}, ...]"}}}`.
pub fn parse_registry(payload: &Value) -> Result<TotpSecret, String> {
    let files = payload
        .get("files")
        .and_then(Value::as_object)
        .ok_or("Spotify TOTP registry has an unsupported shape.")?;
    for file in files.values() {
        let Some(content) = file.get("content").and_then(Value::as_str) else {
            continue;
        };
        if content.len() > MAX_REGISTRY_BYTES {
            continue;
        }
        let Ok(Value::Array(entries)) =
            serde_json::from_str::<Value>(content.trim_start_matches('\u{feff}').trim())
        else {
            continue;
        };
        let best = entries
            .iter()
            .filter_map(|entry| {
                let secret = entry.get("s")?.as_str()?;
                let version = entry.get("v")?.as_u64()?;
                ((1..=4096).contains(&version) && decode_base32(secret).is_ok()).then(|| {
                    TotpSecret {
                        secret: secret.to_owned(),
                        version: version as u32,
                    }
                })
            })
            .max_by_key(|entry| entry.version);
        if let Some(best) = best {
            return Ok(best);
        }
    }
    Err("Spotify TOTP registry contained no valid secret versions.".into())
}

/// RFC 6238 with SHA-1 and six digits, over the 30 second step of `server_time_seconds`.
pub fn totp(secret: &str, server_time_seconds: u64) -> Result<String, String> {
    if server_time_seconds == 0 {
        return Err("Spotify server time was invalid.".into());
    }
    let key = decode_base32(secret)?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key)
        .map_err(|_| "Spotify TOTP key was rejected.".to_owned())?;
    mac.update(&(server_time_seconds / 30).to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = (hash[hash.len() - 1] & 0x0f) as usize;
    let code = ((u32::from(hash[offset]) & 0x7f) << 24)
        | (u32::from(hash[offset + 1]) << 16)
        | (u32::from(hash[offset + 2]) << 8)
        | u32::from(hash[offset + 3]);
    Ok(format!("{:06}", code % 1_000_000))
}

pub struct SpotifyVerifier {
    cached_secret: Mutex<Option<(TotpSecret, u64)>>,
    cached_hashes: Mutex<Option<(Vec<String>, u64)>>,
    step: Mutex<&'static str>,
    detail: Mutex<String>,
}

impl Default for SpotifyVerifier {
    fn default() -> Self {
        Self {
            cached_secret: Mutex::new(None),
            cached_hashes: Mutex::new(None),
            step: Mutex::new("start"),
            detail: Mutex::new(String::new()),
        }
    }
}

fn get(url: &str, headers: Vec<(String, String)>) -> HttpRequest {
    HttpRequest {
        method: "GET",
        url: url.to_owned(),
        headers,
        body: None,
        timeout: TIMEOUT,
    }
}

fn transport(error: String) -> VerifyError {
    VerifyError::Unavailable(error)
}

/// Maps a provider status to the verdict: a refused session is `Rejected`, anything else that is
/// not success is the provider being unavailable or having changed.
fn status_verdict(status: u16, what: &str) -> VerifyError {
    match status {
        401 | 403 => VerifyError::Rejected,
        429 => VerifyError::Unavailable(format!("{what} is rate limited")),
        other => VerifyError::Unavailable(format!("{what} answered {other}")),
    }
}

impl SpotifyVerifier {
    async fn secret(&self, http: &dyn Http, now_ms: u64) -> Result<TotpSecret, VerifyError> {
        let cached = self.cached_secret.lock().ok().and_then(|g| g.clone());
        if let Some((secret, at)) = &cached {
            if now_ms.saturating_sub(*at) < CACHE_MS {
                return Ok(secret.clone());
            }
        }
        let fetched = async {
            let response = http
                .send(get(
                    TOTP_REGISTRY_URL,
                    vec![
                        ("Accept".into(), "application/vnd.github+json".into()),
                        ("User-Agent".into(), "Burrata".into()),
                    ],
                ))
                .await
                .map_err(transport)?;
            if !response.ok() {
                // The registry refusing us says nothing about the session being checked.
                return Err(VerifyError::Unavailable(format!(
                    "the TOTP registry answered {}",
                    response.status
                )));
            }
            let payload = response.json().ok_or_else(|| {
                VerifyError::Unavailable("the TOTP registry was unreadable".into())
            })?;
            parse_registry(&payload).map_err(VerifyError::Unavailable)
        }
        .await;
        match fetched {
            Ok(secret) => {
                if let Ok(mut slot) = self.cached_secret.lock() {
                    *slot = Some((secret.clone(), now_ms));
                }
                Ok(secret)
            }
            // A stale secret is better than none: the day-old one usually still works.
            Err(error) => cached.map(|(secret, _)| secret).ok_or(error),
        }
    }

    async fn query_hashes(&self, http: &dyn Http, now_ms: u64) -> Vec<String> {
        if let Some((hashes, at)) = self.cached_hashes.lock().ok().and_then(|g| g.clone()) {
            if now_ms.saturating_sub(at) < CACHE_MS {
                return hashes;
            }
        }
        let mut hashes = Vec::new();
        if let Ok(response) = http
            .send(get(
                HASH_REGISTRY_URL,
                vec![("Accept".into(), "application/json".into())],
            ))
            .await
        {
            if let Some(item) = response
                .ok()
                .then(|| response.json())
                .flatten()
                .and_then(|v| v.get("operations")?.get("profileAttributes").cloned())
            {
                for key in ["hash", "previous_hash"] {
                    if let Some(hash) = item.get(key).and_then(Value::as_str) {
                        if is_hash(hash) && !hashes.iter().any(|h| h == hash) {
                            hashes.push(hash.to_owned());
                        }
                    }
                }
            }
        }
        if !hashes.iter().any(|h| h == PINNED_PROFILE_ATTRIBUTES_HASH) {
            hashes.push(PINNED_PROFILE_ATTRIBUTES_HASH.to_owned());
        }
        if let Ok(mut slot) = self.cached_hashes.lock() {
            *slot = Some((hashes.clone(), now_ms));
        }
        hashes
    }

    /// The Spotify profile id the cookie header belongs to.
    pub async fn verify(
        &self,
        http: &dyn Http,
        cookie_header: &str,
        now_ms: u64,
    ) -> Result<String, VerifyError> {
        self.verify_traced(http, cookie_header, now_ms)
            .await
            .map_err(|(error, _)| error)
    }

    /// As `verify`; a failure also names the step it came from (a fixed label, never a value).
    pub async fn verify_traced(
        &self,
        http: &dyn Http,
        cookie_header: &str,
        now_ms: u64,
    ) -> Result<String, (VerifyError, &'static str)> {
        self.verify_steps(http, cookie_header, now_ms)
            .await
            .map_err(|error| (error, self.step.lock().map_or("unknown", |s| *s)))
    }

    fn note(&self, text: String) {
        if let Ok(mut slot) = self.detail.lock() {
            *slot = text;
        }
    }

    /// Non-secret detail of the last answer (statuses and field names only).
    pub fn last_detail(&self) -> String {
        self.detail.lock().map(|d| d.clone()).unwrap_or_default()
    }

    fn at(&self, step: &'static str) {
        if let Ok(mut slot) = self.step.lock() {
            *slot = step;
        }
    }

    async fn verify_steps(
        &self,
        http: &dyn Http,
        cookie_header: &str,
        now_ms: u64,
    ) -> Result<String, VerifyError> {
        self.at("registry");
        let cookie = vec![("Cookie".to_owned(), cookie_header.to_owned())];
        let secret = self.secret(http, now_ms).await?;
        self.at("clock");
        let mut headers = cookie.clone();
        headers.push(("Accept".into(), "application/json".into()));
        let time = http
            .send(get(
                "https://open.spotify.com/api/server-time",
                headers.clone(),
            ))
            .await
            .map_err(transport)?;
        if !time.ok() {
            return Err(status_verdict(time.status, "Spotify's clock"));
        }
        let server_time = time
            .json()
            .and_then(|v| v.get("serverTime").and_then(Value::as_u64))
            .ok_or_else(|| VerifyError::Unavailable("Spotify's clock was unreadable".into()))?;
        let code = totp(&secret.secret, server_time).map_err(VerifyError::Unavailable)?;
        self.at("token");
        let url = format!(
            "https://open.spotify.com/api/token?reason=transport&productType=web-player&totp={code}&totpServer={code}&totpVer={}",
            secret.version
        );
        let token = http.send(get(&url, headers)).await.map_err(transport)?;
        if !token.ok() {
            return Err(status_verdict(token.status, "Spotify's token service"));
        }
        let body = token.json().ok_or_else(|| {
            VerifyError::Unavailable("Spotify's token answer was unreadable".into())
        })?;
        self.at("token-answer");
        if body.get("isAnonymous").and_then(Value::as_bool) == Some(true) {
            return Err(VerifyError::Rejected);
        }
        let access = body
            .get("accessToken")
            .and_then(Value::as_str)
            .filter(|t| (8..=4096).contains(&t.len()) && t.bytes().all(token_byte))
            .ok_or(VerifyError::Rejected)?
            .to_owned();
        self.at("profile");
        for hash in self.query_hashes(http, now_ms).await {
            let payload = serde_json::json!({
                "operationName": "profileAttributes",
                "variables": {},
                "extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}},
            });
            let response = http
                .send(HttpRequest {
                    method: "POST",
                    url: "https://api-partner.spotify.com/pathfinder/v2/query".into(),
                    headers: vec![
                        ("Authorization".into(), format!("Bearer {access}")),
                        ("Content-Type".into(), "application/json".into()),
                        ("app-platform".into(), "WebPlayer".into()),
                    ],
                    body: Some(payload.to_string().into_bytes()),
                    timeout: TIMEOUT,
                })
                .await
                .map_err(transport)?;
            let body = response.json().unwrap_or(Value::Null);
            self.note(format!(
                "http {}; top-level keys {:?}; data keys {:?}; me keys {:?}; profile keys {:?}",
                response.status,
                keys(&body),
                keys(&body["data"]),
                keys(&body["data"]["me"]),
                keys(&body["data"]["me"]["profile"]),
            ));
            if let Some(error) = body.get("error") {
                // Spotify's own error status and message (no credential is ever in it).
                self.note(format!(
                    "http {}; error status {}; message {}",
                    response.status,
                    error
                        .get("status")
                        .map_or("-".to_owned(), |v| v.to_string()),
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .chars()
                        .take(120)
                        .collect::<String>()
                ));
            }
            if response.status == 412 || body.to_string().contains("PersistedQueryNotFound") {
                continue;
            }
            if !response.ok() {
                return Err(status_verdict(response.status, "Spotify's profile service"));
            }
            return body
                .pointer("/data/me/profile/uri")
                .and_then(Value::as_str)
                .and_then(|uri| uri.rsplit(':').next())
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or(VerifyError::Rejected);
        }
        Err(VerifyError::Unavailable(
            "Spotify rejected every known profile query".into(),
        ))
    }
}

fn is_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-')
}

/// Field names of a JSON object (never values), for diagnostics.
fn keys(value: &Value) -> Vec<String> {
    value
        .as_object()
        .map(|map| map.keys().take(12).cloned().collect())
        .unwrap_or_default()
}
