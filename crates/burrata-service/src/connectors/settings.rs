//! Connector settings (non-secret, in the profile store) and credential
//! presence. API keys go through the shared credential store.
use burrata_providers::connections::{ConnectionManager, CredentialStatus};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SETTINGS_KEY: &str = "libraryConnectors.v1";
pub const LIDARR_CREDENTIAL: &str = "lidarr";
pub const JELLYFIN_CREDENTIAL: &str = "jellyfin_notify";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    #[default]
    Move,
    Copy,
}

impl ImportMode {
    /// The value Lidarr's command API expects.
    pub fn lidarr_value(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Copy => "Copy",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct LidarrSettings {
    pub enabled: bool,
    pub url: String,
    pub import_mode: ImportMode,
    /// Folder the daemon downloads into and Lidarr can read; used to keep the
    /// relative layout when copying loose tracks to the extras folder.
    pub staging_folder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct JellyfinNotifySettings {
    pub enabled: bool,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectorSettings {
    pub lidarr: LidarrSettings,
    pub jellyfin: JellyfinNotifySettings,
    /// Where loose tracks and sets are written (Lidarr is album-only).
    pub extras_folder: String,
}

pub fn load_settings(store: &Store) -> Result<ConnectorSettings, String> {
    store
        .get_json_preference(SETTINGS_KEY)?
        .map(serde_json::from_value)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|e| e.to_string())
}

pub fn save_settings(store: &Store, settings: &ConnectorSettings) -> Result<(), String> {
    store.set_json_preference(
        SETTINGS_KEY,
        &serde_json::to_value(settings).map_err(|e| e.to_string())?,
    )
}

fn absolute_or_empty(label: &str, path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    if path.chars().any(char::is_control) || !std::path::Path::new(path).is_absolute() {
        return Err(format!("{label} must be an absolute folder path"));
    }
    Ok(())
}

pub fn validate_settings(settings: &ConnectorSettings) -> Result<(), String> {
    if settings.lidarr.enabled || !settings.lidarr.url.trim().is_empty() {
        super::clean_base_url("Lidarr", &settings.lidarr.url)?;
    }
    if settings.jellyfin.enabled || !settings.jellyfin.url.trim().is_empty() {
        super::clean_base_url("Jellyfin", &settings.jellyfin.url)?;
    }
    absolute_or_empty("lidarr.stagingFolder", &settings.lidarr.staging_folder)?;
    absolute_or_empty("extrasFolder", &settings.extras_folder)
}

fn credential_json(status: CredentialStatus) -> Value {
    json!({"present": status.present, "sessionOnly": status.session_only, "error": status.error})
}

/// Settings plus whether each key is present; never the keys themselves.
pub fn credential_summary(store: &Store, connections: &ConnectionManager) -> Result<Value, String> {
    let settings = load_settings(store)?;
    let status = |provider: &str| {
        connections
            .credential_status(provider)
            .map(credential_json)
            .unwrap_or_else(|error| json!({"present": false, "sessionOnly": false, "error": error}))
    };
    Ok(json!({
        "settings": settings,
        "lidarrCredential": status(LIDARR_CREDENTIAL),
        "jellyfinCredential": status(JELLYFIN_CREDENTIAL),
    }))
}
