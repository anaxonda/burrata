//! `ProviderSessionHost` over the shared `SessionKeeper`, for hosts with no Node worker: the
//! headless server (sign-in by import) and Android (sign-in through its WebView). The desktop
//! keeps its own host until it moves onto the keeper.
use crate::{hosts::ProviderSessionHost, BoxFuture};
use burrata_provider_session::keeper::SessionKeeper;
use burrata_provider_session::traits::{CancelToken, CapturedLogin, Provider};
use burrata_provider_session::SecretString;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

pub struct KeeperProviderSession {
    keeper: Arc<SessionKeeper>,
    /// `"encrypted-file"`, `"os-keyring"` or `"android-keystore"`.
    credential_storage: &'static str,
    window: bool,
    last_message: Arc<Mutex<String>>,
    cancel: Mutex<Option<CancelToken>>,
    /// The shared Rust provider clients and a folder for the one-shot creation marker.
    operations: Option<(
        Arc<burrata_provider_session::verifier::HttpVerifier>,
        std::path::PathBuf,
    )>,
}

impl KeeperProviderSession {
    /// `window` says whether this host can open a sign-in window.
    pub fn new(keeper: Arc<SessionKeeper>, credential_storage: &'static str, window: bool) -> Self {
        Self {
            keeper,
            credential_storage,
            window,
            last_message: Arc::new(Mutex::new(String::new())),
            cancel: Mutex::new(None),
            operations: None,
        }
    }

    /// Enable provider operations (the verification playlist). `marker_dir` holds the durable
    /// per-account marker that makes creation one-shot.
    pub fn with_operations(
        mut self,
        verifier: Arc<burrata_provider_session::verifier::HttpVerifier>,
        marker_dir: std::path::PathBuf,
    ) -> Self {
        self.operations = Some((verifier, marker_dir));
        self
    }

    fn account(&self, provider: Provider) -> Option<String> {
        self.keeper.account(provider).ok().flatten()
    }

    fn set_message(&self, text: String) {
        if let Ok(mut message) = self.last_message.lock() {
            *message = text;
        }
    }
}

fn parse(provider: &str) -> Result<Provider, String> {
    Provider::parse(provider).ok_or_else(|| "Choose Spotify or YouTube".to_string())
}

impl ProviderSessionHost for KeeperProviderSession {
    fn status(&self) -> Value {
        let spotify = self.account(Provider::Spotify);
        let youtube = self.account(Provider::Youtube);
        let signed_in = spotify.is_some() || youtube.is_some();
        let message = self
            .last_message
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        let message = if !message.is_empty() {
            message
        } else if signed_in {
            "Signed in".to_string()
        } else {
            "Not signed in".to_string()
        };
        json!({
            "enabled": true,
            "nativeLoginAvailable": self.window,
            "running": signed_in,
            "mode": if signed_in { "native-ready" } else { "stopped" },
            "spotifyAccountId": spotify,
            "youtubeAccountId": youtube,
            "pendingYoutubeAccountId": Value::Null,
            "pendingYoutubeDisplayName": Value::Null,
            "accountRevisions": {},
            "connectionSeen": false,
            "message": message,
            "transport": "rust-http",
            "credentialStorage": self.credential_storage,
            "youtubeLoginPage": Value::Null,
            "youtubeReconnectRequired": self.keeper.youtube_reconnect_required(),
        })
    }

