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
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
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
