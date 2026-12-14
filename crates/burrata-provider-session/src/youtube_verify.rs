//! YouTube Music: which channel does this session belong to? Reads the page's client context,
//! asks the account switcher (falling back to the active-account menu), and resolves the
//! selected channel's handle to its `UC...` channel id. Every request is signed with the same
//! SAPISIDHASH scheme the web client uses. A display name alone never establishes identity.
use crate::http::{Http, HttpRequest, HttpResponse};
use crate::keeper::VerifyError;
use crate::validate::{overwrite_string, valid_youtube_session, YoutubeSession};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::time::Duration;

const DESKTOP_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const WWW: &str = "https://www.youtube.com";
const WEB_VERSION: &str = "2.20260708.00.00";
const TIMEOUT: Duration = Duration::from_secs(20);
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

/// What a verified session looks like after the page context was read: the account and the
/// session with its client context filled in.
pub struct YoutubeVerified {
    pub account_id: String,
    pub session: YoutubeSession,
}

fn rejected_or(error: String) -> VerifyError {
    VerifyError::Unavailable(error)
}

fn changed(what: &str) -> VerifyError {
    VerifyError::Unavailable(format!("YouTube's {what} was not in the expected form"))
}

fn client_id(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "WEB" | "1" => Some(("WEB", "1")),
        "WEB_REMIX" | "67" => Some(("WEB_REMIX", "67")),
        _ => None,
    }
}

