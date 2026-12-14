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
    Move,
    #[default]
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
    /// Server path -> Lidarr path, like Lidarr's own "Remote Path Mappings":
    /// the daemon and Lidarr often see the same folder under different names
    /// (host `/srv/media/downloads`, Lidarr container `/media/downloads`).
    /// The longest matching `local` prefix wins.
    pub path_map: Vec<PathMapping>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct PathMapping {
    /// Folder as the daemon sees it.
    pub local: String,
    /// The same folder as Lidarr sees it.
    pub remote: String,
}

impl LidarrSettings {
    /// The daemon's own path for a path Lidarr reports (the reverse of
    /// [`Self::to_lidarr_path`]); unmapped paths pass through unchanged.
    pub fn to_local_path(&self, remote: &std::path::Path) -> std::path::PathBuf {
        let best = self
            .path_map
            .iter()
            .filter(|m| !m.remote.is_empty() && !m.local.is_empty())
            .filter_map(|m| {
                let rest = remote.strip_prefix(&m.remote).ok()?;
                Some((m.remote.len(), m, rest.to_path_buf()))
            })
            .max_by_key(|(len, _, _)| *len);
        match best {
            Some((_, mapping, rest)) => std::path::Path::new(&mapping.local).join(rest),
            None => remote.to_path_buf(),
        }
    }

    /// The path Lidarr must be given for a path the daemon wrote. A path
    /// under no mapping is passed through unchanged.
    pub fn to_lidarr_path(&self, path: &std::path::Path) -> String {
        let best = self
            .path_map
            .iter()
            .filter(|m| !m.local.is_empty())
            .filter_map(|m| {
                let rest = path.strip_prefix(&m.local).ok()?;
                Some((m.local.len(), m, rest))
            })
            .max_by_key(|(len, _, _)| *len);
        match best {
            Some((_, mapping, rest)) => {
                let mut out = mapping.remote.trim_end_matches(['/', '\\']).to_owned();
                if out.is_empty() && !mapping.remote.is_empty() {
                    out.push('/');
                }
                for part in rest.components() {
                    if let std::path::Component::Normal(name) = part {
                        if !out.ends_with('/') {
                            out.push('/');
                        }
                        out.push_str(&name.to_string_lossy());
                    }
                }
                out
            }
            None => path.to_string_lossy().into_owned(),
        }
    }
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
    /// A pre-existing music library. When set, downloads go directly here.
    pub direct_library_folder: String,
    /// The same root in Jellyfin's filesystem, when mounted at a different path.
    pub jellyfin_library_folder: String,
}

impl ConnectorSettings {
    pub(crate) fn direct_library(&self) -> bool {
        !self.direct_library_folder.is_empty()
    }

    pub(crate) fn retires_source(&self) -> bool {
        !self.direct_library() && self.lidarr.import_mode == ImportMode::Move
    }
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
    if settings.lidarr.path_map.len() > 32 {
        return Err("lidarr.pathMap has too many entries (at most 32)".into());
    }
    let mut remote_seen = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    for mapping in &settings.lidarr.path_map {
        absolute_or_empty("lidarr.pathMap local", &mapping.local)?;
        if mapping.local.is_empty() || mapping.remote.is_empty() {
            return Err("Each lidarr.pathMap entry needs a local and a remote folder".into());
        }
        if mapping.remote.chars().any(char::is_control) || !mapping.remote.starts_with('/') {
            return Err(
                "lidarr.pathMap remote must be an absolute folder path as Lidarr sees it".into(),
            );
        }
        if !remote_seen.insert(std::path::PathBuf::from(&mapping.remote))
            || [&mapping.local, &mapping.remote].iter().any(|s| {
                std::path::Path::new(s)
                    .components()
                    .any(|p| matches!(p, std::path::Component::ParentDir))
            })
        {
            return Err("Ambiguous Lidarr path mapping".into());
        }
        if !seen.insert(std::path::PathBuf::from(&mapping.local)) {
            return Err("lidarr.pathMap lists the same local folder twice".into());
        }
    }
    absolute_or_empty("extrasFolder", &settings.extras_folder)?;
    if settings.direct_library() && !settings.jellyfin.enabled {
        return Err("Enable Jellyfin before configuring a direct library folder".into());
    }
    for (label, path) in [
        ("directLibraryFolder", &settings.direct_library_folder),
        ("jellyfinLibraryFolder", &settings.jellyfin_library_folder),
    ] {
        absolute_or_empty(label, path)?;
        if !path.is_empty()
            && (std::path::Path::new(path).parent().is_none()
                || std::path::Path::new(path)
                    .components()
                    .any(|p| matches!(p, std::path::Component::ParentDir)))
        {
            return Err(format!(
                "{label} must name a library folder without traversal"
            ));
        }
    }
    Ok(())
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
