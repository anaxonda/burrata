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
                    retry_after: None,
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

// ---- YouTube playlists over recorded answers ----

use crate::validate::YoutubeSession;
use crate::youtube_playlists::YoutubeClient;

const LIST: &str = "PLabcdefghijklmnop";

fn verified_session() -> YoutubeSession {
    let mut session: YoutubeSession = serde_json::from_str(&youtube_credential().0).unwrap();
    session.account_id = CHANNEL.to_owned();
    session
}

fn video(index: usize, id: &str, set: &str, title: &str) -> Value {
    json!({"playlistVideoRenderer": {"videoId": id, "setVideoId": set, "isPlayable": true,
        "title": {"runs": [{"text": title}]}, "lengthText": {"simpleText": format!("{}:10", index + 2)},
        "shortBylineText": {"runs": [{"text": "A Channel"}]}}})
}

fn playlist_page(
    editable: bool,
    owner: &str,
    rows: Vec<Value>,
    total: &str,
    token: Option<&str>,
) -> String {
    let mut contents = rows;
    if let Some(token) = token {
        contents.push(json!({"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": token}}}}));
    }
    json!({
        "header": {"playlistHeaderRenderer": {"playlistId": LIST, "isEditable": editable, "privacy": "PRIVATE",
            "title": {"simpleText": "Concertos"},
            "ownerEndpoint": {"browseEndpoint": {"browseId": owner}}}},
        "sidebar": {"playlistSidebarRenderer": {"items": [{"playlistSidebarPrimaryInfoRenderer": {"stats": [{"simpleText": total}]}}]}},
        "contents": {"twoColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"selected": true, "content": {"sectionListRenderer": {"contents": [
            {"itemSectionRenderer": {"contents": [{"playlistVideoListRenderer": {"playlistId": LIST, "contents": contents}}]}}]}}}}]}}
    })
    .to_string()
}

fn continuation_page(rows: Vec<Value>) -> String {
    json!({"onResponseReceivedActions": [{"appendContinuationItemsAction": {"continuationItems": rows}}]}).to_string()
}

fn client<'a>(http: &'a Recorded, session: &'a YoutubeSession) -> YoutubeClient<'a> {
    YoutubeClient {
        http,
        session,
        now_ms: 1_800_000_000_000,
    }
}

fn routes_with(extra: Vec<(&'static str, Result<(u16, String), String>)>) -> Arc<Recorded> {
    let mut routes = extra;
    routes.extend(youtube_routes());
    Recorded::new(routes)
}

#[test]
fn a_playlist_is_read_across_pages_with_entry_ids_and_the_account_is_checked_first() {
    let first = playlist_page(
        true,
        CHANNEL,
        vec![video(0, "aaaaaaaaaaa", "s1", "Allegro")],
        "2 videos",
        Some("TOKEN_ONE"),
    );
    let second = continuation_page(vec![video(1, "bbbbbbbbbbb", "s2", "Adagio")]);
    let http = routes_with(vec![
        ("v1/browse?#TOKEN_ONE", Ok((200, second))),
        ("v1/browse?#VLPLabcdefghijklmnop", Ok((200, first))),
    ]);
    let session = verified_session();
    let page = block(client(&http, &session).get_playlist(LIST, None)).unwrap();
    assert_eq!(page["accountId"], CHANNEL);
    assert_eq!(page["total"], 2);
    assert_eq!(page["playlist"]["title"], "Concertos");
    assert_eq!(page["playlist"]["canEdit"], true);
    assert_eq!(page["playlist"]["visibility"], "private");
    assert_eq!(page["entries"][0]["entryId"], "s1");
    assert_eq!(page["entries"][0]["durationSeconds"], 130);
    let cursor = page["nextCursor"].as_str().unwrap().to_owned();
    let page2 = block(client(&http, &session).get_playlist(LIST, Some(&cursor))).unwrap();
    assert_eq!(page2["entries"][0]["trackId"], "bbbbbbbbbbb");
    assert_eq!(page2["complete"], true);
    // The cookie is only ever a header, and only to YouTube hosts.
    for request in http.requests() {
        assert!(
            request.url.starts_with("https://www.youtube.com/")
                || request.url.starts_with("https://music.youtube.com/")
        );
    }
    // A cursor from another playlist is refused.
    let wrong = cursor.replace("PLabcdefghijklmnop", "PLzzzzzzzzzzzzzzzz");
    assert_eq!(
        block(client(&http, &session).get_playlist(LIST, Some(&wrong)))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}

#[test]
fn the_library_lists_playlists_with_a_continuation() {
    let library = json!({"contents": {"twoColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"selected": true, "content": {"sectionListRenderer": {"contents": [
        {"itemSectionRenderer": {"contents": [{"lockupViewModel": {"contentId": LIST, "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
            "metadata": {"lockupMetadataViewModel": {"title": {"content": "Concertos"}}}}},
            {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "LIBTOKEN"}}}}]}}]}}}}]}}});
    let http = routes_with(vec![(
        "v1/browse?#FEplaylist_aggregation",
        Ok((200, library.to_string())),
    )]);
    let session = verified_session();
    let page = block(client(&http, &session).list_playlists(None)).unwrap();
    assert_eq!(page["items"][0]["id"], LIST);
    assert_eq!(page["items"][0]["title"], "Concertos");
    assert!(page["nextCursor"]
        .as_str()
        .unwrap()
        .starts_with("yt-library-v1:"));
}

