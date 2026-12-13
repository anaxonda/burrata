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
