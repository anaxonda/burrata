//! Connections category: what leaves a device, what the receiver does with it.
//!
//! Secrets exist in plaintext only inside [`ConnItem`] on the sending device
//! (just before sealing) and on the receiving device (just after opening, on
//! the way into the platform secret store). `ConnItem`'s `Debug` is redacted.
use crate::BoxFuture;
use burrata_providers::connections::{ConnectionManager, ConnectionUpdate};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, PartialEq)]
pub struct ConnItem {
    /// Connection identifier, including `lyrics_translation` for the shared AI service.
    pub provider: String,
    pub secret: String,
    /// Non-secret settings (server URL, user name).
    pub settings: Value,
}

impl std::fmt::Debug for ConnItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnItem")
            .field("provider", &self.provider)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl Drop for ConnItem {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

impl ConnItem {
    /// Jellyfin items marked `secretKind: "password"` use the password login
    /// path; any other item is an API token/key and uses the verified key path.
    pub fn is_password(&self) -> bool {
        self.settings["secretKind"].as_str() == Some("password")
    }

    pub fn to_plain_json(&self) -> Vec<u8> {
        let value =
            json!({"provider": self.provider, "secret": self.secret, "settings": self.settings});
        // The JSON text is written straight into one buffer the caller zeroizes.
        let mut out = Vec::new();
        let _ = serde_json::to_writer(&mut out, &value);
        out
    }

    pub fn from_plain_json(bytes: &[u8]) -> Result<Self, String> {
        let mut v: Value = serde_json::from_slice(bytes).map_err(|_| "unreadable".to_string())?;
        let provider = v["provider"].as_str().ok_or("unreadable")?.to_owned();
        // The secret is moved out of the parsed value, not copied.
        let Value::String(secret) = v["secret"].take() else {
            return Err("unreadable".into());
        };
        let settings = v["settings"].take();
        Ok(Self {
            provider,
            secret,
            settings,
        })
    }
}

/// Source and sink of a device's connections. The desktop and Android hosts
/// add Jellyfin, Navidrome and Spotify sign-ins through [`SignInHost`].
pub trait ConnectionsHost: Send + Sync {
    /// Everything this device can hand to another one (including a YouTube session when the app holds one).
    fn export(&self) -> BoxFuture<'_, Vec<ConnItem>>;
    /// Store an item on this device; returns the outcome word, never the secret.
    fn import(&self, item: ConnItem, device_name: &str, force: bool) -> BoxFuture<'_, String>;
}

/// No connections at all (tests, hosts without any).
pub struct NoConnections;

impl ConnectionsHost for NoConnections {
    fn export(&self) -> BoxFuture<'_, Vec<ConnItem>> {
        Box::pin(async { Vec::new() })
    }
    fn import(&self, _: ConnItem, _: &str, _: bool) -> BoxFuture<'_, String> {
        Box::pin(async { "skipped".to_owned() })
    }
}

/// Sign-ins owned by the app (Jellyfin, Navidrome, Spotify, YouTube). A YouTube item
/// carries the whole stored session; the receiving device verifies it before keeping it.
pub trait SignInHost: Send + Sync {
    fn export(&self) -> Vec<ConnItem>;
    fn has(&self, provider: &str) -> bool;
    /// Sign in on this device with the item (may call the server).
    fn store(&self, item: ConnItem) -> BoxFuture<'_, Result<(), String>>;
}

pub(super) const AI: &str = "lyrics_translation";

pub(super) const AI_SWITCH: &str = "sync_ai_key";

/// The setlist.fm key, which travels exactly as the AI key does.
const SETLIST: &str = "setlistfm";

/// Keys that leave this device only with "Sync AI key" on.
pub(super) fn with_ai_switch(provider: &str) -> bool {
    provider == AI || provider == SETLIST
}

pub(super) fn add_keys_with_ai(providers: &mut Vec<String>) {
    if !providers.iter().any(|p| p == SETLIST) {
        providers.push(SETLIST.into());
    }
}

pub(super) fn ai_enabled(store: &Store) -> bool {
    store.sync_meta(AI_SWITCH).ok().flatten().as_deref() == Some("1")
}

