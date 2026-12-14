//! Headless Spotify and YouTube sign-in: a captured browser session is verified with the
//! provider (recorded answers, no network), kept, reported without its secrets, and a refused
//! session changes nothing.
#![cfg(not(windows))]
use burrata_daemon::{start, DaemonConfig};
use burrata_provider_session::http::{Http, HttpRequest, HttpResponse};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";
const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

/// Spotify answers; `token_status` picks what the token service says.
struct Spotify {
    token_status: Mutex<u16>,
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Http for Spotify {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        self.calls.lock().unwrap().push(request.url.clone());
        let ok = |body: Value| {
            Ok(HttpResponse {
                status: 200,
                body: body.to_string().into_bytes(),
            })
        };
        if request.url.contains("api.github.com/gists") {
            let entries = json!([{"s": RFC_SECRET, "v": 7}]).to_string();
            return ok(json!({"files": {"a.json": {"content": entries}}}));
        }
        if request.url.contains("spotify-gql-hashes") {
            return Ok(HttpResponse {
                status: 404,
                body: Vec::new(),
            });
        }
        if request.url.contains("/api/server-time") {
            return ok(json!({"serverTime": 59}));
        }
        if request.url.contains("/api/token") {
            let status = *self.token_status.lock().unwrap();
            return Ok(HttpResponse {
                status,
                body: json!({"accessToken": "BQDfaketoken1234567890"})
                    .to_string()
                    .into_bytes(),
            });
        }
        if request.url.contains("pathfinder") {
            let body =
                String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
            if body.contains("libraryV3") {
                return ok(
                    json!({"data": {"me": {"libraryV3": {"totalCount": 1, "items": [{"item": {
                    "__typename": "PlaylistResponseWrapper",
                    "data": {"uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", "name": "Concertos",
                             "ownerV2": {"data": {"uri": "spotify:user:31abcdefg", "name": "Me"}},
                             "attributes": [{"key": "totalcount", "value": "12"}]}}}]}}}}),
                );
            }
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
        }
        if request.url == "https://api.spotify.com/v1/me/playlists" {
            return ok(json!({"id": "AAAAAAAAAAAAAAAAAAAAAA"}));
        }
        if request
            .url
            .starts_with("https://api.spotify.com/v1/playlists/")
        {
            return ok(
                json!({"id": "AAAAAAAAAAAAAAAAAAAAAA", "owner": {"id": "31abcdefg"},
                "name": "Burrata verification", "public": false, "collaborative": false,
                "tracks": {"total": 0, "items": [], "next": null}}),
            );
        }
        Err(format!("unexpected request {}", request.url))
    }
}

