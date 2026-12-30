//! Slice 5 of the API gap audit (item 69): YouTube support (the managed
//! yt-dlp) on the headless daemon. Nothing here reaches the network: checks
//! and updates are only exercised through their dry-run and refusal paths.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};
use std::path::Path;

const READ_TOOLS: &[&str] = &[
    "get_youtube_support_status",
    "check_youtube_support_update",
    "diagnose_youtube_support",
];
const MANAGE_TOOLS: &[&str] = &[
    "update_youtube_support",
    "rollback_youtube_support",
    "set_youtube_support_auto_update",
];

struct Harness {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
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
        Self {
            dir,
            daemon,
            client: reqwest::Client::new(),
            base,
        }
    }

    fn store(&self) -> &burrata_store::storage::Store {
        &self.daemon.service.ctx.store
    }

    async fn call_body(&self, token: &str, body: Value) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            Err(body["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap()
                .to_owned())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }

    async fn full(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn read_only(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.read_only.clone();
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn dry(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(
            &token,
            json!({"name":name,"arguments":arguments,"dryRun":true}),
        )
        .await
    }
}

fn no_paths(value: &Value, harness: &Harness) {
    let text = value.to_string();
    let root = harness.dir.path().to_string_lossy().into_owned();
    assert!(!text.contains(&root), "host path leaked: {text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_is_listed_tiered_and_supported_on_the_daemon() {
    let h = Harness::start().await;
    let listing: Value = h
        .client
        .get(format!("{}/v1/tools", h.base))
        .bearer_auth(&h.daemon.tokens.full)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listing["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in READ_TOOLS.iter().chain(MANAGE_TOOLS) {
        assert!(names.contains(tool), "{tool} is not listed");
    }
    // The status answers on the daemon (it used to be UNSUPPORTED) for both tokens.
    for token in ["full", "read"] {
        let result = if token == "full" {
            h.full("get_youtube_support_status", json!({})).await
        } else {
            h.read_only("get_youtube_support_status", json!({})).await
        }
        .unwrap();
        assert!(result["activeSource"].is_string(), "{result}");
        assert!(result["autoUpdate"].is_boolean());
        no_paths(&result, &h);
    }
    for tool in MANAGE_TOOLS {
        assert_eq!(
            h.read_only(tool, json!({})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":false}),
        )
        .unwrap();
    for tool in MANAGE_TOOLS {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_update_setting_dry_run_and_persistence() {
    let h = Harness::start().await;
    let before = h
        .full("get_youtube_support_status", json!({}))
        .await
        .unwrap();
    let current = before["autoUpdate"].as_bool().unwrap();
    let flipped = !current;

    let dry = h
        .dry(
            "set_youtube_support_auto_update",
            json!({"enabled":flipped}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["from"], current);
    assert_eq!(dry["planned"]["to"], flipped);
    assert_eq!(
        h.full("get_youtube_support_status", json!({}))
            .await
            .unwrap()["autoUpdate"],
        current,
        "dry run changes nothing"
    );
    assert_eq!(
        h.full("set_youtube_support_auto_update", json!({}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let changed = h
        .full(
            "set_youtube_support_auto_update",
            json!({"enabled":flipped}),
        )
        .await
        .unwrap();
    assert_eq!(changed["autoUpdate"], flipped);
    no_paths(&changed, &h);
    assert_eq!(
        h.full("get_youtube_support_status", json!({}))
            .await
            .unwrap()["autoUpdate"],
        flipped
    );
    // Idempotent: the same call again is harmless.
    let again = h
        .full(
            "set_youtube_support_auto_update",
            json!({"enabled":flipped}),
        )
        .await
        .unwrap();
    assert_eq!(again["autoUpdate"], flipped);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_update_and_diagnose_guards() {
    let h = Harness::start().await;
    // Nothing managed is installed in a fresh data directory.
    let dry = h.dry("rollback_youtube_support", json!({})).await;
    assert_eq!(dry.unwrap_err(), "OPERATION_FAILED");
    assert_eq!(
        h.full("rollback_youtube_support", json!({}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED"
    );

    // Argument validation and the external-yt-dlp guard do not need the network.
    assert_eq!(
        h.full("check_youtube_support_update", json!({"channel":"beta"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.dry("update_youtube_support", json!({"channel":"beta"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    // A bad URL is diagnosed without any request.
    let diagnosis = h
        .read_only(
            "diagnose_youtube_support",
            json!({"url":"https://example.test/not-youtube"}),
        )
        .await
        .unwrap();
    assert_eq!(diagnosis["ok"], false);
    assert_eq!(diagnosis["category"], "invalidUrl");
    no_paths(&diagnosis, &h);

    // Active downloads block changes to the installed yt-dlp.
    let job = burrata_core::models::DownloadJob {
        flexible_matching: Default::default(),
        disposition: Default::default(),
        id: "job-1".into(),
        track: burrata_core::models::Track {
            id: "local:job".into(),
            provider: "local".into(),
            provider_id: "job".into(),
            source_url: "https://example.test/job".into(),
            title: "Job".into(),
            artist: "Artist".into(),
            ..Default::default()
        },
        candidate: Default::default(),
        state: "downloading".into(),
        progress: 0.1,
        error: None,
        output_path: None,
        created_at: String::new(),
        output_profile: "source".into(),
        format_id: None,
        chapter_ids: None,
        soulseek: None,
        download_layout: Default::default(),
        playlist_context: None,
    };
    h.store().save_job(&job).unwrap();
    for tool in ["rollback_youtube_support", "update_youtube_support"] {
        let message = h.full(tool, json!({})).await.unwrap_err();
        assert_eq!(message, "OPERATION_FAILED", "{tool}");
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn burrata_update_preference_controls_status_and_manual_checks() {
    let h = Harness::start().await;
    let disable = json!({"action":"disable"});
    assert!(h
        .read_only("burrata_update", disable.clone())
        .await
        .is_err());
    assert_eq!(
        h.dry("burrata_update", disable.clone()).await.unwrap()["dryRun"],
        true
    );
    assert_eq!(
        h.full("get_app_status", json!({})).await.unwrap()["burrataUpdate"]["enabled"],
        true
    );
    h.full("burrata_update", disable).await.unwrap();
    let off = json!({"enabled":false,"tag":null,"version":null});
    // Exercise the real manual path without allowing a GitHub request.
    let path = h
        .store()
        .data_directory()
        .unwrap()
        .join("burrata-update.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["manual"] = json!(chrono::Utc::now().timestamp_millis());
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert_eq!(
        h.full("burrata_update", json!({"action":"check"}))
            .await
            .unwrap_err(),
        "RATE_LIMITED"
    );
    let mut status = h
        .full("get_app_status", json!({"detail":"summary"}))
        .await
        .unwrap()["burrataUpdate"]
        .clone();
    let wait = status
        .as_object_mut()
        .unwrap()
        .remove("retryAfterMs")
        .unwrap();
    assert!((1..=60_000).contains(&wait.as_i64().unwrap()));
    assert_eq!(status, off);
    h.daemon.shutdown().await;
}