    fn import_session<'a>(
        &'a self,
        provider: &'a str,
        cookie_header: &'a str,
        page_context: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let provider = parse(provider)?;
            let captured = CapturedLogin {
                provider,
                cookie_header: SecretString(cookie_header.to_owned()),
                page_context: page_context.map(str::to_owned),
            };
            match self.keeper.keep_captured(provider, captured).await {
                Ok(_) => {
                    burrata_providers::connections::connections_changed();
                    self.set_message(String::new());
                    Ok(self.status())
                }
                Err(error) => {
                    let text =
                        crate::device_sync::session_sign_ins::keeper_error_text(provider, &error);
                    self.set_message(text.clone());
                    Err(text)
                }
            }
        })
    }

    fn opens_login_window(&self) -> bool {
        self.window
    }

    fn start_login(&self, provider: &str) -> Result<Value, String> {
        let provider = parse(provider)?;
        if !self.window {
            return Err(
                "This device has no sign-in window. Sign in on a device that has one (the desktop or Android app), then sync it to this server."
                    .into(),
            );
        }
        let cancel = CancelToken::default();
        if let Ok(mut slot) = self.cancel.lock() {
            if let Some(previous) = slot.replace(cancel.clone()) {
                previous.cancel();
            }
        }
        let keeper = self.keeper.clone();
        let message = self.last_message.clone();
        tokio::spawn(async move {
            let text = match keeper.sign_in(provider, cancel).await {
                Ok(_) => String::new(),
                Err(error) => {
                    crate::device_sync::session_sign_ins::keeper_error_text(provider, &error)
                }
            };
            if let Ok(mut slot) = message.lock() {
                *slot = text;
            }
        });
        self.set_message(format!(
            "Signing in to {}",
            crate::device_sync::session_sign_ins::provider_label(provider)
        ));
        Ok(self.status())
    }

    fn confirm_account<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        // The keeper verifies the account as part of signing in; there is nothing left to confirm.
        Box::pin(async move {
            parse(provider)?;
            Ok(self.status())
        })
    }

    fn start_background(&self) -> Result<Value, String> {
        Ok(self.status())
    }

    fn stop(&self) -> Result<Value, String> {
        if let Ok(mut slot) = self.cancel.lock() {
            if let Some(cancel) = slot.take() {
                cancel.cancel();
            }
        }
        Ok(self.status())
    }

    fn sign_out<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let provider = parse(provider)?;
            self.keeper.sign_out(provider).await.map_err(|error| {
                crate::device_sync::session_sign_ins::keeper_error_text(provider, &error)
            })?;
            self.set_message(String::new());
            Ok(self.status())
        })
    }

    fn return_youtube_login_to_music(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async { Err("Not needed on this device".to_string()) })
    }

    fn preview_verification_playlist_intent(&self, _provider: &str) -> Result<Value, String> {
        Err("Verification playlists are not available on this device yet".into())
    }

    fn apply_verification_playlist_intent<'a>(
        &'a self,
        _provider: &'a str,
        _intent_id: &'a str,
        _review_token: &'a str,
        _contract_hash: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async {
            Err("Verification playlists are not available on this device yet".to_string())
        })
    }

    fn create_verification_playlist<'a>(
        &'a self,
        provider: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            use sha2::{Digest, Sha256};
            use std::io::Write;
            let which = parse(provider)?;
            let (ops, dir) = self
                .operations
                .as_ref()
                .ok_or("Verification playlists are not available on this device yet")?;
            let confirmed = self
                .account(which)
                .ok_or("Confirm this provider account before creating a verification playlist")?;
            let (credential, account) = self
                .keeper
                .export_for_sync(which)
                .await
                .map_err(|e| e.to_string())?
                .ok_or("Sign in to this provider first")?;
            if account != confirmed {
                return Err("Provider account changed. Confirm the active account again.".into());
            }
            // create_new is the cross-call lock: never removed, so a timeout or crash cannot lead
            // to a second creation. The user inspects the provider before anything further.
            let key = format!(
                "{:x}",
                Sha256::digest(format!("{provider}:{account}").as_bytes())
            );
            let marker = dir.join(format!("verification-playlist-{key}.json"));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&marker)
                .map_err(|_| "A verification playlist creation was already attempted for this account; inspect the provider before any further action")?;
            let _ = file.write_all(b"{\"status\":\"ATTEMPTED\"}");
            let created = ops
                .create_verification_playlist(which, &credential, &account, None)
                .await
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            let id = created["playlistId"].as_str().unwrap_or("").to_owned();
            // Read it back: owned, private and empty (the provider's own answer, not our request).
            let read_back = match which {
                Provider::Spotify => {
                    ops.run_operation(
                        which,
                        "verifyVerificationPlaylist",
                        &json!({"accountId": account, "playlistId": id}),
                        &credential,
                    )
                    .await
                }
                Provider::Youtube => {
                    ops.run_operation(
                        which,
                        "getPlaylist",
                        &json!({"playlistId": id}),
                        &credential,
                    )
                    .await
                }
            }
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
            let empty = read_back["total"].as_u64() == Some(0);
            let private = match which {
                Provider::Spotify => true,
                Provider::Youtube => read_back["playlist"]["visibility"] == "private",
            };
            let status = if empty && private {
                "VERIFIED"
            } else {
                "READBACK_MISMATCH"
            };
            let _ = std::fs::write(&marker, json!({"status": status}).to_string());
            Ok(json!({
                "provider": provider, "accountId": account, "playlistId": id,
                "title": created["title"], "url": created["url"], "status": status,
            }))
        })
    }
}
