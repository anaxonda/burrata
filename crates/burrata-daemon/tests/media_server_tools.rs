//! The Jellyfin/Subsonic tools through a fake `ServerLibraryHost`: status, connect, disconnect,
//! preferences, artwork and browse reach the host with the right arguments, and the sign-in
//! password never appears in an error, the audit rows or the recorded calls' text.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use burrata_service::{BoxFuture, ServerLibraryHost};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "pa55-w0rd-must-not-leak";

#[derive(Default)]
struct Fake(Mutex<Vec<String>>);

impl Fake {
    fn note(&self, line: String) {
        self.0.lock().unwrap().push(line);
    }
}

impl ServerLibraryHost for Fake {
    fn browse(
        &self,
        provider: &str,
        query: &str,
        offset: usize,
        limit: usize,
        _scope: Option<Value>,
    ) -> Result<Value, String> {
        self.note(format!("browse {provider} {query} {offset} {limit}"));
        Ok(json!({"tracks": [], "total": 0, "snapshotId": null}))
    }
    fn refresh<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        self.note(format!("refresh {provider}"));
        Box::pin(async { Ok(json!({"trackCount": 7})) })
    }
    fn status<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        self.note(format!("status {provider}"));
        Box::pin(async { Ok(json!({"endpoint": "https://media.example", "trackCount": 3})) })
    }
    fn connect<'a>(
        &'a self,
        provider: &'a str,
        endpoint: &'a str,
        username: &'a str,
        password: String,
    ) -> BoxFuture<'a, Result<Value, String>> {
        self.note(format!("connect {provider} {endpoint} {username}"));
        Box::pin(async move {
            if username == "bad" {
                // A server error that echoes the credentials back, as some proxies do.
                return Err(format!("401 for {username}:{password}"));
            }
            assert_eq!(password, PASSWORD);
            Ok(json!({"endpoint": endpoint, "username": username, "trackCount": 0}))
        })
    }
    fn disconnect<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        self.note(format!("disconnect {provider}"));
        Box::pin(async { Ok(json!({"trackCount": 0})) })
    }
    fn preferences<'a>(
        &'a self,
        provider: &'a str,
        visible: bool,
        allow_fallback: bool,
    ) -> BoxFuture<'a, Result<Value, String>> {
        self.note(format!("preferences {provider} {visible} {allow_fallback}"));
        Box::pin(async move { Ok(json!({"visible": visible, "allowFallback": allow_fallback})) })
    }
    fn track_artwork<'a>(
        &'a self,
        provider: &'a str,
        track_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        self.note(format!("artwork {provider} {track_id}"));
        Box::pin(async { Ok(Some("data:image/png;base64,AAAA".to_owned())) })
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    daemon: burrata_daemon::RunningDaemon,
    fake: Arc<Fake>,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake::default());
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = false;
        config.server_library = Some(fake.clone());
        let daemon = start(config).await.unwrap();
        daemon
            .service
            .ctx
            .store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        let base = format!("http://{}", daemon.addr);
        Self {
            _dir: dir,
            daemon,
            fake,
            client: reqwest::Client::new(),
            base,
        }
    }

    /// The whole call body: `Ok(result)` or `Err(error object)`.
    async fn call(&self, token: &str, name: &str, arguments: Value) -> Result<Value, Value> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&json!({"name": name, "arguments": arguments}))
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            Err(body["structuredContent"]["error"].clone())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }

    async fn full(&self, name: &str, arguments: Value) -> Result<Value, Value> {
        let token = self.daemon.tokens.full.clone();
        self.call(&token, name, arguments).await
    }
}

