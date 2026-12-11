//! Slice 8 of the API gap audit (item 69): destructive, local-only tools
//! (settings reset, history clear, factory reset) and the small remaining
//! tools. Every destructive guard is exercised; nothing touches the network.
#![allow(dead_code)]
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};

const DESTRUCTIVE: &[&str] = &[
    "reset_application_settings",
    "clear_playback_history",
    "factory_reset",
];
const READ_TOOLS: &[&str] = &[
    "get_chart_memberships",
    "get_radio_song_track",
    "get_playlist_preferences",
];
const MANAGE_TOOLS: &[&str] = &[
    "set_playlist_shortcut",
    "set_playlist_shortcut_binding",
    "set_favorites_playlist",
];

struct Harness {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        // Never scan the developer's real ~/Music: point the standard music
        // root at an empty isolated fixture (see playlist_files).
        static ISOLATED: std::sync::Once = std::sync::Once::new();
        ISOLATED.call_once(|| {
            let root = std::path::PathBuf::from(format!(
                "/tmp/burrata-launch.slice-{}/fixture/Music",
                std::process::id()
            ));
            std::fs::create_dir_all(&root).unwrap();
            std::env::set_var("BURRATA_ISOLATED_MUSIC_ROOT", &root);
        });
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

    fn save_track(&self, id: &str) -> Track {
        let track = Track {
            id: format!("youtube:{id}vid"),
            provider: "youtube".into(),
            provider_id: format!("{id}vid"),
            source_url: format!("https://example.test/{id}"),
            title: "Fixture Song".into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
        track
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
async fn destructive_tools_are_catastrophic_and_tiered() {
    for tool in DESTRUCTIVE {
        assert!(burrata_daemon::remote::is_catastrophic(tool), "{tool}");
    }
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
    for tool in DESTRUCTIVE.iter().chain(READ_TOOLS).chain(MANAGE_TOOLS) {
        assert!(names.contains(tool), "{tool} is not listed");
    }
    for tool in DESTRUCTIVE.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.read_only(tool, json!({"dryRun":true})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":false,"manage":false}),
        )
        .unwrap();
    for tool in DESTRUCTIVE.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.full(tool, json!({"dryRun":true})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_settings_needs_the_dry_run_token_and_keeps_folders() {
    let h = Harness::start().await;
    let mut settings = h.store().settings().unwrap();
    settings.music_directory = h.dir.path().join("music").to_string_lossy().into_owned();
    settings.crossfade_seconds = 7;
    h.store().save_settings(&settings).unwrap();
    // No token, a made-up token, and a token from another tool are refused.
    for args in [json!({}), json!({"confirmationToken":"fake-token"})] {
        assert_eq!(
            h.full("reset_application_settings", args)
                .await
                .unwrap_err(),
            "CONFIRMATION_REQUIRED"
        );
    }
    let other = h.dry("clear_playback_history", json!({})).await.unwrap();
    let other_token = other["planned"]["confirmationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        h.full(
            "reset_application_settings",
            json!({"confirmationToken":other_token})
        )
        .await
        .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    assert_eq!(h.store().settings().unwrap().crossfade_seconds, 7);

    let plan = h
        .dry("reset_application_settings", json!({}))
        .await
        .unwrap();
    assert_eq!(plan["dryRun"], true);
    no_paths(&plan, &h);
    assert!(plan["planned"]["resets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| k == "crossfadeSeconds"));
    let token = plan["planned"]["confirmationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(h.store().settings().unwrap().crossfade_seconds, 7);

    let done = h
        .full(
            "reset_application_settings",
            json!({"confirmationToken":token}),
        )
        .await
        .unwrap();
    assert_eq!(done["reset"], true);
    let after = h.store().settings().unwrap();
    assert_ne!(after.crossfade_seconds, 7);
    assert_eq!(after.music_directory, settings.music_directory);
    // A token works once.
    assert_eq!(
        h.full(
            "reset_application_settings",
            json!({"confirmationToken":token})
        )
        .await
        .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_history_is_two_step() {
    let h = Harness::start().await;
    assert_eq!(
        h.full("clear_playback_history", json!({}))
            .await
            .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    let plan = h.dry("clear_playback_history", json!({})).await.unwrap();
    assert_eq!(plan["planned"]["entries"], 0);
    let token = plan["planned"]["confirmationToken"].as_str().unwrap();
    let done = h
        .full("clear_playback_history", json!({"confirmationToken":token}))
        .await
        .unwrap();
    assert_eq!(done["cleared"], 0);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn factory_reset_needs_token_and_typed_word_and_stages_nothing_otherwise() {
    let h = Harness::start().await;
    assert_eq!(
        h.full("factory_reset", json!({"confirmation":"RESET"}))
            .await
            .unwrap_err(),
        "CONFIRMATION_REQUIRED"
    );
    let plan = h.dry("factory_reset", json!({})).await.unwrap();
    assert_eq!(plan["planned"]["restartRequired"], true);
    no_paths(&plan, &h);
    let token = plan["planned"]["confirmationToken"]
        .as_str()
        .unwrap()
        .to_owned();
    // The typed word is checked before the token is spent.
    for typed in [json!(null), json!("reset"), json!("RESET ")] {
        let mut args = json!({"confirmationToken":token});
        if !typed.is_null() {
            args["confirmation"] = typed;
        }
        assert_eq!(
            h.full("factory_reset", args).await.unwrap_err(),
            "INVALID_ARGUMENT"
        );
    }
    assert!(!h.dir.path().join("factory-reset.json").exists());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playlist_preferences_and_chart_lookups() {
    let h = Harness::start().await;
    let prefs = h.full("get_playlist_preferences", json!({})).await.unwrap();
    no_paths(&prefs, &h);
    h.full("create_playlist", json!({"name":"Pref List"}))
        .await
        .unwrap();
    let id = h
        .store()
        .list_collections()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Pref List")
        .unwrap()
        .id;
    let dry = h
        .dry("set_playlist_shortcut", json!({"slot":1,"collectionId":id}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    let set = h
        .full("set_playlist_shortcut", json!({"slot":1,"collectionId":id}))
        .await
        .unwrap();
    assert_eq!(set["shortcuts"][1], id);
    assert!(h
        .full("set_playlist_shortcut", json!({"slot":99}))
        .await
        .is_err());
    assert!(h
        .full("set_favorites_playlist", json!({"collectionId":"missing"}))
        .await
        .is_err());
    let charts = h
        .full(
            "get_chart_memberships",
            json!({"trackId":"youtube:nonevid"}),
        )
        .await
        .unwrap();
    assert_eq!(charts["memberships"], json!([]));
    assert!(h
        .full(
            "get_radio_song_track",
            json!({"stationId":"missing","metadata":{}})
        )
        .await
        .is_err());
    h.daemon.shutdown().await;
}