fn edit_routes(live: String, outcome: &str) -> Arc<Recorded> {
    routes_with(vec![
        ("browse/edit_playlist", Ok((200, outcome.to_owned()))),
        ("v1/browse?#VLPLabcdefghijklmnop", Ok((200, live))),
    ])
}

fn two_rows() -> Vec<Value> {
    vec![
        video(0, "aaaaaaaaaaa", "s1", "Allegro"),
        video(1, "bbbbbbbbbbb", "s2", "Adagio"),
    ]
}

fn snapshot() -> Vec<Value> {
    vec![
        json!({"entryId": "s1", "trackId": "aaaaaaaaaaa"}),
        json!({"entryId": "s2", "trackId": "bbbbbbbbbbb"}),
    ]
}

#[test]
fn a_reviewed_edit_is_sent_only_after_the_snapshot_and_ownership_check() {
    let ok = json!({"status": "STATUS_SUCCEEDED", "playlistEditResults": [
        {"playlistEditVideoAddedResultData": {"videoId": "ccccccccccc", "setVideoId": "s3"}}]})
    .to_string();
    let http = edit_routes(
        playlist_page(true, CHANNEL, two_rows(), "2 videos", None),
        &ok,
    );
    let session = verified_session();
    let actions = vec![
        json!({"type": "add", "trackId": "ccccccccccc"}),
        json!({"type": "remove", "entryId": "s1", "trackId": "aaaaaaaaaaa"}),
    ];
    let done =
        block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &actions)).unwrap();
    assert_eq!(done["applied"], 2);
    assert_eq!(done["added"], 1);
    let sent = http
        .requests()
        .into_iter()
        .find(|r| r.url.contains("edit_playlist"))
        .unwrap();
    let body = String::from_utf8(sent.body.unwrap()).unwrap();
    assert!(
        body.contains("ACTION_ADD_VIDEO")
            && body.contains("ACTION_REMOVE_VIDEO")
            && body.contains("removedVideoId")
    );
}

