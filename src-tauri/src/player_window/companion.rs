//! What stays in the window because it needs a person and a window: sign-in, the browser
//! extension, and what the player asks of this process. The library and the sessions are the
//! player's; everything here reaches them through the window's tools.
use super::Player;
use crate::{
    browser_bridge::{BrowserBridge, BrowserImportResult, BrowserSnapshot},
    managed_provider_session::{
        window_sign_in::{Captured, SignIn},
        ConfirmedProviderAccount,
    },
    models::Track,
};
use burrata_service::collection_imports::CompanionLibrary;
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::Manager as _;

/// The commands answered here.
pub(super) const ANSWERED: &[&str] = &[
    "confirm_managed_provider_account",
    "create_youtube_handoff_pairing_code",
    "get_browser_status",
    "get_managed_provider_session_status",
    "request_browser_import",
    "start_managed_provider_login",
    "stop_managed_provider_session",
];

/// A tool of that kind the page reaches through `call_shared_tool`.
pub(super) const SHARED_TOOL: &str = "return_youtube_login_to_music";

pub(crate) struct Companion {
    player: Arc<Player>,
    /// None when its loopback port or file could not be set up.
    bridge: Option<Arc<BrowserBridge>>,
    sign_in: SignIn,
    /// Provider operations the player still waits for.
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

/// The extension's view of the library, which is the player's.
struct PlayerLibrary(Arc<Player>);

impl PlayerLibrary {
    /// The bridge asks from inside the runtime and expects the store's blocking calls.
    fn ask(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        tokio::task::block_in_place(|| tauri::async_runtime::block_on(self.0.call(tool, arguments)))
    }

    fn result(&self, tool: &str, arguments: Value) -> Result<BrowserImportResult, String> {
        serde_json::from_value(self.ask(tool, arguments)?).map_err(|error| error.to_string())
    }
}

impl CompanionLibrary for PlayerLibrary {
    fn preview(&self, snapshot: BrowserSnapshot) -> Result<Value, String> {
        self.ask("preview_browser_snapshot", json!({"snapshot": snapshot}))
    }
    fn apply(&self, preview_id: &str) -> Result<BrowserImportResult, String> {
        self.result("apply_collection_import", json!({"previewId": preview_id}))
    }
    fn import_snapshot(&self, snapshot: &BrowserSnapshot) -> Result<BrowserImportResult, String> {
        self.result("import_browser_snapshot", json!({"snapshot": snapshot}))
    }
    fn target_playlists(&self) -> Result<Value, String> {
        let mut playlists = self.ask("list_collections", json!({}))?;
        if let Value::Array(rows) = &mut playlists {
            rows.retain(|row| row["id"] != burrata_store::storage::DOWNLOADS_COLLECTION_ID);
        }
        Ok(playlists)
    }
    fn append_track(&self, collection_id: &str, track: &Track) -> Result<Value, String> {
        self.ask(
            "add_browser_track_to_playlist",
            json!({"collectionId": collection_id, "track": track}),
        )
    }
}

impl Companion {
    pub(super) fn start(app: &tauri::AppHandle, player: Arc<Player>, profile: &Path) -> Arc<Self> {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let bridge = BrowserBridge::start(
            app.clone(),
            Arc::new(PlayerLibrary(player.clone())),
            profile.to_owned(),
            token,
            axum::Router::new(),
        )
        .map_err(|error| log::warn!("The browser extension cannot connect: {error}"))
        .ok();
        let companion = Arc::new(Self {
            player,
            bridge,
            sign_in: SignIn::new(app.clone(), profile.to_owned()),
            cancels: Mutex::default(),
        });
        tauri::async_runtime::spawn(companion.clone().report());
        companion
    }