pub(super) fn shares_ai(store: &Store) -> bool {
    ai_enabled(store)
        && store
            .sync_meta("connections_enabled")
            .is_ok_and(|v| v.as_deref() != Some("0"))
}

pub(super) fn standard_providers() -> Vec<String> {
    KEYED
        .into_iter()
        .chain(["lidarr", "jellyfin", "navidrome", "spotify", "youtube"])
        .map(str::to_owned)
        .collect()
}

const KEYED: [&str; 4] = ["slskd", "discogs", "lastfm", "acoustid"];

pub struct BuiltinConnections {
    pub store: Arc<Store>,
    pub manager: Arc<ConnectionManager>,
    pub sign_ins: Option<Arc<dyn SignInHost>>,
}

impl BuiltinConnections {
    fn credential(&self, provider: &str) -> Option<String> {
        self.manager
            .credential(provider)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
    }
}

/// Create an API key named `Burrata <device>` on a Jellyfin server using an
/// existing admin token. `Err(note)` when the user is not an admin or the
/// server refuses, so the caller can fall back to copying the token.
pub async fn jellyfin_create_key(
    endpoint: &str,
    token: &str,
    device: &str,
) -> Result<String, String> {
    let parsed = reqwest::Url::parse(endpoint).map_err(|_| "not a server address".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.host_str().is_none()
    {
        return Err("not a usable Jellyfin address".into());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "could not start the HTTP client".to_string())?;
    let app = format!("Burrata {device}");
    let auth = format!("MediaBrowser Token=\"{token}\"");
    let base = endpoint.trim_end_matches('/');
    let created = client
        .post(format!("{base}/Auth/Keys"))
        .query(&[("app", app.as_str())])
        .header("Authorization", &auth)
        .send()
        .await
        .map_err(|_| "could not reach Jellyfin".to_string())?;
    if !created.status().is_success() {
        return Err(format!(
            "Jellyfin did not allow creating a key (HTTP {})",
            created.status().as_u16()
        ));
    }
    let list: Value = client
        .get(format!("{base}/Auth/Keys"))
        .header("Authorization", &auth)
        .send()
        .await
        .map_err(|_| "could not reach Jellyfin".to_string())?
        .json()
        .await
        .map_err(|_| "unexpected reply from Jellyfin".to_string())?;
    list["Items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .filter(|i| i["AppName"].as_str() == Some(app.as_str()))
                .last()
                .and_then(|i| i["AccessToken"].as_str())
        })
        .map(str::to_owned)
        .ok_or_else(|| "Jellyfin did not return the new key".to_string())
}

