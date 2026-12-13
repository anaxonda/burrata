//! Pure validation and data types for managed provider sessions: secrets that wipe on drop,
//! cookie and URL rules for Spotify and YouTube Music sign-in, the YouTube page-context
//! check and the persisted session shape. No platform code, no network.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct SecretBytes(pub Vec<u8>);

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

#[derive(Clone)]
pub struct SecretString(pub String);

impl Drop for SecretString {
    fn drop(&mut self) {
        overwrite_string(&mut self.0);
    }
}

pub fn overwrite_string(value: &mut String) {
    // NUL bytes remain valid UTF-8; overwrite secret data before releasing its allocation.
    unsafe {
        value.as_mut_vec().fill(0);
    }
}

pub const YOUTUBE_LOGIN_ORIGINS: &[&str] =
    &["https://www.youtube.com", "https://music.youtube.com"];

/// Origins whose cookies a sign-in surface reads and merges (by name).
pub const SPOTIFY_COOKIE_ORIGINS: &[&str] = &[
    "https://accounts.spotify.com",
    "https://open.spotify.com",
    "https://www.spotify.com",
];
pub const YOUTUBE_COOKIE_ORIGINS: &[&str] = &[
    "https://accounts.google.com",
    "https://www.youtube.com",
    "https://music.youtube.com",
];
/// Hosts a sign-in surface may navigate to (https only, no port or userinfo).
/// Spotify capture may also be `about:blank`.
pub const SPOTIFY_NAVIGATION_HOSTS: &[&str] = &["accounts.spotify.com", "open.spotify.com"];
pub const YOUTUBE_NAVIGATION_HOSTS: &[&str] = &["accounts.google.com", "music.youtube.com"];
/// Largest page-context result the controller accepts.
pub const YOUTUBE_PAGE_CONTEXT_MAX_BYTES: usize = 2_048;
/// Script run on music.youtube.com; returns a JSON string or null.
pub const YOUTUBE_PAGE_CONTEXT_SCRIPT: &str = r#"(()=>{
      if (location.origin !== 'https://music.youtube.com' || window.top !== window) return null;
      const c = window.yt && window.yt.config_;
      if (!c || typeof c !== 'object') return null;
      return JSON.stringify({
        visitorData: typeof c.VISITOR_DATA === 'string' ? c.VISITOR_DATA : null,
        dataSyncId: typeof c.DATASYNC_ID === 'string' ? c.DATASYNC_ID : null,
        authUser: typeof c.SESSION_INDEX === 'string' || Number.isInteger(c.SESSION_INDEX) ? String(c.SESSION_INDEX) : null,
        loggedIn: typeof c.LOGGED_IN === 'boolean' ? c.LOGGED_IN : null
      });
    })()"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct YoutubeSession {
    pub origin: String,
    pub cookie_header: String,
    pub account_id: String,
    pub display_name: String,
    pub client_name: String,
    pub client_version: String,
    pub api_key: String,
    pub visitor_data: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_non_null_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_sync_id: Option<String>,
    pub auth_user: String,
    #[serde(default)]
    pub page_context_captured: bool,
    pub hl: String,
    pub gl: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct YoutubePageContext {
    pub visitor_data: String,
    pub data_sync_id: Option<String>,
    pub auth_user: String,
    pub logged_in: Option<bool>,
}

pub fn deserialize_optional_non_null_string<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

