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
    cached_hashes: Mutex<Option<(Value, u64)>>,
    token: Mutex<Option<(String, String, u64)>>,
    step: Mutex<&'static str>,
    detail: Mutex<String>,
}

impl Default for SpotifyVerifier {
    fn default() -> Self {
        Self {
            cached_secret: Mutex::new(None),
            cached_hashes: Mutex::new(None),
            token: Mutex::new(None),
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

    /// The persisted-query hashes to try for one operation: the registry's current and previous
    /// hash, then the pinned one known to work.
    async fn query_hashes(&self, http: &dyn Http, now_ms: u64, name: &str) -> Vec<String> {
        let cached = self.cached_hashes.lock().ok().and_then(|g| g.clone());
        let registry = match cached {
            Some((registry, at)) if now_ms.saturating_sub(at) < CACHE_MS => registry,
            _ => {
                let fetched = match http
                    .send(get(
                        HASH_REGISTRY_URL,
                        vec![("Accept".into(), "application/json".into())],
                    ))
                    .await
                {
                    Ok(response) if response.ok() => response
                        .json()
                        .and_then(|v| v.get("operations").cloned())
                        .unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                if let Ok(mut slot) = self.cached_hashes.lock() {
                    *slot = Some((fetched.clone(), now_ms));
                }
                fetched
            }
        };
        let mut hashes = Vec::new();
        // The track-credit query is only ever the pinned, reviewed hash.
        if name == "queryNpvArtist" {
            return pinned_hash(name)
                .map(|h| vec![h.to_owned()])
                .unwrap_or_default();
        }
        if let Some(item) = registry.get(name) {
            for key in ["hash", "previous_hash"] {
                if let Some(hash) = item.get(key).and_then(Value::as_str) {
                    if is_hash(hash) && !hashes.iter().any(|h| h == hash) {
                        hashes.push(hash.to_owned());
                    }
                }
            }
        }
        if let Some(pinned) = pinned_hash(name) {
            if !hashes.iter().any(|h| h == pinned) {
                hashes.push(pinned.to_owned());
            }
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
        let token = self.access_token(http, cookie_header, now_ms).await?;
        self.at("profile");
        let body = self
            .graphql(
                http,
                &token,
                "profileAttributes",
                serde_json::json!({}),
                now_ms,
            )
            .await?;
        body.pointer("/data/me/profile/uri")
            .and_then(Value::as_str)
            .and_then(|uri| uri.rsplit(':').next())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or(VerifyError::Rejected)
    }

    /// A web-player access token for the cookie header. Cached until shortly before it expires;
    /// the cache is keyed by the cookie, so a different session never reuses it.
    pub async fn access_token(
        &self,
        http: &dyn Http,
        cookie_header: &str,
        now_ms: u64,
    ) -> Result<String, VerifyError> {
        let fingerprint = fingerprint(cookie_header);
        if let Some((key, token, expires)) = self.token.lock().ok().and_then(|g| g.clone()) {
            if key == fingerprint && expires > now_ms + 30_000 {
                return Ok(token);
            }
        }
        self.at("registry");
        let secret = self.secret(http, now_ms).await?;
        let mut headers = vec![
            ("Cookie".to_owned(), cookie_header.to_owned()),
            ("Accept".into(), "application/json".into()),
        ];
        self.at("clock");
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
        headers.truncate(2);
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
        let reported = body
            .get("accessTokenExpirationTimestampMs")
            .and_then(Value::as_u64)
            .or_else(|| {
                body.get("expiresIn")
                    .and_then(Value::as_f64)
                    .filter(|s| *s > 0.0 && *s <= 86_400.0)
                    .map(|s| now_ms + (s * 1000.0) as u64)
            });
        let expires = match reported {
            Some(at) if at > now_ms + 30_000 && at <= now_ms + 86_400_000 => at,
            _ => now_ms + 60_000,
        };
        if let Ok(mut slot) = self.token.lock() {
            *slot = Some((fingerprint, access.clone(), expires));
        }
        Ok(access)
    }

    /// One persisted GraphQL query against the partner API. Tries each known hash; a hash Spotify
    /// does not know (412 / PersistedQueryNotFound) moves on to the next.
    pub async fn graphql(
        &self,
        http: &dyn Http,
        access_token: &str,
        name: &str,
        variables: Value,
        now_ms: u64,
    ) -> Result<Value, VerifyError> {
        for hash in self.query_hashes(http, now_ms, name).await {
            let payload = serde_json::json!({
                "operationName": name,
                "variables": variables,
                "extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}},
            });
            let response = http
                .send(HttpRequest {
                    method: "POST",
                    url: "https://api-partner.spotify.com/pathfinder/v2/query".into(),
                    headers: vec![
                        ("Authorization".into(), format!("Bearer {access_token}")),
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
                "http {}; top-level keys {:?}",
                response.status,
                keys(&body)
            ));
            if response.status == 412 || body.to_string().contains("PersistedQueryNotFound") {
                continue;
            }
            if !response.ok() {
                return Err(status_verdict(response.status, "Spotify's partner service"));
            }
            if body
                .get("errors")
                .and_then(Value::as_array)
                .is_some_and(|e| !e.is_empty())
            {
                return Err(VerifyError::Unavailable(
                    "Spotify returned an unsupported GraphQL answer".into(),
                ));
            }
            return Ok(body);
        }
        Err(VerifyError::Unavailable(format!(
            "Spotify rejected every known query hash for {name}"
        )))
    }
}

/// The persisted-query hashes known to work, used when the registry has none (or is down).
fn pinned_hash(name: &str) -> Option<&'static str> {
    Some(match name {
        "profileAttributes" => PINNED_PROFILE_ATTRIBUTES_HASH,
        "libraryV3" => "973e511ca44261fda7eebac8b653155e7caee3675abb4fb110cc1b8c78b091c3",
        "fetchPlaylist" => "346811f856fb0b7e4f6c59f8ebea78dd081c6e2fb01b77c954b26259d5fc6763",
        "searchUsers" => "8f358dd82e62f61dd4ceaa9f8cd0889e644c9b707f1b724fbfb356a757cb7e5a",
        "queryArtistMinimal" => "53d3f76582c49ad0a05dc685955f20dc2a5f2209b192e5446e5e4e623ce23a48",
        "queryArtistDiscographyAll" => {
            "5e07d323febb57b4a56a42abbf781490e58764aa45feb6e3dc0591564fc56599"
        }
        "getListsContents" => "130589ef0ac5ffc096b08ab11c031292812f91620665af1a339112ca3016c5c1",
        "getAlbum" => "11c9cad9cb24c4f9e25ef9456f68621cfd6006a90f679e729c1d2f2fd70dfe16",
        "queryNpvArtist" => "e1ae46a21911a3075c1aa29bf09a6c60f9a45b6a2b1132429f10ad06c299b5d7",
        "searchDesktop" => "4801118d4a100f756e833d33984436a3899cff359c532f8fd3aaf174b60b3b49",
        "addToPlaylist" | "removeFromPlaylist" | "moveItemsInPlaylist" => {
            "47b2a1234b17748d332dd0431534f22450e9ecbb3d5ddcdacbd83368636a0990"
        }
        _ => return None,
    })
}

fn fingerprint(cookie: &str) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(cookie.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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