async fn call(
    daemon: &burrata_daemon::RunningDaemon,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let registry = burrata_service::catalog::registry();
    let request = burrata_service::Request {
        name: name.into(),
        arguments,
        principal: burrata_service::Principal::Full,
        dry_run: false,
        idempotency_key: None,
    };
    registry
        .dispatch(
            daemon.service.as_ref(),
            &daemon.service.idempotency,
            request,
        )
        .await
        .map_err(|error| error.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_captured_spotify_session_is_verified_kept_and_a_refused_one_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let http = Arc::new(Spotify {
        token_status: Mutex::new(200),
        calls: Mutex::new(Vec::new()),
    });
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    config.provider_http = Some(http.clone());
    let daemon = start(config).await.unwrap();

    let status = call(&daemon, "get_managed_provider_session_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["spotifyAccountId"], Value::Null);
    assert_eq!(status["nativeLoginAvailable"], false);

    let status = call(
        &daemon,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": COOKIE}),
    )
    .await
    .unwrap();
    assert_eq!(status["spotifyAccountId"], "31abcdefg");
    assert_eq!(status["mode"], "native-ready");
    assert!(
        !status.to_string().contains("sp_dc"),
        "no secret in the status"
    );

    // A new capture the provider refuses: the kept session stays, the error says why.
    *http.token_status.lock().unwrap() = 401;
    let error = call(
        &daemon,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": "sp_dc=AQDzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("did not accept"), "{error}");
    assert!(!error.contains("AQDzzz"));
    let status = call(&daemon, "get_managed_provider_session_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["spotifyAccountId"], "31abcdefg");

    // Malformed input is refused before anything is asked of Spotify.
    let before = http.calls.lock().unwrap().len();
    let error = call(
        &daemon,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": "nope"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("usable form"), "{error}");
    assert_eq!(http.calls.lock().unwrap().len(), before);

    let error = call(
        &daemon,
        "import_provider_session",
        json!({"provider": "tidal", "cookieHeader": COOKIE}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("spotify or youtube"), "{error}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_host_creates_the_verification_playlist_once_and_reads_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let http = Arc::new(Spotify {
        token_status: Mutex::new(200),
        calls: Mutex::new(Vec::new()),
    });
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    config.provider_http = Some(http.clone());
    let daemon = start(config).await.unwrap();
    // Nothing is created for a host with no confirmed account.
    let error = call(
        &daemon,
        "create_verification_playlist",
        json!({"provider": "spotify"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("Confirm this provider account"), "{error}");
    call(
        &daemon,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": COOKIE}),
    )
    .await
    .unwrap();
    let created = call(
        &daemon,
        "create_verification_playlist",
        json!({"provider": "spotify"}),
    )
    .await
    .unwrap();
    assert_eq!(created["status"], "VERIFIED");
    assert_eq!(created["playlistId"], "AAAAAAAAAAAAAAAAAAAAAA");
    // One-shot: a second attempt is refused and sends nothing.
    let before = http.calls.lock().unwrap().len();
    let error = call(
        &daemon,
        "create_verification_playlist",
        json!({"provider": "spotify"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("already attempted"), "{error}");
    assert_eq!(http.calls.lock().unwrap().len(), before);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_host_lists_the_signed_in_accounts_remote_playlists() {
    let dir = tempfile::tempdir().unwrap();
    let http = Arc::new(Spotify {
        token_status: Mutex::new(200),
        calls: Mutex::new(Vec::new()),
    });
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    config.provider_http = Some(http.clone());
    let daemon = start(config).await.unwrap();
    call(
        &daemon,
        "import_provider_session",
        json!({"provider": "spotify", "cookieHeader": COOKIE}),
    )
    .await
    .unwrap();
    let listed = call(
        &daemon,
        "list_remote_playlists",
        json!({"provider": "spotify"}),
    )
    .await
    .unwrap();
    assert!(listed.to_string().contains("Concertos"), "{listed}");
    assert!(!listed.to_string().contains("sp_dc"));
    daemon.shutdown().await;
}

const YT_COOKIE: &str =
    "SAPISID=abcdefghijklmnop; __Secure-3PAPISID=abcdefghijklmnop; SID=abcdefghijklmnop";
const CHANNEL: &str = "UCabcdefghijklmnopqrstuv";
const PAGE_CONTEXT: &str =
    r#"{"visitorData":"CgtvisitorDATA","dataSyncId":null,"authUser":"0","loggedIn":true}"#;

/// YouTube answers: the Music page, the account switcher, and the handle resolution.
struct Youtube;

#[async_trait::async_trait]
impl Http for Youtube {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        let ok = |body: String| {
            Ok(HttpResponse {
                status: 200,
                body: body.into_bytes(),
            })
        };
        if request.url == "https://music.youtube.com/" {
            let config = json!({
                "INNERTUBE_CLIENT_NAME": "WEB_REMIX", "INNERTUBE_CLIENT_VERSION": "1.20260701.01.00",
                "INNERTUBE_API_KEY": "AIzaSyEXAMPLEexampleEXAMPLE", "VISITOR_DATA": "CgtvisitorDATA",
                "SESSION_INDEX": 0, "HL": "en", "GL": "US", "LOGGED_IN": true
            });
            return ok(format!(
                "<html><script>ytcfg.set({config});</script></html>"
            ));
        }
        if request.url.contains("account/accounts_list") {
            let item = json!({"accountItem": {"isSelected": true, "accountName": {"simpleText": "Name"}, "channelHandle": {"runs": [{"text": "@somebody"}]}}});
            return ok(
                json!({"a": {"accountItemSectionRenderer": {"contents": [item]}}}).to_string(),
            );
        }
        if request.url.contains("navigation/resolve_url") {
            return ok(json!({"endpoint": {"browseEndpoint": {"browseId": CHANNEL}}}).to_string());
        }
        Err(format!("unexpected request {}", request.url))
    }
}

/// The desktop verifies with `HttpVerifier` directly and reports `identity_json`; the daemon
/// reaches the same verifier through the `import_provider_session` tool. Over the same recorded
/// answers both must name the same accounts.
#[tokio::test(flavor = "multi_thread")]
async fn desktop_and_daemon_paths_agree_on_the_same_recorded_answers() {
    use burrata_provider_session::keeper::Verifier;
    use burrata_provider_session::traits::Provider;
    use burrata_provider_session::verifier::HttpVerifier;
    use burrata_provider_session::SecretString;

    let spotify: Arc<dyn Http> = Arc::new(Spotify {
        token_status: Mutex::new(200),
        calls: Mutex::new(Vec::new()),
    });
    let youtube: Arc<dyn Http> = Arc::new(Youtube);

    // Desktop path.
    let desktop_spotify = HttpVerifier::new(spotify.clone(), Arc::new(|| 1_800_000_000_000))
        .verify(Provider::Spotify, &SecretString(COOKIE.into()))
        .await
        .unwrap()
        .identity_json();
    let session = json!({
        "origin": "https://music.youtube.com", "cookieHeader": YT_COOKIE, "accountId": "@pending",
        "displayName": "YouTube account", "clientName": "WEB", "clientVersion": "0.0", "apiKey": "",
        "visitorData": "CgtvisitorDATA", "authUser": "0", "pageContextCaptured": true, "hl": "en", "gl": "US"
    });
    let desktop_youtube = HttpVerifier::new(youtube.clone(), Arc::new(|| 1_800_000_000_000))
        .verify(Provider::Youtube, &SecretString(session.to_string()))
        .await
        .unwrap()
        .identity_json();
    assert!(
        !desktop_youtube.to_string().contains("SAPISID"),
        "the identity never carries the cookie"
    );

    // Daemon path, same answers.
    for (http, provider, cookie, context) in [
        (spotify, "spotify", COOKIE, None),
        (youtube, "youtube", YT_COOKIE, Some(PAGE_CONTEXT)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().to_path_buf());
        config.use_memory_credentials();
        config.start_playback = false;
        config.remote_manage = true;
        config.provider_http = Some(http);
        let daemon = start(config).await.unwrap();
        let mut args = json!({"provider": provider, "cookieHeader": cookie});
        if let Some(context) = context {
            args["pageContext"] = json!(context);
        }
        let status = call(&daemon, "import_provider_session", args)
            .await
            .unwrap();
        let (key, desktop) = if provider == "spotify" {
            ("spotifyAccountId", &desktop_spotify)
        } else {
            ("youtubeAccountId", &desktop_youtube)
        };
        assert_eq!(status[key], desktop["accountId"], "{provider}");
        daemon.shutdown().await;
    }
    assert_eq!(desktop_youtube["clientName"], "WEB_REMIX");
}