#[tokio::test]
async fn the_connection_tools_reach_the_host_for_both_servers() {
    let h = Harness::start().await;
    for provider in ["jellyfin", "subsonic"] {
        let status = h
            .full(&format!("get_{provider}_status"), json!({}))
            .await
            .unwrap();
        assert_eq!(status["trackCount"], 3);
        let connected = h
            .full(
                &format!("connect_{provider}"),
                json!({"endpoint": "https://media.example", "username": "me", "password": PASSWORD}),
            )
            .await
            .unwrap();
        assert_eq!(connected["username"], "me");
        let prefs = h
            .full(
                &format!("set_{provider}_preferences"),
                json!({"visible": true, "allowFallback": false}),
            )
            .await
            .unwrap();
        assert_eq!(prefs["visible"], true);
        // allowFallback is optional: left out, the current choice (here: off) stays.
        h.full(
            &format!("set_{provider}_preferences"),
            json!({"visible": false}),
        )
        .await
        .unwrap();
        let art = h
            .full(
                &format!("get_{provider}_track_artwork"),
                json!({"trackId": format!("{provider}:a.b")}),
            )
            .await
            .unwrap();
        assert_eq!(art["artwork"], "data:image/png;base64,AAAA");
        h.full(
            &format!("browse_{provider}"),
            json!({"query": "abba", "offset": 5, "limit": 10}),
        )
        .await
        .unwrap();
        h.full(&format!("refresh_{provider}"), json!({}))
            .await
            .unwrap();
        h.full(&format!("disconnect_{provider}"), json!({}))
            .await
            .unwrap();
    }
    let seen = h.fake.0.lock().unwrap().clone();
    for provider in ["jellyfin", "subsonic"] {
        for line in [
            format!("status {provider}"),
            format!("connect {provider} https://media.example me"),
            format!("preferences {provider} true false"),
            format!("preferences {provider} false false"),
            format!("artwork {provider} {provider}:a.b"),
            format!("browse {provider} abba 5 10"),
            format!("refresh {provider}"),
            format!("disconnect {provider}"),
        ] {
            assert!(seen.contains(&line), "host never saw {line:?}: {seen:?}");
        }
    }
}

#[tokio::test]
async fn a_failed_sign_in_never_echoes_the_password() {
    let h = Harness::start().await;
    let args =
        json!({"endpoint": "https://media.example", "username": "bad", "password": PASSWORD});
    for tool in ["connect_jellyfin", "connect_subsonic"] {
        let error = h.full(tool, args.clone()).await.unwrap_err();
        let text = error.to_string();
        assert!(
            !text.contains(PASSWORD),
            "error text leaked the password: {text}"
        );
        assert!(text.contains("[redacted]"), "{text}");
    }
    // The audit rows (and every other record the daemon keeps of calls) hold no arguments.
    let audit = h
        .full("get_automation_audit", json!({}))
        .await
        .unwrap()
        .to_string();
    assert!(audit.contains("connect_jellyfin"));
    assert!(!audit.contains(PASSWORD), "audit leaked the password");
    let remote = serde_json::to_string(&h.daemon.service.remote_audit.latest(100)).unwrap();
    assert!(!remote.contains(PASSWORD));
}

#[tokio::test]
async fn a_read_only_token_may_read_status_but_not_sign_in() {
    let h = Harness::start().await;
    let token = h.daemon.tokens.read_only.clone();
    assert!(h
        .call(&token, "get_jellyfin_status", json!({}))
        .await
        .is_ok());
    let denied = h
        .call(
            &token,
            "connect_jellyfin",
            json!({"endpoint": "https://media.example", "username": "me", "password": PASSWORD}),
        )
        .await
        .unwrap_err();
    assert!(!denied.to_string().contains(PASSWORD));
    assert!(!h
        .fake
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.starts_with("connect")));
}