impl Drop for YoutubeSession {
    fn drop(&mut self) {
        overwrite_string(&mut self.cookie_header);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSession {
    pub session_id: String,
    #[serde(default)]
    pub accounts: BTreeMap<String, ConfirmedAccount>,
    #[serde(default)]
    pub background_opt_in: bool,
    #[serde(default)]
    pub native_transport_opt_in: bool,
    #[serde(default)]
    pub native_stopped: bool,
    #[serde(default)]
    pub youtube_reconnect_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmedAccount {
    pub account_id: String,
    pub revision: u64,
}

pub fn valid_native_spotify_capture_url(url: &url::Url) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    url.scheme() == "https"
        && url.host_str() == Some("open.spotify.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn valid_native_spotify_accounts_url(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("accounts.spotify.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn valid_youtube_google_accounts_url(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("accounts.google.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn validate_youtube_login_return(
    url: &url::Url,
    authentication_cookie_present: bool,
) -> Result<(), String> {
    if !valid_youtube_google_accounts_url(url) {
        return Err("Return to Music is available only from the owned Google sign-in page".into());
    }
    if !authentication_cookie_present {
        return Err("Finish signing in to Google before returning to Music".into());
    }
    Ok(())
}

pub fn youtube_login_page_classification(url: &url::Url) -> &'static str {
    if valid_youtube_music_page_url(url) {
        "music"
    } else if valid_youtube_google_accounts_url(url) {
        "google-accounts"
    } else if url.scheme() == "https" && url.host_str() == Some("www.youtube.com") {
        "youtube-www"
    } else {
        "other"
    }
}

pub fn valid_youtube_music_page_url(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("music.youtube.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn parse_youtube_page_context(raw: &str) -> Result<YoutubePageContext, String> {
    if raw.len() > 2_048 {
        return Err("YouTube sign-in page context is too large".into());
    }
    let mut context: YoutubePageContext = serde_json::from_str(raw).map_err(|_| {
        "YouTube sign-in page context is incomplete; finish loading Music and try again"
    })?;
    if context.visitor_data.is_empty()
        || context.visitor_data.len() > 512
        || context.visitor_data.chars().any(char::is_control)
        || context.auth_user.is_empty()
        || context.auth_user.len() > 3
        || !context.auth_user.bytes().all(|byte| byte.is_ascii_digit())
        || context.logged_in == Some(false)
    {
        return Err(
            "YouTube sign-in page context is incomplete; finish signing in and try again".into(),
        );
    }
    if let Some(raw_id) = context.data_sync_id.take() {
        if raw_id.len() > 512 {
            return Err("YouTube sign-in page context is invalid".into());
        }
        let id = raw_id.split("||").next().unwrap_or_default();
        if id.is_empty() && raw_id.contains("||") {
            return Err("YouTube sign-in page context is invalid".into());
        }
        if !id.is_empty()
            && (id.len() > 256
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':')))
        {
            return Err("YouTube sign-in page context is invalid".into());
        }
        context.data_sync_id = (!id.is_empty()).then(|| id.to_owned());
    }
    Ok(context)
}

pub fn youtube_cookie_from_rows(rows: Vec<(String, String)>) -> Result<SecretString, String> {
    const COOKIE_NAMES: [&str; 15] = [
        "SAPISID",
        "__Secure-1PAPISID",
        "__Secure-3PAPISID",
        "LOGIN_INFO",
        "SID",
        "HSID",
        "SSID",
        "APISID",
        "__Secure-1PSID",
        "__Secure-3PSID",
        "SIDCC",
        "__Secure-1PSIDTS",
        "__Secure-3PSIDTS",
        "__Secure-1PSIDCC",
        "__Secure-3PSIDCC",
    ];
    const AUTH_COOKIE_NAMES: [&str; 3] = ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"];
    let mut candidates: BTreeMap<String, String> = BTreeMap::new();
    let mut invalid = false;
    for (name, mut value) in rows {
        if COOKIE_NAMES.contains(&name.as_str()) {
            if value.len() < 8
                || value.len() > 4096
                || value.chars().any(|character| {
                    character.is_control() || character.is_whitespace() || character == ';'
                })
                || candidates.contains_key(&name)
            {
                invalid = true;
            } else {
                candidates.insert(name, value.clone());
            }
        }
        overwrite_string(&mut value);
    }
    if invalid {
        for value in candidates.values_mut() {
            overwrite_string(value);
        }
        return Err(
            "YouTube sign-in returned an ambiguous or invalid session; refresh and try again"
                .into(),
        );
    }
    if !AUTH_COOKIE_NAMES
        .iter()
        .any(|name| candidates.contains_key(*name))
    {
        for value in candidates.values_mut() {
            overwrite_string(value);
        }
        return Err("YouTube sign-in is incomplete; sign in and confirm the account".into());
    }
    let mut header = String::new();
    for name in COOKIE_NAMES {
        if let Some(value) = candidates.get(name) {
            if !header.is_empty() {
                header.push_str("; ");
            }
            header.push_str(name);
            header.push('=');
            header.push_str(value);
        }
    }
    for value in candidates.values_mut() {
        overwrite_string(value);
    }
    if header.len() > 16_384 {
        overwrite_string(&mut header);
        return Err("YouTube sign-in session is too large".into());
    }
    Ok(SecretString(header))
}

pub fn spotify_cookie_header(cookies: &[(String, String)]) -> Result<String, String> {
    let mut sp_dc = None;
    let mut sp_key = None;
    for (name, value) in cookies {
        if value.is_empty() || value.chars().any(|c| matches!(c, ';' | '\r' | '\n' | '\0')) {
            continue;
        }
        match name.as_str() {
            "sp_dc" if sp_dc.is_none() => sp_dc = Some(value.as_str()),
            "sp_key" if sp_key.is_none() => sp_key = Some(value.as_str()),
            "sp_dc" | "sp_key" => {
                return Err("Spotify sign-in returned an ambiguous session".into());
            }
            _ => {}
        }
    }
    let sp_dc = sp_dc.ok_or("Spotify sign-in is incomplete; sign in, then confirm again")?;
    let header = match sp_key {
        Some(key) => format!("sp_dc={sp_dc}; sp_key={key}"),
        None => format!("sp_dc={sp_dc}"),
    };
    if !valid_spotify_cookie_header(&header) {
        return Err("Spotify sign-in did not provide a usable session".into());
    }
    Ok(header)
}

pub fn valid_spotify_cookie_header(value: &str) -> bool {
    if value.is_empty() || value.len() > 16_384 || value.chars().any(|c| c.is_control()) {
        return false;
    }
    let mut has_dc = false;
    let mut names = BTreeMap::<&str, ()>::new();
    for field in value.split(';') {
        let Some((name, cookie)) = field.trim().split_once('=') else {
            return false;
        };
        if !matches!(name, "sp_dc" | "sp_key")
            || cookie.trim().is_empty()
            || names.insert(name, ()).is_some()
        {
            return false;
        }
        has_dc |= name == "sp_dc";
    }
    has_dc
}

pub fn valid_youtube_channel_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("UC") else {
        return false;
    };
    (20..=30).contains(&rest.len())
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn valid_youtube_session(session: &YoutubeSession) -> Result<(), String> {
    if !YOUTUBE_LOGIN_ORIGINS.contains(&session.origin.as_str()) {
        return Err("YouTube session origin is invalid".into());
    }
    if !valid_youtube_cookie_header(&session.cookie_header) {
        return Err("YouTube session credential is invalid".into());
    }
    let account_ok = valid_youtube_channel_id(&session.account_id)
        || (session.account_id.starts_with('@')
            && (4..=101).contains(&session.account_id.len())
            && session.account_id[1..]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')));
    if !account_ok
        || session.display_name.trim().is_empty()
        || session.display_name.len() > 256
        || session.display_name.chars().any(char::is_control)
        || !session
            .client_name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        || !(2..=32).contains(&session.client_name.len())
        || session.client_version.is_empty()
        || session.client_version.len() > 64
        || !session
            .client_version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        || (!session.api_key.is_empty()
            && (session.api_key.len() > 160
                || !session
                    .api_key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')))
        || session.visitor_data.len() > 512
        || session.visitor_data.chars().any(char::is_control)
        || (session.page_context_captured && session.visitor_data.is_empty())
        || session.data_sync_id.as_ref().is_some_and(|value| {
            value.is_empty()
                || value.len() > 256
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':'))
        })
        || session.auth_user.len() > 3
        || !session.auth_user.bytes().all(|byte| byte.is_ascii_digit())
        || !(2..=16).contains(&session.hl.len())
        || !session
            .hl
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || !session.hl.as_bytes()[..2]
            .iter()
            .all(u8::is_ascii_lowercase)
        || session.gl.len() != 2
        || !session.gl.bytes().all(|byte| byte.is_ascii_uppercase())
    {
        return Err("YouTube session context is invalid".into());
    }
    Ok(())
}

pub fn valid_youtube_cookie_header(header: &str) -> bool {
    const COOKIE_NAMES: [&str; 15] = [
        "SAPISID",
        "__Secure-1PAPISID",
        "__Secure-3PAPISID",
        "LOGIN_INFO",
        "SID",
        "HSID",
        "SSID",
        "APISID",
        "__Secure-1PSID",
        "__Secure-3PSID",
        "SIDCC",
        "__Secure-1PSIDTS",
        "__Secure-3PSIDTS",
        "__Secure-1PSIDCC",
        "__Secure-3PSIDCC",
    ];
    const AUTH_COOKIE_NAMES: [&str; 3] = ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"];
    if header.is_empty() || header.len() > 16_384 {
        return false;
    }
    let mut seen = [false; COOKIE_NAMES.len()];
    for item in header.split("; ") {
        let Some((name, value)) = item.split_once('=') else {
            return false;
        };
        let Some(index) = COOKIE_NAMES.iter().position(|known| *known == name) else {
            return false;
        };
        if seen[index]
            || value.len() < 8
            || value.len() > 4096
            || value.chars().any(|character| {
                character.is_control() || character.is_whitespace() || character == ';'
            })
        {
            return false;
        }
        seen[index] = true;
    }
    AUTH_COOKIE_NAMES.iter().any(|name| {
        COOKIE_NAMES
            .iter()
            .position(|known| *known == *name)
            .is_some_and(|index| seen[index])
    })
}

pub fn youtube_cookie_name_allowed(name: &str) -> bool {
    matches!(
        name,
        "SAPISID"
            | "__Secure-1PAPISID"
            | "__Secure-3PAPISID"
            | "LOGIN_INFO"
            | "SID"
            | "HSID"
            | "SSID"
            | "APISID"
            | "__Secure-1PSID"
            | "__Secure-3PSID"
            | "SIDCC"
            | "__Secure-1PSIDTS"
            | "__Secure-3PSIDTS"
            | "__Secure-1PSIDCC"
            | "__Secure-3PSIDCC"
    )
}
