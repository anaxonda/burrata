//! Verifier tests over scrubbed, hand-reduced recordings of each provider answer. No network.
use crate::http::{Http, HttpRequest, HttpResponse};
use crate::keeper::{Verifier, VerifyError};
use crate::spotify_verify::{decode_base32, parse_registry, totp};
use crate::traits::Provider;
use crate::validate::SecretString;
use crate::verifier::HttpVerifier;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Answers by URL fragment, first match wins; records every request.
struct Recorded {
    routes: Vec<(&'static str, Result<(u16, String), String>)>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Recorded {
    fn new(routes: Vec<(&'static str, Result<(u16, String), String>)>) -> Arc<Self> {
        Arc::new(Self {
            routes,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Http for Recorded {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        self.seen.lock().unwrap().push(request.clone());
        let body = request
            .body
            .as_ref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        for (fragment, answer) in &self.routes {
            let (path, wanted) = fragment.split_once('#').unwrap_or((fragment, ""));
            let url_matches = match path.strip_prefix('=') {
                Some(exact) => request.url == exact,
                None => request.url.contains(path),
            };
            if url_matches && body.contains(wanted) {
                return answer.clone().map(|(status, body)| HttpResponse {
                    status,
                    body: body.into_bytes(),
                });
            }
        }
        Err(format!("no recording for {}", request.url))
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

fn verifier(http: Arc<Recorded>) -> HttpVerifier {
    HttpVerifier::new(http, Arc::new(|| 1_800_000_000_000))
}

// RFC 6238 test secret "12345678901234567890", base32.
const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

#[test]
fn totp_matches_the_rfc_6238_vector() {
    assert_eq!(totp(RFC_SECRET, 59).unwrap(), "287082");
    assert_eq!(totp(RFC_SECRET, 1_111_111_109).unwrap(), "081804");
    assert!(totp(RFC_SECRET, 0).is_err());
}

#[test]
fn base32_ignores_stray_characters_and_refuses_short_secrets() {
    assert_eq!(decode_base32(RFC_SECRET).unwrap(), b"12345678901234567890");
    assert_eq!(decode_base32("GEZD-GNBV GY3TQOJQ").unwrap().len(), 10);
    assert!(decode_base32("GEZ").is_err());
    assert!(decode_base32("11111111").is_err());
}

fn registry(entries: Value) -> String {
    json!({"files": {"secrets.json": {"content": entries.to_string()}}}).to_string()
}

#[test]
fn the_registry_yields_the_newest_valid_secret() {
    let payload: Value = serde_json::from_str(&registry(json!([
        {"s": RFC_SECRET, "v": 9},
        {"s": "11111111", "v": 12},
        {"s": RFC_SECRET, "v": 10},
        {"s": RFC_SECRET, "v": 0},
    ])))
    .unwrap();
    assert_eq!(parse_registry(&payload).unwrap().version, 10);
    assert!(parse_registry(&json!({"files": {}})).is_err());
    assert!(parse_registry(&json!({"nothing": 1})).is_err());
}

fn spotify_routes(token_body: &str) -> Vec<(&'static str, Result<(u16, String), String>)> {
    vec![
        (
            "api.github.com/gists",
            Ok((200, registry(json!([{"s": RFC_SECRET, "v": 7}])))),
        ),
        ("spotify-gql-hashes.json", Ok((404, String::new()))),
        ("/api/server-time", Ok((200, r#"{"serverTime":59}"#.into()))),
        ("/api/token", Ok((200, token_body.into()))),
        (
            "pathfinder/v2/query",
            Ok((
                200,
                r#"{"data":{"me":{"profile":{"uri":"spotify:user:31abcdefg","name":"Someone"}}}}"#
                    .into(),
            )),
        ),
    ]
}

const COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";

#[test]
fn spotify_verifies_the_cookie_and_returns_only_the_profile_id() {
    let http = Recorded::new(spotify_routes(
        r#"{"accessToken":"BQDfaketoken1234567890","isAnonymous":false}"#,
    ));
    let verified =
        block(verifier(http.clone()).verify(Provider::Spotify, &SecretString(COOKIE.into())))
            .unwrap();
    assert_eq!(verified.account_id, "31abcdefg");
    assert!(verified.credential.is_none());
    let seen = http.requests();
    let token = seen.iter().find(|r| r.url.contains("/api/token")).unwrap();
    assert!(token.url.contains("totp=287082") && token.url.contains("totpVer=7"));
    // The cookie goes to open.spotify.com only; the bearer token goes to the partner API only.
    for request in &seen {
        let has_cookie = request.headers.iter().any(|(n, _)| n == "Cookie");
        assert_eq!(
            has_cookie,
            request.url.starts_with("https://open.spotify.com/"),
            "{}",
            request.url
        );
        let has_bearer = request.headers.iter().any(|(n, _)| n == "Authorization");
        assert_eq!(
            has_bearer,
            request.url.contains("api-partner"),
            "{}",
            request.url
        );
    }
}

#[test]
fn spotify_anonymous_and_refused_tokens_are_rejections() {
    let http = Recorded::new(spotify_routes(
        r#"{"accessToken":"BQDfaketoken1234567890","isAnonymous":true}"#,
    ));
    let result = block(verifier(http).verify(Provider::Spotify, &SecretString(COOKIE.into())));
    assert!(matches!(result, Err(VerifyError::Rejected)));
    let mut routes = spotify_routes("{}");
    routes[3] = ("/api/token", Ok((401, "{}".into())));
    let result = block(
        verifier(Recorded::new(routes)).verify(Provider::Spotify, &SecretString(COOKIE.into())),
    );
    assert!(matches!(result, Err(VerifyError::Rejected)));
}

#[test]
fn spotify_outages_are_not_rejections() {
    let mut routes = spotify_routes("{}");
    routes[3] = ("/api/token", Ok((503, String::new())));
    let result = block(
        verifier(Recorded::new(routes)).verify(Provider::Spotify, &SecretString(COOKIE.into())),
    );
    assert!(matches!(result, Err(VerifyError::Unavailable(_))));
    let routes = vec![("api.github.com/gists", Err("offline".to_owned()))];
    let result = block(
        verifier(Recorded::new(routes)).verify(Provider::Spotify, &SecretString(COOKIE.into())),
    );
    assert!(matches!(result, Err(VerifyError::Unavailable(_))));
}

#[test]
fn spotify_tries_the_next_query_hash_when_one_is_unknown() {
    let hashes = json!({"operations": {"profileAttributes": {"hash": "a".repeat(64), "previous_hash": "b".repeat(64)}}});
    let mut routes = spotify_routes(r#"{"accessToken":"BQDfaketoken1234567890"}"#);
    routes[1] = ("spotify-gql-hashes.json", Ok((200, hashes.to_string())));
    // The registry's current hash is unknown to Spotify (412); the previous one works.
    routes.insert(
        2,
        (
            "pathfinder/v2/query#aaaaaaaaaaaa",
            Ok((
                412,
                r#"{"errors":[{"message":"PersistedQueryNotFound"}]}"#.into(),
            )),
        ),
    );
    let http = Recorded::new(routes);
    let verified =
        block(verifier(http.clone()).verify(Provider::Spotify, &SecretString(COOKIE.into())))
            .unwrap();
    assert_eq!(verified.account_id, "31abcdefg");
    let queries = http
        .requests()
        .into_iter()
        .filter(|r| r.url.contains("pathfinder"))
        .count();
    assert_eq!(queries, 2);
}

const YT_COOKIE: &str =
    "SAPISID=abcdefghijklmnop; __Secure-3PAPISID=abcdefghijklmnop; SID=abcdefghijklmnop";
const CHANNEL: &str = "UCabcdefghijklmnopqrstuv";

fn youtube_credential() -> SecretString {
    SecretString(
        json!({
            "origin": "https://music.youtube.com", "cookieHeader": YT_COOKIE,
            "accountId": "@pending", "displayName": "YouTube account",
            "clientName": "WEB", "clientVersion": "0.0", "apiKey": "",
            "visitorData": "CgtvisitorDATA", "authUser": "0",
            "pageContextCaptured": true, "hl": "en", "gl": "US"
        })
        .to_string(),
    )
}

fn page() -> String {
    format!(
        "<html><script>ytcfg.set({});</script></html>",
        json!({
            "INNERTUBE_CLIENT_NAME": "WEB_REMIX", "INNERTUBE_CLIENT_VERSION": "1.20260701.01.00",
            "INNERTUBE_API_KEY": "AIzaSyEXAMPLEexampleEXAMPLE", "VISITOR_DATA": "CgtvisitorDATA",
            "SESSION_INDEX": 0, "HL": "en", "GL": "US", "LOGGED_IN": true
        })
    )
}

fn accounts(selected: &[bool]) -> String {
    let contents: Vec<Value> = selected
        .iter()
        .map(|s| json!({"accountItem": {"isSelected": s, "accountName": {"simpleText": "Name"}, "channelHandle": {"runs": [{"text": "@somebody"}]}}}))
        .collect();
    json!({"actions": [{"getMultiPageMenuAction": {"menu": {"multiPageMenuRenderer": {"sections": [{"accountSectionListRenderer": {"contents": [{"accountItemSectionRenderer": {"contents": contents}}]}}]}}}}]}).to_string()
}

fn resolved() -> String {
    json!({"endpoint": {"browseEndpoint": {"browseId": CHANNEL}}}).to_string()
}

fn youtube_routes() -> Vec<(&'static str, Result<(u16, String), String>)> {
    vec![
        ("=https://music.youtube.com/", Ok((200, page()))),
        ("account/accounts_list", Ok((200, accounts(&[false, true])))),
        ("navigation/resolve_url", Ok((200, resolved()))),
    ]
}

#[test]
fn youtube_verifies_the_selected_channel_and_returns_the_filled_in_session() {
    let http = Recorded::new(youtube_routes());
    let verified =
        block(verifier(http.clone()).verify(Provider::Youtube, &youtube_credential())).unwrap();
    assert_eq!(verified.account_id, CHANNEL);
    let stored: crate::validate::YoutubeSession =
        serde_json::from_str(&verified.credential.unwrap().0).unwrap();
    assert_eq!(stored.account_id, CHANNEL);
    assert_eq!(stored.client_name, "WEB_REMIX");
    assert_eq!(stored.client_version, "1.20260701.01.00");
    assert_eq!(stored.api_key, "AIzaSyEXAMPLEexampleEXAMPLE");
    // Every call is signed, and nothing but YouTube hosts is contacted.
    for request in http.requests() {
        assert!(
            request.url.starts_with("https://www.youtube.com/")
                || request.url.starts_with("https://music.youtube.com/")
        );
        let auth = &request
            .headers
            .iter()
            .find(|(n, _)| n == "Authorization")
            .unwrap()
            .1;
        assert!(auth.starts_with("SAPISIDHASH 1800000000_"), "{auth}");
        assert!(request.headers.iter().any(|(n, _)| n == "Cookie"));
    }
}

#[test]
fn youtube_refusals_and_outages_are_told_apart() {
    let mut routes = youtube_routes();
    routes[1] = ("account/accounts_list", Ok((401, "{}".into())));
    let result =
        block(verifier(Recorded::new(routes)).verify(Provider::Youtube, &youtube_credential()));
    assert!(matches!(result, Err(VerifyError::Rejected)));
    let mut routes = youtube_routes();
    routes[1] = ("account/accounts_list", Ok((503, "{}".into())));
    let result =
        block(verifier(Recorded::new(routes)).verify(Provider::Youtube, &youtube_credential()));
    assert!(matches!(result, Err(VerifyError::Unavailable(_))));
    // Two selected accounts, or none, cannot establish who is signed in.
    for selected in [&[true, true][..], &[false, false][..]] {
        let mut routes = youtube_routes();
        routes[1] = ("account/accounts_list", Ok((200, accounts(selected))));
        routes.insert(3, ("account/account_menu", Ok((200, "{}".into()))));
        let result =
            block(verifier(Recorded::new(routes)).verify(Provider::Youtube, &youtube_credential()));
        assert!(matches!(result, Err(VerifyError::Rejected)), "{selected:?}");
    }
}

#[test]
fn youtube_falls_back_to_the_active_account_menu_and_follows_one_redirect() {
    let menu = json!({"actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {"header": {"activeAccountHeaderRenderer": {"accountName": {"simpleText": "Name"}, "channelHandle": {"simpleText": "@somebody"}}}}}}}]});
    let routes = vec![
        ("=https://music.youtube.com/", Ok((200, page()))),
        ("account/accounts_list", Ok((200, "{}".into()))),
        ("account/account_menu", Ok((200, menu.to_string()))),
        (
            "navigation/resolve_url#%40somebody",
            Ok((
                200,
                json!({"endpoint": {"urlEndpoint": {"url": "/@somebody"}}}).to_string(),
            )),
        ),
        ("navigation/resolve_url", Ok((200, resolved()))),
    ];
    let verified =
        block(verifier(Recorded::new(routes)).verify(Provider::Youtube, &youtube_credential()))
            .unwrap();
    assert_eq!(verified.account_id, CHANNEL);
}

#[test]
fn a_page_for_another_account_is_a_rejection() {
    let other = page().replace("\"SESSION_INDEX\":0", "\"SESSION_INDEX\":1");
    let mut routes = youtube_routes();
    routes[0] = ("=https://music.youtube.com/", Ok((200, other)));
    let result =
        block(verifier(Recorded::new(routes)).verify(Provider::Youtube, &youtube_credential()));
    assert!(matches!(result, Err(VerifyError::Rejected)));
}

#[test]
fn redirect_targets_are_limited_to_channel_pages_on_youtube_hosts() {
    use crate::youtube_verify::safe_channel_resolution_url as safe;
    assert_eq!(
        safe("/@somebody").unwrap(),
        "https://www.youtube.com/@somebody"
    );
    assert_eq!(
        safe("https://music.youtube.com/channel/UCabc").unwrap(),
        "https://www.youtube.com/channel/UCabc"
    );
    for bad in [
        "https://evil.example/@x",
        "https://user:pw@www.youtube.com/@x",
        "https://www.youtube.com:444/@x",
        "/watch/abc/def",
        "/@a/b/c",
        "//evil.example/@x",
        "/@../x",
        "/@x#frag",
    ] {
        assert!(safe(bad).is_none(), "{bad}");
    }
}

#[test]
fn no_error_or_result_text_carries_a_cookie_or_token() {
    let http = Recorded::new(spotify_routes(
        r#"{"accessToken":"BQDfaketoken1234567890","isAnonymous":true}"#,
    ));
    let error = block(verifier(http).verify(Provider::Spotify, &SecretString(COOKIE.into())))
        .err()
        .unwrap();
    assert!(
        !format!("{error:?}").contains("AQDabc") && !format!("{error:?}").contains("BQDfaketoken")
    );
}

#[test]
fn a_refusing_registry_is_an_outage_not_a_rejected_session() {
    let mut routes = spotify_routes("{}");
    routes[0] = ("api.github.com/gists", Ok((403, "{}".into())));
    let result = block(
        verifier(Recorded::new(routes)).verify(Provider::Spotify, &SecretString(COOKIE.into())),
    );
    assert!(matches!(result, Err(VerifyError::Unavailable(_))));
}
