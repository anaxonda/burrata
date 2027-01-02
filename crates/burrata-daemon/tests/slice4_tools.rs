//! Slice 4 of the API gap audit (item 69): backups on the headless daemon.
//! Backups are written to a temp directory; no result carries a host path;
//! restore is local-only and two-step.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};
use std::path::Path;

const READ_TOOLS: &[&str] = &[
    "get_backup_job",
    "estimate_backup",
    "list_backups",
    "get_backup_schedule",
    "inspect_backup",
    "preview_backup_restore",
];
const MANAGE_TOOLS: &[&str] = &[
    "create_backup",
    "cancel_backup_job",
    "set_backup_schedule",
    "register_backup_restore_root",
    "restore_backup",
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

impl Harness {
    fn save_track(&self, id: &str, title: &str) {
        let track = Track {
            id: format!("local:{id}"),
            provider: "local".into(),
            provider_id: id.into(),
            source_url: format!("https://example.test/{id}"),
            title: title.into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
    }

    async fn finished(&self, job: &str) -> Value {
        for _ in 0..300 {
            let status = self
                .full("get_backup_job", json!({"jobId":job}))
                .await
                .unwrap();
            no_paths(&status, self);
            let state = status["job"]["state"].as_str().unwrap().to_owned();
            if !matches!(state.as_str(), "queued" | "running") {
                return status["job"].clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("backup job did not finish");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_new_tool_is_listed_and_tiered() {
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
    for (tool, args) in [
        ("get_backup_job", json!({})),
        ("estimate_backup", json!({})),
        ("list_backups", json!({})),
        ("get_backup_schedule", json!({})),
    ] {
        assert!(h.full(tool, args.clone()).await.is_ok(), "{tool}");
        assert!(h.read_only(tool, args).await.is_ok(), "{tool} (read token)");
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
async fn schedule_estimate_and_listing() {
    let h = Harness::start().await;
    let estimate = h.full("estimate_backup", json!({})).await.unwrap();
    assert!(estimate["estimatedBytes"].is_number());
    no_paths(&estimate, &h);
    assert_eq!(h.full("list_backups", json!({})).await.unwrap()["total"], 0);
    assert_eq!(
        h.full("get_backup_job", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full("get_backup_job", json!({})).await.unwrap()["job"],
        Value::Null
    );

    let destination = h.dir.path().join("scheduled");
    let args =
        json!({"enabled":true,"destination":destination,"interval":"weekly","retentionDaily":3});
    let dry = h.dry("set_backup_schedule", args.clone()).await.unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["schedule"]["interval"], "weekly");
    no_paths(&dry, &h);
    assert!(!destination.exists(), "dry run creates nothing");
    assert_eq!(
        h.full("get_backup_schedule", json!({})).await.unwrap()["enabled"],
        false
    );

    assert_eq!(
        h.full("set_backup_schedule", json!({"enabled":true}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED",
        "needs a destination"
    );
    assert_eq!(
        h.full("set_backup_schedule", json!({"interval":"hourly"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let saved = h.full("set_backup_schedule", args).await.unwrap();
    no_paths(&saved, &h);
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["destinationName"], "scheduled");
    assert_eq!(saved["retentionDaily"], 3);
    assert!(destination.is_dir());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn create_inspect_and_restore_round_trip() {
    let h = Harness::start().await;
    h.save_track("kept", "Kept Song");
    let file = h.dir.path().join("out/first.burrata-backup");

    // Dry run: estimate only, nothing written.
    let dry = h.dry("create_backup", json!({"path":file})).await.unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["fileName"], "first.burrata-backup");
    no_paths(&dry, &h);
    assert!(!file.exists());

    let created = h.full("create_backup", json!({"path":file})).await.unwrap();
    no_paths(&created, &h);
    let job = created["jobId"].as_str().unwrap().to_owned();
    let done = h.finished(&job).await;
    assert_eq!(done["state"], "complete", "{done}");
    assert!(file.is_file());
    assert_eq!(
        h.full("create_backup", json!({"path":file}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED",
        "never overwrites"
    );

    let inspected = h
        .full("inspect_backup", json!({"path":file}))
        .await
        .unwrap();
    no_paths(&inspected, &h);
    let preview_id = inspected["previewId"].as_str().unwrap().to_owned();
    let components: Vec<String> = inspected["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    for id in ["library", "history", "settings", "playback"] {
        assert!(
            components.contains(&id.to_owned()),
            "{id} in {components:?}"
        );
    }
    assert_eq!(
        h.full("inspect_backup", json!({"path":h.dir.path().join("nope")}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED"
    );

    // A track added after the backup is gone after a replace restore.
    h.save_track("later", "Later Song");
    let selection = json!({"previewId":preview_id,"mode":"replace","componentIds":["library","history","settings","playback"]});
    let summary = h
        .full("preview_backup_restore", selection.clone())
        .await
        .unwrap();
    no_paths(&summary, &h);
    assert_eq!(
        h.full(
            "preview_backup_restore",
            json!({"previewId":"nope","mode":"merge","componentIds":["library"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );

    let dry = h.dry("restore_backup", selection.clone()).await.unwrap();
    assert_eq!(dry["planned"]["restartRequired"], true);
    let token = dry["planned"]["confirmationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    no_paths(&dry, &h);
    // The real call without, or with a token of another selection, is refused.
    assert_eq!(
        h.full("restore_backup", selection.clone())
            .await
            .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    let mut other = selection.clone();
    other["mode"] = json!("merge");
    other["confirmationToken"] = json!(token);
    assert_eq!(
        h.full("restore_backup", other).await.unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    assert!(!h.daemon.restart.requested());
    assert!(h.store().get_track("local:later").unwrap().is_some());

    // A token shown for one selection and given with another is spent: preview again.
    let again = h.dry("restore_backup", selection.clone()).await.unwrap();
    let mut real = selection.clone();
    real["confirmationToken"] = again["planned"]["confirmationToken"].clone();
    let started = h.full("restore_backup", real).await.unwrap();
    assert_eq!(started["restartRequired"], true);
    let restore_job = started["jobId"].as_str().unwrap().to_owned();
    let done = h.finished(&restore_job).await;
    assert_ne!(done["state"], "failed", "{done}");
    tokio::time::timeout(std::time::Duration::from_secs(10), h.daemon.restart.wait())
        .await
        .expect("the restore asks for a restart");
    assert!(
        h.store().get_track("local:later").unwrap().is_some(),
        "not applied until the restart"
    );
    let late_backup = h.dir.path().join("out/after-staging.burrata-backup");
    assert_eq!(
        h.full("create_backup", json!({"path":late_backup}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED",
        "a pending restore prevents a new backup job"
    );
    assert!(!late_backup.exists());

    // The restart: the next start applies the staged restore. An old daemon
    // must release both DB handles, especially on Windows.
    let old_store = std::sync::Arc::downgrade(&h.daemon.service.ctx.store);
    let old_history = std::sync::Arc::downgrade(&h.daemon.service.ctx.history);
    let Harness { dir, daemon, .. } = h;
    daemon.shutdown().await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while old_store.strong_count() != 0 || old_history.strong_count() != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the stopped daemon retained a library or playback history handle");
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    assert!(store.get_track("local:kept").unwrap().is_some());
    assert!(
        store.get_track("local:later").unwrap().is_none(),
        "replaced by the backup"
    );
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_is_never_offered_to_network_clients() {
    // Policy: the catastrophic list refuses remote callers by name.
    assert!(burrata_daemon::remote::is_catastrophic("restore_backup"));
    assert!(!burrata_daemon::remote::is_catastrophic("create_backup"));
}