/// The JSON object passed to the first `ytcfg.set({...})` in the page.
pub fn parse_ytcfg(html: &str) -> Option<Value> {
    for marker in ["ytcfg.set(", "ytcfg.set ("] {
        let mut from = 0;
        while let Some(found) = html[from..].find(marker) {
            let mut start = from + found + marker.len();
            while html[start..].starts_with(|c: char| c.is_whitespace()) {
                start += html[start..].chars().next().map_or(1, char::len_utf8);
            }
            if !html[start..].starts_with('{') {
                from = start;
                continue;
            }
            let (mut depth, mut in_string, mut escaped) = (0i32, false, false);
            let mut end = None;
            for (offset, ch) in html[start..].char_indices() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        in_string = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_string = true,
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(start + offset + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = end {
                if let Ok(value @ Value::Object(_)) =
                    serde_json::from_str::<Value>(&html[start..end])
                {
                    return Some(value);
                }
            }
            from = start;
        }
    }
    None
}

fn text(value: &Value) -> String {
    if let Some(runs) = value.get("runs").and_then(Value::as_array) {
        let joined: String = runs
            .iter()
            .filter_map(|run| run.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return joined;
        }
    }
    value
        .get("simpleText")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn valid_handle(value: &str) -> bool {
    let count = value.chars().count();
    count > 0
        && count <= 100
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-') || is_mark(c))
}

fn is_mark(c: char) -> bool {
    // Combining marks used in handles of scripts that need them; alphanumeric covers the rest.
    ('\u{0300}'..='\u{036f}').contains(&c)
        || ('\u{0900}'..='\u{0903}').contains(&c)
        || ('\u{093a}'..='\u{094f}').contains(&c)
}

fn channel_id_from_resolution(value: &Value) -> Option<String> {
    let id = value
        .pointer("/endpoint/browseEndpoint/browseId")
        .or_else(|| value.pointer("/browseEndpoint/browseId"))?
        .as_str()?;
    crate::validate::valid_youtube_channel_id(id).then(|| id.to_owned())
}

/// A redirect target from `resolve_url` that may be followed once: the handle, `/channel/`,
/// `/c/` or `/user/` forms on a YouTube host, no credentials, port or fragment.
pub fn safe_channel_resolution_url(value: &str) -> Option<String> {
    if value.len() > 2048
        || value
            .chars()
            .any(|c| c <= ' ' || c == '\u{7f}' || c == '\\')
    {
        return None;
    }
    let base = url::Url::parse(WWW).ok()?;
    let parsed = base.join(value).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    if parsed.scheme() != "https"
        || !["youtube.com", "www.youtube.com", "music.youtube.com"].contains(&host.as_str())
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let path = parsed.path();
    let mut segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if segments.last() == Some(&"") {
        segments.pop();
    }
    if ![1, 2].contains(&segments.len()) || segments.iter().any(|s| s.is_empty()) {
        return None;
    }
    let decoded: Vec<String> = segments
        .iter()
        .map(|s| percent_decode(s))
        .collect::<Option<_>>()?;
    if decoded.iter().any(|s| {
        s.is_empty()
            || s == "."
            || s == ".."
            || s.chars()
                .any(|c| matches!(c, '%' | '/' | '\\') || c < ' ' || c == '\u{7f}')
    }) {
        return None;
    }
    let handle_ok = |s: &str| valid_handle(s);
    if decoded.len() == 1 {
        let handle = decoded[0].strip_prefix('@')?;
        return handle_ok(handle).then(|| format!("{WWW}/@{}", encode(handle)));
    }
    if !["channel", "c", "user"].contains(&decoded[0].as_str()) || !handle_ok(&decoded[1]) {
        return None;
    }
    Some(format!("{WWW}/{}/{}", decoded[0], encode(&decoded[1])))
}

pub(crate) fn percent_decode(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

struct Cookies(Vec<(String, String)>);

impl Cookies {
    fn parse(header: &str) -> Option<Self> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (index, part) in header.split(';').enumerate() {
            let pair = if index == 0 {
                part
            } else {
                part.trim_start_matches([' ', '\t'])
            };
            let (name, value) = pair.split_once('=')?;
            if name.is_empty()
                || !COOKIE_NAMES.contains(&name)
                || pairs.iter().any(|(n, _)| n == name)
                || !(8..=4096).contains(&value.len())
                || value
                    .chars()
                    .any(|c| c.is_whitespace() || c == ';' || c.is_control())
            {
                return None;
            }
            pairs.push((name.to_owned(), value.to_owned()));
        }
        let has_auth = ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"]
            .iter()
            .any(|name| pairs.iter().any(|(n, _)| n == name));
        has_auth.then_some(Self(pairs))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn authorization(&self, timestamp: u64, origin: &str) -> String {
        let sources = [
            (
                "SAPISIDHASH",
                self.get("SAPISID")
                    .or_else(|| self.get("__Secure-3PAPISID")),
            ),
            ("SAPISID1PHASH", self.get("__Secure-1PAPISID")),
            ("SAPISID3PHASH", self.get("__Secure-3PAPISID")),
        ];
        sources
            .iter()
            .filter_map(|(scheme, value)| {
                let value = (*value)?;
                let digest = Sha1::digest(format!("{timestamp} {value} {origin}").as_bytes());
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                Some(format!("{scheme} {timestamp}_{hex}"))
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    /// The Music client against the session's own origin.
    Music,
    /// The stable web client against www.youtube.com (account list, handle resolution).
    Web,
    /// WEB against www with the profile selector only and no API key in the URL: playlist
    /// library, browse, edit and search.
    General,
}

pub(crate) struct Session<'a> {
    http: &'a dyn Http,
    cookies: Cookies,
    cookie_header: String,
    origin: String,
    now_ms: u64,
    client_name: String,
    client_header: String,
    client_version: String,
    api_key: String,
    visitor_data: String,
    data_sync_id: String,
    auth_user: String,
    hl: String,
    gl: String,
    logged_in: &'static str,
    selected_brand: Option<String>,
}

impl Session<'_> {
    pub(crate) fn request(
        &self,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
        kind: Kind,
        use_data_sync: bool,
        resolve_url: bool,
    ) -> HttpRequest {
        let (origin, name, id, version) = match kind {
            Kind::Web | Kind::General => (
                WWW.to_owned(),
                "WEB".to_owned(),
                "1".to_owned(),
                WEB_VERSION.to_owned(),
            ),
            Kind::Music => (
                self.origin.clone(),
                self.client_name.clone(),
                self.client_header.clone(),
                self.client_version.clone(),
            ),
        };
        let on_behalf = if use_data_sync && !resolve_url {
            if !self.data_sync_id.is_empty() {
                Some(self.data_sync_id.clone())
            } else if kind == Kind::Music {
                self.selected_brand.clone()
            } else {
                None
            }
        } else {
            None
        };
        let timestamp = self.now_ms / 1000;
        let mut headers = vec![
            ("Cookie".to_owned(), self.cookie_header.clone()),
            ("Origin".into(), origin.clone()),
            ("X-Origin".into(), origin.clone()),
            ("Referer".into(), format!("{origin}/")),
            ("X-YouTube-Client-Name".into(), id),
            ("X-YouTube-Client-Version".into(), version.clone()),
            ("X-Goog-AuthUser".into(), self.auth_user.clone()),
            (
                "Authorization".into(),
                self.cookies.authorization(timestamp, &origin),
            ),
            ("User-Agent".into(), DESKTOP_USER_AGENT.into()),
        ];
        if let Some(page) = &on_behalf {
            headers.push(("X-Goog-PageId".into(), page.clone()));
        }
        if !self.visitor_data.is_empty() {
            headers.push(("X-Goog-Visitor-Id".into(), self.visitor_data.clone()));
        }
        if self.logged_in == "true" {
            headers.push(("X-Youtube-Bootstrap-Logged-In".into(), "true".into()));
        }
        let query = if path.starts_with("/youtubei/") {
            if self.api_key.is_empty() || kind == Kind::General {
                "?prettyPrint=false".to_owned()
            } else {
                format!("?key={}&prettyPrint=false", encode(&self.api_key))
            }
        } else {
            String::new()
        };
        let payload = body.map(|body| {
            let mut client = json!({
                "clientName": name, "clientVersion": version, "hl": self.hl, "gl": self.gl,
            });
            if !self.visitor_data.is_empty() {
                client["visitorData"] = json!(self.visitor_data);
            }
            let mut user = json!({"lockedSafetyMode": false});
            if let Some(page) = &on_behalf {
                user["onBehalfOfUser"] = json!(page);
            }
            let mut full = json!({"context": {"client": client, "user": user}});
            if let (Some(target), Some(extra)) = (full.as_object_mut(), body.as_object()) {
                for (key, value) in extra {
                    target.insert(key.clone(), value.clone());
                }
            }
            full.to_string().into_bytes()
        });
        if method == "GET" {
            headers.push(("Accept".into(), "text/html".into()));
        } else {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        HttpRequest {
            method,
            url: format!("{origin}{path}{query}"),
            headers,
            body: payload,
            timeout: TIMEOUT,
        }
    }

    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, VerifyError> {
        let response = self.http.send(request).await.map_err(rejected_or)?;
        match response.status {
            401 | 403 => Err(VerifyError::Rejected),
            429 => Err(VerifyError::Unavailable(
                "YouTube limited the request".into(),
            )),
            s if !(200..300).contains(&s) => {
                Err(VerifyError::Unavailable(format!("YouTube answered {s}")))
            }
            _ => Ok(response),
        }
    }

    pub(crate) async fn call(
        &self,
        endpoint: &str,
        body: Value,
        kind: Kind,
        use_data_sync: bool,
    ) -> Result<Value, VerifyError> {
        let path = format!("/youtubei/v1/{endpoint}");
        let resolve = endpoint == "navigation/resolve_url";
        let response = self
            .send(self.request("POST", &path, Some(&body), kind, use_data_sync, resolve))
            .await?;
        response.json().ok_or_else(|| changed("answer"))
    }

    async fn resolve_handle(
        &self,
        handle: &str,
        seen: &mut Vec<String>,
    ) -> Result<Option<String>, VerifyError> {
        let clean = handle.trim().trim_start_matches('@').to_owned();
        if !valid_handle(&clean) || seen.contains(&clean.to_lowercase()) {
            return Ok(None);
        }
        seen.push(clean.to_lowercase());
        let url = format!("{WWW}/@{}", encode(&clean));
        let resolved = self
            .call(
                "navigation/resolve_url",
                json!({"url": url}),
                Kind::Web,
                false,
            )
            .await?;
        if let Some(id) = channel_id_from_resolution(&resolved) {
            return Ok(Some(id));
        }
        let Some(redirect) = resolved
            .pointer("/endpoint/urlEndpoint/url")
            .and_then(Value::as_str)
            .and_then(safe_channel_resolution_url)
        else {
            return Ok(None);
        };
        let second = self
            .call(
                "navigation/resolve_url",
                json!({"url": redirect}),
                Kind::Web,
                false,
            )
            .await?;
        Ok(channel_id_from_resolution(&second))
    }
}

fn find_account_items(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(contents)) = map
                .get("accountItemSectionRenderer")
                .and_then(|r| r.get("contents"))
            {
                for wrapper in contents {
                    if let Some(item) = wrapper.get("accountItem") {
                        out.push(item.clone());
                    }
                }
            }
            for child in map.values() {
                find_account_items(child, out);
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|child| find_account_items(child, out)),
        _ => {}
    }
}

fn active_header(menu: &Value) -> Option<Value> {
    let headers: Vec<&Value> = menu
        .get("actions")?
        .as_array()?
        .iter()
        .filter_map(|action| {
            action.pointer(
                "/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer",
            )
        })
        .collect();
    (headers.len() == 1).then(|| headers[0].clone())
}

/// Verify a YouTube session: returns the channel id and the session with its client context.
/// A request context for an already verified session (its page context is filled in).
pub(crate) fn session_for<'a>(
    http: &'a dyn Http,
    session: &YoutubeSession,
    now_ms: u64,
) -> Option<Session<'a>> {
    let cookies = Cookies::parse(&session.cookie_header)?;
    Some(Session {
        http,
        cookies,
        cookie_header: session.cookie_header.clone(),
        origin: session.origin.clone(),
        now_ms,
        client_name: session.client_name.clone(),
        client_header: client_id(&session.client_name)
            .map_or("1", |c| c.1)
            .to_owned(),
        client_version: session.client_version.clone(),
        api_key: String::from(session.api_key.as_str()),
        visitor_data: session.visitor_data.clone(),
        data_sync_id: session.data_sync_id.clone().unwrap_or_default(),
        auth_user: session.auth_user.clone(),
        hl: session.hl.clone(),
        gl: session.gl.clone(),
        logged_in: "unknown",
        selected_brand: None,
    })
}

pub async fn verify(
    http: &dyn Http,
    session: &YoutubeSession,
    now_ms: u64,
) -> Result<YoutubeVerified, VerifyError> {
    valid_youtube_session(session).map_err(|_| VerifyError::Rejected)?;
    let cookies = Cookies::parse(&session.cookie_header).ok_or(VerifyError::Rejected)?;
    let mut ctx = Session {
        http,
        cookies,
        cookie_header: session.cookie_header.clone(),
        origin: session.origin.clone(),
        now_ms,
        client_name: session.client_name.clone(),
        client_header: client_id(&session.client_name)
            .map_or("1", |c| c.1)
            .to_owned(),
        client_version: session.client_version.clone(),
        api_key: String::from(session.api_key.as_str()),
        visitor_data: session.visitor_data.clone(),
        data_sync_id: session.data_sync_id.clone().unwrap_or_default(),
        auth_user: session.auth_user.clone(),
        hl: session.hl.clone(),
        gl: session.gl.clone(),
        logged_in: "unknown",
        selected_brand: None,
    };

    // Bootstrap: read the client context from the Music page.
    let page = ctx
        .send(ctx.request("GET", "/", None, Kind::Music, true, false))
        .await?;
    let config = parse_ytcfg(&page.text()).ok_or_else(|| changed("client context"))?;
    let configured = client_id(
        config
            .get("INNERTUBE_CLIENT_NAME")
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            })
            .as_deref()
            .unwrap_or("WEB"),
    )
    .ok_or_else(|| changed("client context"))?;
    ctx.client_name = configured.0.to_owned();
    ctx.client_header = configured.1.to_owned();
    let str_of = |key: &str| config.get(key).and_then(Value::as_str).map(str::to_owned);
    ctx.client_version = str_of("INNERTUBE_CLIENT_VERSION").unwrap_or_default();
    ctx.api_key = str_of("INNERTUBE_API_KEY").unwrap_or_default();
    let configured_visitor = str_of("VISITOR_DATA").unwrap_or_default();
    if configured_visitor.len() > 512 || configured_visitor.chars().any(char::is_control) {
        return Err(changed("client context"));
    }
    if !configured_visitor.is_empty() {
        ctx.visitor_data = configured_visitor;
    }
    let configured_sync = match config.get("DATASYNC_ID") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(raw)) if raw.len() <= 512 => {
            raw.split("||").next().unwrap_or("").to_owned()
        }
        _ => return Err(changed("client context")),
    };
    if !configured_sync.is_empty()
        && (configured_sync.len() > 256
            || !configured_sync
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':')))
    {
        return Err(changed("client context"));
    }
    if !ctx.data_sync_id.is_empty()
        && !configured_sync.is_empty()
        && ctx.data_sync_id != configured_sync
    {
        // The account the page shows is not the one this session was captured for.
        return Err(VerifyError::Rejected);
    }
    if !configured_sync.is_empty() {
        ctx.data_sync_id = configured_sync;
    }
    let configured_auth_user = match config.get("SESSION_INDEX") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(changed("client context")),
    };
    if !configured_auth_user.is_empty()
        && (configured_auth_user.len() > 3
            || !configured_auth_user.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(changed("client context"));
    }
    if session.page_context_captured
        && !configured_auth_user.is_empty()
        && configured_auth_user != ctx.auth_user
    {
        return Err(VerifyError::Rejected);
    }
    if !configured_auth_user.is_empty() {
        ctx.auth_user = configured_auth_user;
    }
    ctx.hl = str_of("HL").unwrap_or_else(|| "en".into());
    ctx.gl = str_of("GL").unwrap_or_else(|| "US".into());
    ctx.logged_in = match config.get("LOGGED_IN").and_then(Value::as_bool) {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    };
    let version_ok = !ctx.client_version.is_empty()
        && ctx.client_version.len() <= 64
        && ctx
            .client_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let key_ok = ctx.api_key.is_empty()
        || ((10..=160).contains(&ctx.api_key.len())
            && ctx
                .api_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')));
    if !version_ok || !key_ok || (session.page_context_captured && ctx.visitor_data.is_empty()) {
        return Err(changed("client context"));
    }

    // Who is selected? The account switcher first, the active-account menu when it has nothing.
    let list = ctx
        .call(
            "account/accounts_list",
            json!({"requestType": "ACCOUNTS_LIST_REQUEST_TYPE_CHANNEL_SWITCHER", "callCircumstance": "SWITCHING_USERS_FULL"}),
            Kind::Web,
            false,
        )
        .await?;
    let mut items = Vec::new();
    find_account_items(&list, &mut items);
    let mut header: Option<Value> = None;
    if items.is_empty() {
        let menu = ctx
            .call("account/account_menu", json!({}), Kind::Music, true)
            .await?;
        header = active_header(&menu);
        if let Some(h) = &header {
            items.push(json!({
                "isSelected": true,
                "accountName": h.get("accountName").cloned().unwrap_or(Value::Null),
                "channelHandle": h.get("channelHandle").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    let selected: Vec<&Value> = items
        .iter()
        .filter(|item| item.get("isSelected").and_then(Value::as_bool) == Some(true))
        .collect();
    if selected.len() != 1 {
        return Err(VerifyError::Rejected);
    }
    let item = selected[0];
    let mut handle = text(item.get("channelHandle").unwrap_or(&Value::Null))
        .trim()
        .trim_start_matches('@')
        .to_owned();
    ctx.selected_brand = item
        .pointer("/serviceEndpoint/selectActiveIdentityEndpoint/supportedTokens")
        .and_then(Value::as_array)
        .and_then(|tokens| {
            tokens
                .iter()
                .filter_map(|t| t.pointer("/pageIdToken/pageId").and_then(Value::as_str))
                .find(|id| (10..=30).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_owned)
        });

    let mut seen = Vec::new();
    let mut verified = None;
    if !handle.is_empty() {
        verified = ctx.resolve_handle(&handle, &mut seen).await?;
    }
    if verified.is_none() {
        if header.is_none() {
            let menu = ctx
                .call("account/account_menu", json!({}), Kind::Music, true)
                .await?;
            header = active_header(&menu);
        }
        if let Some(h) = &header {
            let header_handle = text(h.get("channelHandle").unwrap_or(&Value::Null))
                .trim()
                .trim_start_matches('@')
                .to_owned();
            if !header_handle.is_empty()
                && (handle.is_empty() || header_handle.eq_ignore_ascii_case(&handle))
            {
                verified = ctx.resolve_handle(&header_handle, &mut seen).await?;
            }
        }
    }
    let account_id = verified.ok_or_else(|| changed("channel identity"))?;

    let name = text(item.get("accountName").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    let looks_like_email = {
        let parts: Vec<&str> = name.split('@').collect();
        parts.len() == 2 && !parts[0].is_empty() && parts[1].contains('.') && !name.contains(' ')
    };
    let display_name = if !name.is_empty()
        && !looks_like_email
        && name.len() <= 256
        && !name.chars().any(char::is_control)
    {
        name
    } else if !handle.is_empty() {
        format!("@{handle}")
    } else {
        "YouTube account".to_owned()
    };
    let mut out = session.clone();
    out.display_name = display_name;
    out.account_id = account_id.clone();
    out.client_name = ctx.client_name.clone();
    out.client_version = ctx.client_version.clone();
    out.api_key = ctx.api_key.clone();
    out.visitor_data = ctx.visitor_data.clone();
    out.data_sync_id = (!ctx.data_sync_id.is_empty()).then(|| ctx.data_sync_id.clone());
    out.auth_user = ctx.auth_user.clone();
    out.hl = ctx.hl.clone();
    out.gl = ctx.gl.clone();
    let mut cookie = std::mem::take(&mut ctx.cookie_header);
    overwrite_string(&mut cookie);
    Ok(YoutubeVerified {
        account_id,
        session: out,
    })
}