#[test]
fn an_edit_is_refused_and_nothing_is_sent_when_the_playlist_changed_or_is_not_owned() {
    let ok = json!({"status": "STATUS_SUCCEEDED"}).to_string();
    let session = verified_session();
    let actions = vec![json!({"type": "add", "trackId": "ccccccccccc"})];
    // Changed after preview.
    let http = edit_routes(
        playlist_page(true, CHANNEL, vec![two_rows().remove(0)], "1 video", None),
        &ok,
    );
    let error = block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &actions))
        .unwrap_err();
    assert_eq!(error.code, "CONFLICT");
    assert!(!http
        .requests()
        .iter()
        .any(|r| r.url.contains("edit_playlist")));
    // Not editable by this channel.
    let http = edit_routes(
        playlist_page(
            true,
            "UCsomeoneelse00000000000",
            two_rows(),
            "2 videos",
            None,
        ),
        &ok,
    );
    let error = block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &actions))
        .unwrap_err();
    assert_eq!(error.code, "UNSUPPORTED");
    assert!(!http
        .requests()
        .iter()
        .any(|r| r.url.contains("edit_playlist")));
    // System collections and malformed actions never reach the network.
    let http = edit_routes(String::new(), &ok);
    assert_eq!(
        block(client(&http, &session).apply_playlist_edits("LM", &[], &actions))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
    let bad = vec![json!({"type": "add", "trackId": "ccccccccccc", "extra": 1})];
    let http = edit_routes(
        playlist_page(true, CHANNEL, two_rows(), "2 videos", None),
        &ok,
    );
    assert_eq!(
        block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &bad))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
    assert!(!http
        .requests()
        .iter()
        .any(|r| r.url.contains("edit_playlist")));
}

#[test]
fn an_unconfirmed_edit_answer_is_an_unknown_outcome_never_a_success() {
    let session = verified_session();
    let actions = vec![json!({"type": "add", "trackId": "ccccccccccc"})];
    // Succeeded, but the added video's occurrence id is missing from the answer.
    let http = edit_routes(
        playlist_page(true, CHANNEL, two_rows(), "2 videos", None),
        &json!({"status": "STATUS_SUCCEEDED"}).to_string(),
    );
    let error = block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &actions))
        .unwrap_err();
    assert_eq!(error.code, "OUTCOME_UNKNOWN");
    let http = edit_routes(
        playlist_page(true, CHANNEL, two_rows(), "2 videos", None),
        &json!({"status": "STATUS_FAILED"}).to_string(),
    );
    assert_eq!(
        block(client(&http, &session).apply_playlist_edits(LIST, &snapshot(), &actions))
            .unwrap_err()
            .code,
        "OUTCOME_UNKNOWN"
    );
}

#[test]
fn a_session_now_on_another_channel_reads_and_edits_nothing() {
    let mut session = verified_session();
    session.account_id = "UCanotherchannel0000000".to_owned();
    let http = routes_with(vec![]);
    let error = block(client(&http, &session).list_playlists(None)).unwrap_err();
    assert_eq!(error.code, "ACCOUNT_CHANGED");
    assert!(!http.requests().iter().any(|r| r.url.contains("v1/browse")));
}

#[test]
fn the_youtube_verification_playlist_is_created_private_and_only_for_the_confirmed_channel() {
    let http = routes_with(vec![(
        "playlist/create",
        Ok((
            200,
            json!({"playlistId": "PLnewverification01"}).to_string(),
        )),
    )]);
    let session = verified_session();
    let created =
        block(client(&http, &session).create_verification_playlist(CHANNEL, None)).unwrap();
    assert_eq!(created["status"], "CREATED_REQUIRES_READBACK");
    let sent = http
        .requests()
        .into_iter()
        .find(|r| r.url.contains("playlist/create"))
        .unwrap();
    let body = String::from_utf8(sent.body.unwrap()).unwrap();
    assert!(body.contains("\"privacyStatus\":\"PRIVATE\""));
    let other = block(
        client(&http, &session).create_verification_playlist("UCsomeoneelse00000000000", None),
    )
    .unwrap_err();
    assert_eq!(other.code, "ACCOUNT_CHANGED");
    // A creation answer without a playlist id is an unknown outcome, never a retry.
    let http = routes_with(vec![("playlist/create", Ok((200, "{}".into())))]);
    assert_eq!(
        block(client(&http, &session).create_verification_playlist(CHANNEL, None))
            .unwrap_err()
            .code,
        "OUTCOME_UNKNOWN"
    );
}