impl BuiltinConnections {
    fn import_key(
        &self,
        provider: &str,
        item: &ConnItem,
        force: bool,
    ) -> Result<&'static str, String> {
        use sha2::{Digest, Sha256};
        let current = self.manager.credential(provider)?.filter(|s| !s.is_empty());
        let retry = !force && current.is_some();
        let endpoint = matches!(provider, "slskd" | "lidarr");
        let marker = format!("incomplete-import:{provider}");
        // Bind recovery to this exact credential and configuration, without
        // copying the credential or URL into sync metadata.
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&(provider, &item.settings)).map_err(|e| e.to_string())?);
        digest.update(item.secret.as_bytes());
        let identity = format!("{:x}", digest.finalize());
        if retry {
            if !endpoint
                || current.as_deref() != Some(item.secret.as_str())
                || self.store.sync_meta(&marker)?.as_ref() != Some(&identity)
            {
                return Ok("kept-existing");
            }
        } else {
            if endpoint {
                self.store.sync_set_meta(&marker, &identity)?;
            }
            if let Err(error) = self.manager.set_credential(provider, &item.secret, false) {
                if endpoint {
                    self.store.sync_delete_meta(&marker)?;
                }
                return Err(error);
            }
        }
        if endpoint {
            let changed = self.complete_endpoint(provider, item)?;
            self.store.sync_delete_meta(&marker)?;
            if retry && !changed {
                return Ok("kept-existing");
            }
        }
        Ok("copied")
    }

    /// Fill in the endpoint a received slskd or Lidarr credential needs, when this
    /// device has none yet. Ok(true) when something was written. Read and write
    /// errors are reported, never swallowed.
    fn complete_endpoint(&self, provider: &str, item: &ConnItem) -> Result<bool, String> {
        match provider {
            "slskd" => {
                let Some(url) = item.settings["baseUrl"].as_str() else {
                    return Ok(false);
                };
                let (mut s, revision) = self.manager.settings_with_revision()?;
                if !s.slskd.base_url.is_empty() {
                    return Ok(false);
                }
                s.slskd.base_url = url.to_owned();
                s.slskd.enabled = true;
                self.manager.update_checked(
                    ConnectionUpdate {
                        settings: s,
                        ..Default::default()
                    },
                    Some(&revision),
                )?;
                Ok(true)
            }
            "lidarr" => {
                let Some(url) = item.settings["url"].as_str() else {
                    return Ok(false);
                };
                let mut s = crate::connectors::load_settings(&self.store)?;
                if !s.lidarr.url.is_empty() {
                    return Ok(false);
                }
                s.lidarr.url = url.to_owned();
                s.lidarr.enabled = true;
                crate::connectors::save_settings(&self.store, &s)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

impl ConnectionsHost for BuiltinConnections {
    fn export(&self) -> BoxFuture<'_, Vec<ConnItem>> {
        Box::pin(async move {
            let mut out = Vec::new();
            let settings = self.manager.settings().ok();
            if shares_ai(&self.store) {
                if let Ok(Some((secret, config))) = self.manager.export_ai_key() {
                    out.push(ConnItem {
                        provider: AI.into(),
                        secret,
                        settings: config,
                    });
                }
                if let Some(secret) = self.credential(SETLIST) {
                    out.push(ConnItem {
                        provider: SETLIST.into(),
                        secret,
                        settings: json!({}),
                    });
                }
            }
            for provider in KEYED {
                if let Some(secret) = self.credential(provider) {
                    let extra = match (provider, &settings) {
                        ("slskd", Some(s)) => json!({"baseUrl": s.slskd.base_url}),
                        _ => json!({}),
                    };
                    out.push(ConnItem {
                        provider: provider.into(),
                        secret,
                        settings: extra,
                    });
                }
            }
            if let Some(secret) = self.credential("lidarr") {
                let url = crate::connectors::load_settings(&self.store)
                    .map(|s| s.lidarr.url)
                    .unwrap_or_default();
                out.push(ConnItem {
                    provider: "lidarr".into(),
                    secret,
                    settings: json!({"url": url}),
                });
            }
            if let Some(host) = &self.sign_ins {
                out.extend(host.export());
            }
            out
        })
    }

    fn import(&self, item: ConnItem, device_name: &str, force: bool) -> BoxFuture<'_, String> {
        let device = device_name.to_owned();
        Box::pin(async move {
            match item.provider.as_str() {
                p if with_ai_switch(p) && !shares_ai(&self.store) => "skipped".into(),
                AI => self
                    .manager
                    .import_ai_key(&item.secret, &item.settings)
                    .unwrap_or("failed")
                    .into(),
                p @ ("slskd" | "discogs" | "lastfm" | "acoustid" | "lidarr" | SETLIST) => {
                    self.import_key(p, &item, force).unwrap_or("failed").into()
                }
                "jellyfin" | "navidrome" | "spotify" | "youtube" => {
                    let Some(host) = &self.sign_ins else {
                        return "unsupported".into();
                    };
                    if host.has(&item.provider) && !force {
                        return "kept-existing".into();
                    }
                    let mut item = item;
                    let mut outcome = "copied";
                    if item.provider == "jellyfin" && !item.is_password() {
                        if let Some(endpoint) = item.settings["endpoint"].as_str() {
                            match jellyfin_create_key(endpoint, &item.secret, &device).await {
                                Ok(key) => {
                                    item.secret = key;
                                    outcome = "created-key";
                                }
                                Err(_) => outcome = "copied-with-note",
                            }
                        }
                    } else if item.provider == "navidrome" {
                        // Navidrome cannot mint a second credential from a token alone.
                        outcome = "copied-with-note";
                    }
                    match host.store(item).await {
                        Ok(()) => outcome.into(),
                        Err(_) => "failed".into(),
                    }
                }
                _ => "unsupported".into(),
            }
        })
    }
}
