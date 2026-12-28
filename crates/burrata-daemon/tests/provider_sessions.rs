//! Headless Spotify and YouTube sign-in: a captured browser session is verified with the
//! provider (recorded answers, no network), kept, reported without its secrets, and a refused
//! session changes nothing.
#![cfg(not(windows))]
use burrata_daemon::{start, web::Role, DaemonConfig};
use burrata_provider_session::http::{Http, HttpRequest, HttpResponse};
use burrata_provider_session::traits::{
    CancelToken, CapturedLogin, LoginError, LoginSurface, Provider,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "fixtures/spotify_session_http.rs"]
mod spotify_session_http;
use spotify_session_http::{Spotify, COOKIE};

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

    // The search page of this host reaches the same account: offered and really asked.
    let offered = call(&daemon, "list_search_sources", json!({}))
        .await
        .unwrap();
    assert!(offered.to_string().contains("\"spotify\""), "{offered}");
    let before = http.calls.lock().unwrap().len();
    let search = json!({"query": "Concertos", "sourceIds": ["spotify"], "kinds": ["playlist"]});
    if let Err(error) = call(&daemon, "search_source", search).await {
        assert!(!error.contains("searchable catalog"), "{error}");
        assert!(!error.contains("not connected"), "{error}");
    }
    assert!(
        http.calls.lock().unwrap().len() > before,
        "Spotify was not asked"
    );
    daemon.shutdown().await;
}

/// Matching evidence for a Spotify song asks the signed-in account, but only for the owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_spotify_song_is_looked_up_with_the_hosts_account_only_for_the_owner() {
    use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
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
    let track = burrata_core::models::Track {
        id: "spotify:4uLU6hMCjMI75M1A2tKUQC".into(),
        provider: "spotify".into(),
        provider_id: "4uLU6hMCjMI75M1A2tKUQC".into(),
        title: "Fixture".into(),
        artist: "Fixture Artist".into(),
        ..Default::default()
    };
    let asked = || http.calls.lock().unwrap().len();
    let acquisition = daemon.service.ctx.acquisition.clone();

    let before = asked();
    // In the call itself.
    let guest = GUEST_CALLER.scope(
        GuestSearchScope::default(),
        acquisition.refresh_playback_catalog_track(&track, None),
    );
    assert!(guest.await.unwrap().is_none());
    // In work the call started: the mark is gone there, the handle it was given is not.
    let ctx = daemon.service.ctx.without_host_accounts();
    let wanted = track.clone();
    let spawned = tokio::spawn(async move {
        let acquisition = ctx.acquisition.as_ref().clone();
        acquisition
            .refresh_playback_catalog_track(&wanted, None)
            .await
    });
    assert!(spawned.await.unwrap().unwrap().is_none());
    assert_eq!(asked(), before, "a guest reached the host's account");

    let _ = acquisition
        .refresh_playback_catalog_track(&track, None)
        .await;
    assert!(asked() > before, "the owner's lookup never asked Spotify");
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
                retry_after: None,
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

struct Window;

#[async_trait::async_trait]
impl LoginSurface for Window {
    fn available(&self, _provider: Provider) -> bool {
        true
    }
    async fn sign_in(
        &self,
        _provider: Provider,
        _cancel: CancelToken,
    ) -> Result<CapturedLogin, LoginError> {
        Err(LoginError::Cancelled)
    }
    async fn close(&self, _provider: Provider) {}
}

const LOGIN: &str = "start_managed_provider_login";

async fn host(
    window: bool,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    burrata_daemon::RunningDaemon,
) {
    let dir = tempfile::tempdir().unwrap();
    let ui = tempfile::tempdir().unwrap();
    std::fs::write(ui.path().join("index.html"), "<!doctype html>").unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    config.web_ui = Some(ui.path().to_path_buf());
    if window {
        config.login_surface = Some(Arc::new(Window));
    }
    (dir, ui, start(config).await.unwrap())
}