#[test]
fn a_channels_public_playlists_are_listed_only_when_the_playlists_tab_is_confirmed() {
    let resolved_playlists = json!({"endpoint": {"browseEndpoint": {"browseId": CHANNEL, "params": "EglwbGF5bGlzdHM="}}}).to_string();
    let page = |returned: &str| {
        json!({"metadata": {"channelMetadataRenderer": {"externalId": returned}},
            "contents": {"twoColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"selected": true,
                "endpoint": {"browseEndpoint": {"browseId": CHANNEL}, "commandMetadata": {"webCommandMetadata": {"url": format!("/channel/{CHANNEL}/playlists")}}},
                "content": {"sectionListRenderer": {"contents": [{"itemSectionRenderer": {"contents": [{"gridRenderer": {"targetId": "browse-feed1",
                    "items": [{"gridPlaylistRenderer": {"playlistId": "PLaaaaaaaaaaaa", "title": {"simpleText": "Mix"}, "videoCount": "4"}},
                              {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "CTOKEN"}}}}]}}]}}]}}}}]}}})
        .to_string()
    };
    let session = verified_session();
    let http = routes_with(vec![
        (
            "navigation/resolve_url#/playlists",
            Ok((200, resolved_playlists.clone())),
        ),
        ("v1/browse?#browseId", Ok((200, page(CHANNEL)))),
    ]);
    let out = block(client(&http, &session).list_channel_playlists(CHANNEL, None)).unwrap();
    assert_eq!(out["items"][0]["id"], "PLaaaaaaaaaaaa");
    assert_eq!(out["items"][0]["total"], 4);
    assert_eq!(out["complete"], false);
    assert!(out["nextCursor"]
        .as_str()
        .unwrap()
        .starts_with("yt-library-v1:"));
    // A page that names another channel is refused.
    let http = routes_with(vec![
        (
            "navigation/resolve_url#/playlists",
            Ok((200, resolved_playlists)),
        ),
        (
            "v1/browse?#browseId",
            Ok((200, page("UCsomeoneelse00000000000"))),
        ),
    ]);
    let error = block(client(&http, &session).list_channel_playlists(CHANNEL, None)).unwrap_err();
    assert_eq!(error.code, "PROVIDER_CHANGED");
    // Input that is not a public channel is refused before any browse.
    let http = routes_with(vec![]);
    assert_eq!(
        block(client(&http, &session).list_channel_playlists("https://example.com/x", None))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}

#[test]
fn search_finds_tracks_playlists_and_channels_with_account_bound_cursors() {
    let results = json!({"contents": [{"videoRenderer": {"videoId": "aaaaaaaaaaa", "title": {"runs": [{"text": "Adagio"}]},
        "ownerText": {"runs": [{"text": "A Channel"}]}, "lengthText": {"simpleText": "10:00"}}},
        {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "NEXT"}}}}]})
    .to_string();
    let http = routes_with(vec![("v1/search?", Ok((200, results)))]);
    let session = verified_session();
    let page = block(client(&http, &session).search("adagio", Some("track"), None, None)).unwrap();
    assert_eq!(page["items"][0]["id"], "aaaaaaaaaaa");
    assert_eq!(page["items"][0]["data"]["durationSeconds"], 600);
    let cursor = page["nextCursor"].as_str().unwrap().to_owned();
    assert!(
        block(client(&http, &session).search("adagio", Some("track"), None, Some(&cursor))).is_ok()
    );
    // A cursor for another query or kind is refused.
    assert_eq!(
        block(client(&http, &session).search("other", Some("track"), None, Some(&cursor)))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(client(&http, &session).search("adagio", Some("playlist"), None, Some(&cursor)))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}