/// A daemon with no injected host owns the media-server sessions itself: the tools answer
/// (not connected) instead of "unavailable on this host".
#[tokio::test]
async fn the_daemon_owns_media_server_sessions_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let base = format!("http://{}", daemon.addr);
    let client = reqwest::Client::new();
    for (tool, arguments) in [
        ("get_jellyfin_status", json!({})),
        ("get_subsonic_status", json!({})),
        (
            "browse_jellyfin",
            json!({"query": "", "offset": 0, "limit": 10}),
        ),
        ("browse_subsonic", json!({})),
    ] {
        let body: Value = client
            .post(format!("{base}/v1/call"))
            .bearer_auth(&daemon.tokens.full)
            .json(&json!({"name": tool, "arguments": arguments}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_ne!(body["isError"], json!(true), "{tool}: {body}");
    }
    daemon.shutdown().await;
}

mod relay {
    use super::*;
    use axum::{
        extract::{Path as AxumPath, Query},
        http::{header, HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::{collections::HashMap, time::Duration};

    const USER_ID: &str = "11111111111111111111111111111111";
    const SONG_ID: &str = "22222222222222222222222222222222";
    const SERVER_ID: &str = "55555555555555555555555555555555";
    /// Five seconds of 8 kHz mono silence as a WAV file the engine can decode.
    fn silent_wav() -> Vec<u8> {
        let (rate, seconds) = (8_000u32, 5u32);
        let data_len = rate * seconds * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        bytes
    }

    fn song() -> Value {
        json!({
            "Id": SONG_ID, "Type": "Audio", "MediaType": "Audio", "Name": "Fixture track",
            "Album": "Fixture album", "AlbumArtist": "Fixture artist",
            "AlbumId": "33333333333333333333333333333333",
            "Artists": ["Fixture artist"],
            "ArtistItems": [{"Id": "44444444444444444444444444444444", "Name": "Fixture artist"}],
            "RunTimeTicks": 50000000_u64, "IndexNumber": 2, "ParentIndexNumber": 1
        })
    }

    /// A minimal Jellyfin: sign-in, a one-song catalog and a range-capable stream.
    fn jellyfin() -> Router {
        Router::new()
            .route(
                "/Users/AuthenticateByName",
                post(|| async {
                    Json(json!({"User":{"Id":USER_ID},"ServerId":SERVER_ID,"AccessToken":"tok"}))
                }),
            )
            .route(
                "/Items",
                get(|Query(query): Query<HashMap<String, String>>| async move {
                    let items = if query["startIndex"] == "0" {
                        vec![song()]
                    } else {
                        vec![]
                    };
                    Json(json!({"Items": items, "TotalRecordCount": 1}))
                }),
            )
            .route(
                "/Items/{id}",
                get(|AxumPath(id): AxumPath<String>| async move {
                    if id == SONG_ID {
                        Json(song()).into_response()
                    } else {
                        StatusCode::NOT_FOUND.into_response()
                    }
                }),
            )
            .route(
                "/Audio/{id}/stream",
                get(|headers: HeaderMap| async move {
                    let audio = silent_wav();
                    let audio = audio.as_slice();
                    let requested = headers.get(header::RANGE).is_some();
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.strip_prefix("bytes="))
                        .and_then(|v| v.split_once('-'))
                        .and_then(|(a, b)| {
                            // `bytes=N-` runs to the end of the file.
                            Some((
                                a.parse::<usize>().ok()?,
                                b.parse::<usize>().unwrap_or(usize::MAX),
                            ))
                        })
                        .unwrap_or((0, audio.len() - 1));
                    let (start, end) = (range.0, range.1.min(audio.len() - 1));
                    let mut out = HeaderMap::new();
                    out.insert(header::CONTENT_TYPE, "audio/wav".parse().unwrap());
                    out.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
                    // A request without a Range header is answered whole, with a 200 and no
                    // Content-Range.
                    let status = if requested {
                        out.insert(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{}", audio.len())
                                .parse()
                                .unwrap(),
                        );
                        StatusCode::PARTIAL_CONTENT
                    } else {
                        StatusCode::OK
                    };
                    (status, out, audio[start..=end].to_vec())
                }),
            )
    }

    /// Sign in to a mock Jellyfin through the daemon's own tools, resolve a never-saved
    /// `jellyfin:` id through the daemon's registered session, read its audio back through
    /// the daemon's loopback relay with a range, and hand it to the engine.
    #[tokio::test]
    async fn a_jellyfin_track_plays_through_the_daemon_relay() {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap());
        let mock = tokio::spawn(async move { axum::serve(upstream, jellyfin()).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = true;
        let daemon = start(config).await.unwrap();
        daemon
            .service
            .ctx
            .store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        let base = format!("http://{}", daemon.addr);
        let client = reqwest::Client::new();
        let call = |name: &str, arguments: Value| {
            let (client, base, token) = (client.clone(), base.clone(), daemon.tokens.full.clone());
            let name = name.to_owned();
            async move {
                let body: Value = client
                    .post(format!("{base}/v1/call"))
                    .bearer_auth(token)
                    .json(&json!({"name": name, "arguments": arguments}))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                assert_ne!(body["isError"], json!(true), "{name}: {body}");
                body["structuredContent"]["result"].clone()
            }
        };

        let status = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "username": "me", "password": PASSWORD}),
        )
        .await;
        // A first sign-in asks the caller to read the catalog next.
        assert_eq!(status["refreshAfterLogin"], true, "{status}");
        let refreshed = call("refresh_jellyfin", json!({})).await;
        assert_eq!(refreshed["trackCount"], 1, "{refreshed}");
        let page = call(
            "browse_jellyfin",
            json!({"query": "", "offset": 0, "limit": 10}),
        )
        .await;
        let track: burrata_core::models::Track =
            serde_json::from_value(page["tracks"][0].clone()).unwrap();
        assert!(track.id.starts_with("jellyfin:"));

        // The session the playback resolver finds is the daemon's, and its relay is the daemon's
        // own loopback listener.
        let service = burrata_service::media_server::media_server_service(
            &daemon.service.ctx.acquisition,
            "jellyfin",
        )
        .expect("the daemon registers its Jellyfin session");
        let resolved = service
            .resolve(&track, &burrata_core::models::Settings::default())
            .await
            .unwrap();
        let input = resolved.source.input.clone();
        assert!(
            input.starts_with(&format!("{base}/jellyfin-audio/")),
            "the engine reads through the daemon relay, not the server: {input}"
        );
        assert!(!input.contains(&endpoint) && !input.contains("tok"));
        let bytes = client
            .get(&input)
            .header("Range", "bytes=3-5")
            .send()
            .await
            .unwrap();
        assert_eq!(bytes.status(), 206);
        assert_eq!(bytes.bytes().await.unwrap().as_ref(), &silent_wav()[3..=5]);

        // Playing the id (never saved or browsed into the library) makes sound through the
        // engine and the position advances. Hosts with no audio output device (CI runners)
        // stop here, as the other playback tests do.
        if burrata_engine::native_output::output_device_available() {
            call("play_tracks", json!({"trackIds": [track.id.clone()]})).await;
            let mut position = 0.0;
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let state = call("playback_state", json!({})).await;
                assert!(state.to_string().contains(&track.id), "{state}");
                assert!(!state.to_string().contains(PASSWORD));
                position = state["position"].as_f64().unwrap_or(0.0);
                if position >= 1.0 {
                    break;
                }
            }
            assert!(position >= 1.0, "playback never advanced: {position}");
        }
        daemon.shutdown().await;
        mock.abort();
    }

    const SERVER_KEY: &str = "0123456789abcdef0123456789abcdef";

    /// A Jellyfin that only answers a request carrying its API key, with two users.
    fn keyed_jellyfin() -> Router {
        fn keyed(headers: &HeaderMap) -> bool {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains(&format!("Token=\"{SERVER_KEY}\"")))
        }
        Router::new()
            .route(
                "/Users",
                get(|headers: HeaderMap| async move {
                    if !keyed(&headers) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    Json(json!([
                        {"Id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "Name": "kid", "Policy": {"IsAdministrator": false}},
                        {"Id": USER_ID, "Name": "boss", "Policy": {"IsAdministrator": true}},
                    ]))
                    .into_response()
                }),
            )
            .route(
                "/System/Info/Public",
                get(|| async { Json(json!({"Id": SERVER_ID})) }),
            )
            .route(
                "/Items",
                get(
                    |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
                        if !keyed(&headers) {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        // The library of the user the connection chose.
                        let items = if query["startIndex"] == "0" && query["userId"] == USER_ID {
                            vec![song()]
                        } else {
                            vec![]
                        };
                        Json(json!({"Items": items, "TotalRecordCount": items.len()}))
                            .into_response()
                    },
                ),
            )
    }

    /// The server holds a Jellyfin API key: connect_jellyfin with useConfiguredApiKey reads the
    /// library as the first administrator, names that user, never exposes the key, and the status
    /// says a key is available before it is used.
    #[tokio::test]
    async fn a_jellyfin_library_connects_with_the_servers_own_api_key() {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap());
        let mock =
            tokio::spawn(async move { axum::serve(upstream, keyed_jellyfin()).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = false;
        let daemon = start(config).await.unwrap();
        daemon
            .service
            .ctx
            .store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        let base = format!("http://{}", daemon.addr);
        let client = reqwest::Client::new();
        let call = |name: &str, arguments: Value| {
            let (client, base, token) = (client.clone(), base.clone(), daemon.tokens.full.clone());
            let name = name.to_owned();
            async move {
                client
                    .post(format!("{base}/v1/call"))
                    .bearer_auth(token)
                    .json(&json!({"name": name, "arguments": arguments}))
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };

        // No key saved yet: the status says so, and the key path is refused.
        let body = call("get_jellyfin_status", json!({})).await;
        assert_eq!(
            body["structuredContent"]["result"]["serverKeyAvailable"], false,
            "{body}"
        );
        let refused = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "useConfiguredApiKey": true}),
        )
        .await;
        assert_eq!(refused["isError"], true, "{refused}");

        // Save the connector's key, as `--secrets-file` or the Connections page does.
        daemon
            .service
            .ctx
            .connections
            .set_credential("jellyfin_notify", SERVER_KEY, true)
            .unwrap();
        let body = call("get_jellyfin_status", json!({})).await;
        assert_eq!(
            body["structuredContent"]["result"]["serverKeyAvailable"], true,
            "{body}"
        );
        assert!(!body.to_string().contains(SERVER_KEY));

        // A password sent together with the key flag is refused.
        let mixed = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "useConfiguredApiKey": true, "username": "me", "password": PASSWORD}),
        )
        .await;
        assert_eq!(mixed["isError"], true, "{mixed}");

        let connected = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "useConfiguredApiKey": true}),
        )
        .await;
        assert_ne!(connected["isError"], json!(true), "{connected}");
        let status = &connected["structuredContent"]["result"];
        assert_eq!(
            status["username"], "boss",
            "the first administrator is the default: {status}"
        );
        assert_eq!(status["usesServerKey"], true);
        assert_eq!(status["endpoint"], endpoint);
        let refreshed = call("refresh_jellyfin", json!({})).await;
        assert_eq!(
            refreshed["structuredContent"]["result"]["trackCount"], 1,
            "{refreshed}"
        );
        assert!(!refreshed.to_string().contains(SERVER_KEY));

        // The named user is honoured: "kid" has no library on the fake server.
        let kid = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "useConfiguredApiKey": true, "user": "kid"}),
        )
        .await;
        assert_eq!(
            kid["structuredContent"]["result"]["username"], "kid",
            "{kid}"
        );
        let missing = call(
            "connect_jellyfin",
            json!({"endpoint": endpoint, "useConfiguredApiKey": true, "user": "nobody"}),
        )
        .await;
        assert_eq!(missing["isError"], true, "{missing}");
        assert!(!missing.to_string().contains(SERVER_KEY));
        daemon.shutdown().await;
        mock.abort();
    }
}