    /// Tell the player when an extension comes or goes, so that it offers what can be done.
    async fn report(self: Arc<Self>) {
        // What was last said, and to which player.
        let mut told = (0, false);
        loop {
            let connected = self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.provider_operations_supported());
            if (self.player.generation(), connected) != told
                && self
                    .player
                    .call("window_companion", json!({"connected": connected}))
                    .await
                    .is_ok()
            {
                told = (self.player.generation(), connected);
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }

    fn bridge(&self) -> Result<&Arc<BrowserBridge>, String> {
        self.bridge
            .as_ref()
            .ok_or_else(|| "The browser extension cannot connect to this window".to_owned())
    }

    /// A request the player made of this process, answered once.
    pub(super) async fn asked(self: Arc<Self>, app: tauri::AppHandle, request: Value) {
        let id = request["requestId"].as_str().unwrap_or_default().to_owned();
        let payload = &request["payload"];
        let answer = match request["kind"].as_str() {
            Some("companion.providerOperation") => self.operation(&id, payload).await,
            Some("ui.captureMain") => crate::main_ui_capture::capture(&app).await,
            Some("ui.resizeWindow") => crate::automation::resize_window(
                &crate::app_context::TauriWindowHost::new(app.clone()),
                payload,
            )
            .await
            .map_err(|error| error.message),
            Some(kind) if kind.starts_with("monochrome.") => {
                super::monochrome::answer(&app, kind, payload).await
            }
            _ => Err("This window cannot do that".into()),
        };
        let reply = match answer {
            Ok(result) => json!({"requestId": id, "result": result}),
            Err(error) => json!({"requestId": id, "error": error}),
        };
        if let Err(error) = self.player.call("window_reply", reply).await {
            log::warn!("Could not answer the player: {error}");
        }
    }

    async fn operation(&self, id: &str, payload: &Value) -> Result<Value, String> {
        let provider = payload["provider"].as_str().unwrap_or_default();
        let operation = payload["operation"].as_str().unwrap_or_default();
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut cancels) = self.cancels.lock() {
            cancels.insert(id.to_owned(), cancel.clone());
        }
        let result = self
            .bridge()?
            .provider_operation_cancellable(
                provider,
                operation,
                payload["args"].clone(),
                Some(cancel),
            )
            .await;
        if let Ok(mut cancels) = self.cancels.lock() {
            cancels.remove(id);
        }
        result
    }

    pub(super) fn cancelled(&self, request: &Value) {
        let id = request["requestId"].as_str().unwrap_or_default();
        if let Some(cancel) = self.cancels.lock().ok().and_then(|mut all| all.remove(id)) {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    async fn status(&self) -> Result<Value, String> {
        let mut status = self
            .player
            .call("get_managed_provider_session_status", json!({}))
            .await?;
        self.sign_in.describe(&mut status);
        Ok(status)
    }

    async fn import(&self, provider: &str, captured: Captured) -> Result<Value, String> {
        self.player
            .call(
                "import_provider_session",
                json!({
                    "provider": provider,
                    "cookieHeader": captured.cookie_header,
                    "pageContext": captured.page_context,
                }),
            )
            .await
    }

    pub(super) async fn run(&self, command: &str, a: Map<String, Value>) -> Result<Value, String> {
        let provider = a
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match command {
            "get_managed_provider_session_status" => self.status().await,
            "start_managed_provider_login" => {
                self.sign_in.open(provider)?;
                self.status().await
            }
            "confirm_managed_provider_account" => {
                // No window open: nothing to take over, the player answers.
                if !self.sign_in.is_open(provider) {
                    self.player
                        .call(command, json!({"provider": provider}))
                        .await?;
                } else if let Some(captured) = self.sign_in.confirm(provider).await? {
                    self.import(provider, captured).await?;
                    self.sign_in.close(provider);
                }
                self.status().await
            }
            "return_youtube_login_to_music" => {
                self.sign_in.return_to_music().await?;
                self.status().await
            }
            "stop_managed_provider_session" => {
                self.sign_in.close("spotify");
                self.sign_in.close("youtube");
                self.player.call(command, json!({})).await?;
                self.status().await
            }
            "create_youtube_handoff_pairing_code" => {
                let code = self.sign_in.pairing_code(&self.bridge()?.base_url())?;
                serde_json::to_value(code).map_err(|error| error.to_string())
            }
            "get_browser_status" => {
                serde_json::to_value(self.bridge()?.status()).map_err(|error| error.to_string())
            }
            "request_browser_import" => {
                let url = a.get("url").and_then(Value::as_str).unwrap_or_default();
                Ok(self.bridge()?.request_import(url)?.into())
            }
            _ => Err(format!(
                "{command} is not available with the separate player yet"
            )),
        }
    }
}

/// The extension's YouTube session arriving at the window's bridge. `None` in the app.
pub(crate) async fn accept_youtube_handoff(
    app: &tauri::AppHandle,
    pairing_code: &str,
    value: Value,
) -> Option<Result<ConfirmedProviderAccount, String>> {
    let companion = app.try_state::<Arc<Companion>>()?.inner().clone();
    Some(
        async {
            let captured = companion.sign_in.accept_handoff(pairing_code, value)?;
            let status = companion.import("youtube", captured).await?;
            let account_id = status["youtubeAccountId"]
                .as_str()
                .ok_or("YouTube could not verify the active channel identity")?
                .to_owned();
            Ok(ConfirmedProviderAccount {
                provider: "youtube".into(),
                display_name: account_id.clone(),
                account_id,
                revision: status["accountRevisions"]["youtube"].as_u64().unwrap_or(1),
            })
        }
        .await,
    )
}