/// A web cookie session of `role`, as `burrata_session=...`.
async fn session(daemon: &burrata_daemon::RunningDaemon, role: Role) -> String {
    let (code, _) = daemon
        .web
        .invites
        .issue(role, Duration::from_secs(60), false);
    let base = format!("http://{}", daemon.addr);
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base.clone())
        .json(&json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    cookie.split(';').next().unwrap().to_owned()
}

fn names_login(tools: &Value) -> bool {
    let tools = tools.as_array().expect("a tool list");
    assert!(!tools.is_empty());
    tools.iter().any(|tool| tool["name"] == LOGIN)
}

/// Whether `/v1/tools`, `/v1/commands` and (with a cookie) `get_capabilities` offer the sign-in
/// window; all of them must agree.
async fn offered(daemon: &burrata_daemon::RunningDaemon, cookie: Option<&str>) -> bool {
    let base = format!("http://{}", daemon.addr);
    let client = reqwest::Client::new();
    let mut answers = Vec::new();
    for path in ["/v1/tools", "/v1/commands"] {
        let request = client.get(format!("{base}{path}"));
        let request = match cookie {
            Some(cookie) => request.header("cookie", cookie),
            None => request.bearer_auth(&daemon.tokens.full),
        };
        let body: Value = request.send().await.unwrap().json().await.unwrap();
        answers.push(names_login(&body["tools"]));
    }
    let request = client.post(format!("{base}/v1/call"));
    let request = match cookie {
        Some(cookie) => request
            .header("cookie", cookie)
            .header("x-burrata-request", "1")
            .header("origin", base.clone()),
        None => request.bearer_auth(&daemon.tokens.full),
    };
    let body: Value = request
        .json(&json!({"name": "get_capabilities", "arguments": {}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // A guest may be refused the call altogether, which offers nothing.
    let tools = &body["structuredContent"]["result"]["tools"];
    if tools.is_array() {
        answers.push(names_login(tools));
    }
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
    answers[0]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_with_a_login_window_offers_it_to_its_own_credential_only() {
    let (_dir, _ui, daemon) = host(true).await;
    assert!(offered(&daemon, None).await);
    let embedded = session(&daemon, Role::Embedded).await;
    assert!(offered(&daemon, Some(&embedded)).await);
    for role in [Role::Owner, Role::Guest] {
        let other = session(&daemon, role).await;
        assert!(!offered(&daemon, Some(&other)).await);
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_a_login_window_does_not_offer_it() {
    let (_dir, _ui, daemon) = host(false).await;
    assert!(!offered(&daemon, None).await);
    let embedded = session(&daemon, Role::Embedded).await;
    assert!(!offered(&daemon, Some(&embedded)).await);
    daemon.shutdown().await;
}

/// Calls the sign-in command with a cookie, or with the local token; returns the response body.
async fn sign_in(daemon: &burrata_daemon::RunningDaemon, cookie: Option<&str>) -> Value {
    let base = format!("http://{}", daemon.addr);
    let request = reqwest::Client::new().post(format!("{base}/v1/call"));
    let request = match cookie {
        Some(cookie) => request
            .header("cookie", cookie)
            .header("x-burrata-request", "1")
            .header("origin", base.clone()),
        None => request.bearer_auth(&daemon.tokens.full),
    };
    request
        .json(&json!({"name": LOGIN, "arguments": {"provider": "spotify"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_host_itself_can_open_its_login_window() {
    let (_dir, _ui, daemon) = host(true).await;
    for role in [Role::Owner, Role::Guest] {
        let other = session(&daemon, role).await;
        let body = sign_in(&daemon, Some(&other)).await;
        assert!(
            body.to_string()
                .contains("never available to remote clients"),
            "{body}"
        );
    }
    let embedded = session(&daemon, Role::Embedded).await;
    for cookie in [None, Some(embedded.as_str())] {
        let body = sign_in(&daemon, cookie).await;
        assert!(
            !body
                .to_string()
                .contains("never available to remote clients"),
            "{body}"
        );
        assert!(body["structuredContent"]["result"].is_object(), "{body}");
    }
    daemon.shutdown().await;
}
