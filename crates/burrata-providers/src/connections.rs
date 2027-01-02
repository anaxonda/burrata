//! Persisted connection preferences and OS-keyring credentials.
use crate::lastfm_read;
use crate::playback_sources::ai_match::MatchingStatus;
use crate::storage::Store;
use burrata_core::models::AiMatchingSettings;
#[cfg(not(target_os = "android"))]
use keyring::Entry;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const KEYRING_SERVICE: &str = "burrata";
const SETTINGS_KEY: &str = "connections";
const AI_KEY: &str = "lyrics_translation";
pub const SYNCED_AI_URL: &str = "synced_ai_url";
const SESSION_ONLY_KEY: &str = "connections_session_only";
const CREDENTIAL_ERROR_TTL: Duration = Duration::from_secs(30);
const APPLICATION_CREDENTIALS: &[&str] = &[
    "slskd",
    "discogs",
    "lastfm",
    "acoustid",
    "lyrics_translation",
    "lidarr",
    "jellyfin_notify",
    "setlistfm",
];

/// Something that device sync shares changed on this device (a sign-in or credential was saved).
/// Device sync listens so it can seal the change for the group now instead of at the next tick.
/// A signal is addressed to one library (its store); key 0 reaches every listener (callers that
/// do not hold the store).
fn bus_for(key: usize) -> tokio::sync::watch::Sender<u64> {
    static BUS: std::sync::OnceLock<Mutex<HashMap<usize, tokio::sync::watch::Sender<u64>>>> =
        std::sync::OnceLock::new();
    let mut map = BUS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    map.entry(key)
        .or_insert_with(|| tokio::sync::watch::channel(0).0)
        .clone()
}

pub fn store_key(store: &Arc<Store>) -> usize {
    Arc::as_ptr(store) as usize
}

pub fn connections_changed() {
    bus_for(0).send_modify(|n| *n = n.wrapping_add(1));
}

pub fn connections_changed_for(store: &Arc<Store>) {
    bus_for(store_key(store)).send_modify(|n| *n = n.wrapping_add(1));
}

/// Receivers for this library's signals and the everyone signal.
pub fn watch_connections_changed(
    store: &Arc<Store>,
) -> (
    tokio::sync::watch::Receiver<u64>,
    tokio::sync::watch::Receiver<u64>,
) {
    (
        bus_for(store_key(store)).subscribe(),
        bus_for(0).subscribe(),
    )
}

pub fn reset_profile_credentials(
    store: &Store,
    default_profile: bool,
) -> Result<Vec<String>, String> {
    reset_credentials(
        store,
        default_profile.then_some(&OsCredentialStore as &dyn CredentialStore),
    )
}

/// Delete one OS keyring entry kept outside [`CredentialStore`]; whether it is gone.
#[cfg(not(target_os = "android"))]
pub fn delete_os_entry(service: &str, user: &str) -> bool {
    forbid_real_keyring_in_tests();
    matches!(
        Entry::new(service, user).and_then(|entry| entry.delete_credential()),
        Ok(()) | Err(keyring::Error::NoEntry)
    )
}

/// [`reset_profile_credentials`] for a host whose secrets are in its own store.
pub fn reset_credentials_in(
    store: &Store,
    credentials: &dyn CredentialStore,
) -> Result<Vec<String>, String> {
    reset_credentials(store, Some(credentials))
}

fn reset_credentials(
    store: &Store,
    keyring: Option<&dyn CredentialStore>,
) -> Result<Vec<String>, String> {
    let failed: Vec<&str> = if let Some(keyring) = keyring {
        APPLICATION_CREDENTIALS
            .iter()
            .copied()
            .filter(|provider| keyring.delete(provider).is_err())
            .collect()
    } else {
        APPLICATION_CREDENTIALS.to_vec()
    };
    if !failed.is_empty() {
        store.set_json_preference(SESSION_ONLY_KEY, &serde_json::json!(failed))?;
    }
    Ok(if keyring.is_some() && !failed.is_empty() {
        vec!["The system keyring could not remove every Burrata API credential. Burrata has disabled access to those entries. Unlock the keyring and remove Burrata's entries before reconnecting.".into()]
    } else {
        Vec::new()
    })
}

/// An in-memory credential store: what every test uses instead of the OS
/// keyring, so a test run can never read, overwrite or delete the saved
/// credentials of whoever runs it.
#[derive(Default)]
pub struct MemoryCredentialStore(Mutex<HashMap<String, String>>);

impl MemoryCredentialStore {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(provider).cloned())
    }
    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .insert(provider.into(), secret.into());
        Ok(())
    }
    fn delete(&self, provider: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(provider);
        Ok(())
    }
}

static MOCK_OS_KEYRING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For a test of the OS-keyring code itself: route every keyring entry to the
/// `keyring` crate's in-process mock, which never reaches the real keyring.
/// Without this, the OS store panics inside a test.
#[cfg(not(target_os = "android"))]
pub fn use_mock_os_keyring() {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    MOCK_OS_KEYRING.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether this process is a cargo test binary (unit or integration test).
/// Cargo names those `<name>-<16 hex digits>` (and, depending on its layout,
/// keeps them in `deps/`); no shipped or `cargo run` binary has either.
fn running_in_test_binary() -> bool {
    cfg!(test)
        || std::env::var_os("BURRATA_FORBID_OS_KEYRING").is_some()
        || std::env::current_exe().is_ok_and(|exe| is_cargo_test_binary(&exe))
}

fn is_cargo_test_binary(exe: &std::path::Path) -> bool {
    let hashed = exe
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('-'))
        .is_some_and(|(_, hash)| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    hashed
        || exe
            .parent()
            .and_then(|dir| dir.file_name())
            .is_some_and(|name| name == "deps")
}

/// A test must never touch the real OS keyring (it holds the runner's saved
/// credentials, and Secret Service lookups are slow and racy under load).
pub fn forbid_real_keyring_in_tests() {
    if !cfg!(target_os = "android")
        && running_in_test_binary()
        && !MOCK_OS_KEYRING.load(std::sync::atomic::Ordering::SeqCst)
    {
        panic!(
            "a test reached the real OS keyring: give it a MemoryCredentialStore \
             (DaemonConfig::credentials or ConnectionManager::with_keyring), or call \
             connections::use_mock_os_keyring() in a test of the keyring code itself"
        );
    }
}

pub trait CredentialStore: Send + Sync {
    fn get(&self, provider: &str) -> Result<Option<String>, String>;
    fn set(&self, provider: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, provider: &str) -> Result<(), String>;
}

/// The OS keyring (Keychain, Credential Manager, Secret Service) under the
/// `burrata` service. Other crates keep their own secrets here, for example the
/// desktop's device token for a remote Burrata server.
pub fn os_credential_store() -> Arc<dyn CredentialStore> {
    Arc::new(OsCredentialStore)
}

/// One OS keyring entry under another service name (the media-server passwords).
#[cfg(not(target_os = "android"))]
fn os_entry(service: &str, key: &str) -> Result<Entry, String> {
    forbid_real_keyring_in_tests();
    Entry::new(service, key).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn os_secret_get(service: &str, key: &str) -> Result<Option<String>, String> {
    match os_entry(service, key)?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(not(target_os = "android"))]
pub fn os_secret_set(service: &str, key: &str, secret: &str) -> Result<(), String> {
    os_entry(service, key)?
        .set_password(secret)
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn os_secret_delete(service: &str, key: &str) -> Result<(), String> {
    match os_entry(service, key)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

// Android has no OS keyring; no profile there is a desktop app's.
#[cfg(target_os = "android")]
pub fn os_secret_get(_: &str, _: &str) -> Result<Option<String>, String> {
    Ok(None)
}
#[cfg(target_os = "android")]
pub fn os_secret_set(_: &str, _: &str, _: &str) -> Result<(), String> {
    Err("No OS credential store on Android".into())
}
#[cfg(target_os = "android")]
pub fn os_secret_delete(_: &str, _: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_os = "android"))]
struct OsCredentialStore;

#[cfg(not(target_os = "android"))]
impl CredentialStore for OsCredentialStore {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        forbid_real_keyring_in_tests();
        let entry = Entry::new(KEYRING_SERVICE, provider).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        forbid_real_keyring_in_tests();
        Entry::new(KEYRING_SERVICE, provider)
            .map_err(|e| e.to_string())?
            .set_password(secret)
            .map_err(|e| e.to_string())
    }

    fn delete(&self, provider: &str) -> Result<(), String> {
        forbid_real_keyring_in_tests();
        let entry = Entry::new(KEYRING_SERVICE, provider).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Android has no desktop keyring (see the impl below). Formerly a 0600 JSON file inside the
/// app-private directory named by `BURRATA_FILES_DIR` (protected by the app
/// sandbox). A hardware-backed Keystore store can replace this via
/// `ConnectionManager::with_keyring` without touching callers.
#[cfg(target_os = "android")]
struct OsCredentialStore;

/// Android has no OS keyring and no plaintext fallback: the daemon's encrypted file store is
/// injected (`AutoCredentialStore`); a Keystore-backed store can replace it later.
#[cfg(target_os = "android")]
impl CredentialStore for OsCredentialStore {
    fn get(&self, _provider: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn set(&self, _provider: &str, _secret: &str) -> Result<(), String> {
        Err("No OS credential store on Android; the encrypted file store is used".to_string())
    }
    fn delete(&self, _provider: &str) -> Result<(), String> {
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlskdSettings {
    pub enabled: bool,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub downloads_path: String,
    #[serde(default)]
    pub download_subfolder: DownloadSubfolder,
}

/// Portable relative path sent to slskd, independent of the local mount.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct DownloadSubfolder(String);

impl TryFrom<String> for DownloadSubfolder {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        let invalid = "Use a relative slskd download subfolder without parent directories";
        if value.chars().any(char::is_control) || value.contains(':') {
            return Err(invalid.into());
        }
        let path = value.trim().replace('\\', "/");
        if path.starts_with('/') {
            return Err(invalid.into());
        }
        let mut parts = Vec::new();
        for part in path.split('/') {
            match part {
                "" | "." => continue,
                ".." => return Err(invalid.into()),
                _ if part.trim() != part || part.ends_with('.') => return Err(invalid.into()),
                _ => parts.push(part),
            }
        }
        Ok(Self(parts.join("/")))
    }
}

impl DownloadSubfolder {
    pub(crate) fn destination(&self, batch: &str) -> String {
        if self.0.is_empty() {
            batch.into()
        } else {
            format!("{}/{batch}", self.0)
        }
    }

    pub(crate) fn local_root(&self, root: &std::path::Path) -> Result<std::path::PathBuf, String> {
        burrata_core::safe_copy::directory(root, false)?;
        // slskd may own a read-only mount here. Validate every existing
        // component, but leave creation of a new subfolder to slskd.
        let mut path = root.to_owned();
        for component in self.0.split('/').filter(|s| !s.is_empty()) {
            path.push(component);
            match path.symlink_metadata() {
                Ok(metadata) if metadata.is_dir() => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(root.join(&self.0))
                }
                _ => return Err("Linked or invalid slskd download subfolder".into()),
            }
        }
        Ok(path)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LyricsTranslationProvider {
    #[default]
    OpenaiCompatible,
    GoogleFree,
    Auto,
    // Runtime only. Older readers must see GoogleFree, never an unknown provider.
    #[serde(skip)]
    AiThenGoogle,
}

/// Only service identity travels. No feature flags, language preferences or limits.
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AiService {
    provider: LyricsTranslationProvider,
    base_url: String,
    model: String,
    task_models: TaskModels,
}

impl From<&LyricsTranslationSettings> for AiService {
    fn from(s: &LyricsTranslationSettings) -> Self {
        Self {
            provider: s.provider,
            base_url: s.base_url.clone(),
            model: s.model.clone(),
            task_models: s.task_models.clone(),
        }
    }
}

/// What an AI request is for. All tasks share one connection; each may have its own model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiTask {
    LyricsTranslation,
    WordExplanations,
    SongMatching,
    /// Artist and song information, including "Ask AI".
    Information,
}

/// Models for single tasks. Empty means the main model.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskModels {
    pub lyrics_translation: String,
    pub word_explanations: String,
    pub song_matching: String,
    pub information: String,
}

/// "Write missing artist information with AI": only after the owner switched it on. A key entered
/// for lyrics translation is no consent to send anything else.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ArtistTexts {
    #[default]
    #[serde(alias = "auto")]
    Off,
    On,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LyricsTranslationSettings {
    #[serde(default)]
    pub provider: LyricsTranslationProvider,
    /// With GoogleFree only, try AI first for songs. Always serialize the
    /// flag so save_connections can type-check patches against the defaults.
    #[serde(default)]
    pub ai_first: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    /// What lyrics are translated into.
    #[serde(default)]
    pub target_language: String,
    #[serde(default)]
    pub task_models: TaskModels,
    #[serde(default)]
    pub artist_texts: ArtistTexts,
    /// What songs that are in that language already are translated into; none: the last one used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_language: Option<String>,
    /// The last other language that was chosen for a song.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_language: Option<String>,
}

/// A code such as fr or pt-BR.
fn is_language_code(language: &str) -> bool {
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or_default();
    language.len() <= 35
        && (2..=3).contains(&first.len())
        && first.bytes().all(|c| c.is_ascii_alphabetic())
        && parts.all(|part| {
            (2..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_alphanumeric())
        })
}

impl Default for LyricsTranslationSettings {
    fn default() -> Self {
        Self {
            provider: LyricsTranslationProvider::Auto,
            ai_first: false,
            enabled: true,
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "openai/gpt-6-luna".into(),
            target_language: "en".into(),
            second_language: None,
            last_language: None,
            task_models: TaskModels::default(),
            artist_texts: ArtistTexts::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectionSettings {
    pub slskd: SlskdSettings,
    pub discogs_enabled: bool,
    pub lastfm_enabled: bool,
    pub acoustid_enabled: bool,
    pub lyrics_translation: LyricsTranslationSettings,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            slskd: SlskdSettings::default(),
            discogs_enabled: true,
            lastfm_enabled: false,
            acoustid_enabled: false,
            lyrics_translation: LyricsTranslationSettings::default(),
        }
    }
}

#[derive(Clone)]
pub struct SlskdConnection {
    pub base_url: String,
    pub api_key: String,
    pub downloads_path: String,
    pub download_subfolder: DownloadSubfolder,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionUpdate {
    pub settings: ConnectionSettings,
    /// Empty string clears the saved secret. `None` leaves it unchanged.
    pub slskd_api_key: Option<String>,
    pub discogs_token: Option<String>,
    pub lastfm_api_key: Option<String>,
    #[serde(default)]
    pub acoustid_api_key: Option<String>,
    /// The user's own setlist.fm key; their terms do not allow a shared one.
    #[serde(default)]
    pub setlistfm_api_key: Option<String>,
    /// OpenAI-compatible lyrics translation key; never stored in SQLite/settings.
    #[serde(default)]
    pub lyrics_translation_api_key: Option<String>,
    /// When true, changed credentials are held only in memory for this run.
    #[serde(default)]
    pub session_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub present: bool,
    pub session_only: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    #[serde(default)]
    pub ai_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_matching_error: Option<String>,
    pub settings: ConnectionSettings,
    pub slskd_credential: CredentialStatus,
    pub discogs_credential: CredentialStatus,
    pub lastfm_credential: CredentialStatus,
    pub acoustid_credential: CredentialStatus,
    #[serde(default)]
    pub setlistfm_credential: CredentialStatus,
    /// A build-supplied application key is available; it is not a saved user credential.
    #[serde(default)]
    pub acoustid_builtin_key_available: bool,
    #[serde(default)]
    pub lyrics_translation_credential: CredentialStatus,
    /// True when the existing AI endpoint, model and credential can serve an
    /// explicit metadata-only context request, independently of translation policy.
    #[serde(default)]
    pub context_lookup_available: bool,
    #[serde(default)]
    pub word_explanation_available: bool,
    #[serde(default)]
    pub phrase_model_available: bool,
}

/// Avoid storing credentials in Settings or SQLite. Session credentials are an
/// explicit user choice and live only in this process.
pub struct ConnectionManager {
    store: Arc<Store>,
    ai_lock: Mutex<String>,
    matching: Mutex<Option<(String, AiMatchingSettings, Arc<MatchingStatus>)>>,
    session: Mutex<HashMap<String, String>>,
    keyring: Arc<dyn CredentialStore>,
    credential_errors: Mutex<HashMap<&'static str, CredentialErrorState>>,
    credential_error_ttl: Duration,
}

#[derive(Default)]
struct CredentialErrorState {
    generation: u64,
    failure: Option<(Instant, String)>,
}

impl ConnectionManager {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            matching: Mutex::default(),
            ai_lock: Mutex::new(uuid::Uuid::new_v4().to_string()),
            session: Mutex::new(HashMap::new()),
            // This crate's own tests never see the real keyring.
            keyring: if cfg!(test) {
                MemoryCredentialStore::new()
            } else {
                Arc::new(OsCredentialStore)
            },
            credential_errors: Mutex::new(HashMap::new()),
            credential_error_ttl: CREDENTIAL_ERROR_TTL,
        }
    }

    /// Injects the credential store; used by app-side tests.
    pub fn with_keyring(store: Arc<Store>, keyring: Arc<dyn CredentialStore>) -> Self {
        Self {
            store,
            matching: Mutex::default(),
            ai_lock: Mutex::new(uuid::Uuid::new_v4().to_string()),
            session: Mutex::new(HashMap::new()),
            keyring,
            credential_errors: Mutex::new(HashMap::new()),
            credential_error_ttl: CREDENTIAL_ERROR_TTL,
        }
    }

    pub fn settings(&self) -> Result<ConnectionSettings, String> {
        self.store
            .get_json_preference(SETTINGS_KEY)?
            .map(serde_json::from_value)
            .transpose()
            .map(|settings| settings.unwrap_or_default())
            .map_err(|e| e.to_string())
    }

    pub fn settings_with_revision(&self) -> Result<(ConnectionSettings, String), String> {
        let revision = self.ai_lock.lock().map_err(|e| e.to_string())?;
        Ok((self.settings()?, revision.clone()))
    }

    pub fn has_synced_ai_key(&self) -> Result<bool, String> {
        self.store.json_preference_exists(SYNCED_AI_URL)
    }

    // Late replies affect only the connection and matching policy that sent them.
    fn matching_locked(&self, revision: &str) -> Arc<MatchingStatus> {
        let policy = self
            .store
            .playback_settings()
            .unwrap_or_default()
            .ai_matching;
        let mut slot = self.matching.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((saved, settings, state)) = slot.as_ref() {
            if saved == revision && *settings == policy {
                return state.clone();
            }
        }
        let state = Arc::new(MatchingStatus::default());
        *slot = Some((revision.to_owned(), policy, state.clone()));
        state
    }

    pub(crate) fn matching_status(&self) -> Arc<MatchingStatus> {
        let revision = self.ai_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.matching_locked(&revision)
    }

    pub fn status(&self) -> Result<ConnectionStatus, String> {
        let revision = self.ai_lock.lock().map_err(|e| e.to_string())?;
        self.status_locked(&revision)
    }

    fn status_locked(&self, revision: &str) -> Result<ConnectionStatus, String> {
        let settings = self.settings()?;
        let context_configured =
            ai_context_settings_available(&settings.lyrics_translation, AiTask::Information);
        let word_configured =
            ai_context_settings_available(&settings.lyrics_translation, AiTask::WordExplanations);
        let translation_credential_visible = settings.lyrics_translation.enabled
            && (settings.lyrics_translation.provider != LyricsTranslationProvider::GoogleFree
                || settings.lyrics_translation.ai_first);
        let lyrics_credential =
            if context_configured || word_configured || translation_credential_visible {
                self.credential_status("lyrics_translation")
                    .unwrap_or_else(|error| CredentialStatus {
                        present: false,
                        session_only: false,
                        error: Some(error),
                    })
            } else {
                CredentialStatus::default()
            };
        let context_lookup_available = context_configured && lyrics_credential.present;
        Ok(ConnectionStatus {
            ai_revision: revision.to_owned(),
            ai_matching_error: self.matching_locked(revision).message(),
            slskd_credential: self.credential_status_if_enabled("slskd", settings.slskd.enabled),
            discogs_credential: self
                .credential_status_if_enabled("discogs", settings.discogs_enabled),
            lastfm_credential: self.credential_status_if_enabled("lastfm", settings.lastfm_enabled),
            acoustid_credential: self
                .credential_status_if_enabled("acoustid", settings.acoustid_enabled),
            setlistfm_credential: self.credential_status_if_enabled("setlistfm", true),
            acoustid_builtin_key_available: builtin_acoustid_key().is_some(),
            word_explanation_available: word_configured && lyrics_credential.present,
            phrase_model_available: translation_credential_visible
                && settings.lyrics_translation.provider != LyricsTranslationProvider::GoogleFree
                && lyrics_credential.present
                && ai_context_settings_available(
                    &settings.lyrics_translation,
                    AiTask::LyricsTranslation,
                ),
            lyrics_translation_credential: lyrics_credential,
            context_lookup_available,
            settings,
        })
    }

    fn ai_credential(
        &self,
        settings: &LyricsTranslationSettings,
    ) -> Result<Option<String>, String> {
        if self
            .store
            .get_json_preference(SYNCED_AI_URL)?
            .is_some_and(|url| url != settings.base_url.as_str())
        {
            return Ok(None);
        }
        self.credential(AI_KEY)
    }

    pub fn export_ai_key(&self) -> Result<Option<(String, serde_json::Value)>, String> {
        let _guard = self.ai_lock.lock().map_err(|e| e.to_string())?;
        // credential() prefers the live session value over the keyring.
        if self
            .session
            .lock()
            .map_err(|e| e.to_string())?
            .contains_key(AI_KEY)
        {
            return Ok(None);
        }
        let settings = self.settings()?.lyrics_translation;
        let Some(secret) = self
            .ai_credential(&settings)?
            .filter(|s| !s.trim().is_empty())
        else {
            return Ok(None);
        };
        let config = serde_json::to_value(AiService::from(&settings)).map_err(|e| e.to_string())?;
        Ok(Some((secret, config)))
    }

    pub fn import_ai_key(
        &self,
        secret: &str,
        config: &serde_json::Value,
    ) -> Result<&'static str, String> {
        let mut revision = self.ai_lock.lock().map_err(|e| e.to_string())?;
        let mut settings = self.settings()?;
        let ai = &mut settings.lyrics_translation;
        if AiService::from(&*ai) != AiService::from(&LyricsTranslationSettings::default())
            || self.credential(AI_KEY)?.is_some_and(|s| !s.is_empty())
        {
            return Ok("kept-existing");
        }
        let Ok(service) = serde_json::from_value::<AiService>(config.clone()) else {
            return Ok("unsupported");
        };
        if secret.trim().is_empty()
            || secret.len() > 4096
            || secret.chars().any(char::is_control)
            || service.base_url.trim().is_empty()
        {
            return Ok("rejected");
        }
        ai.enabled = false;
        ai.ai_first = false;
        ai.artist_texts = ArtistTexts::Off;
        ai.base_url = service.base_url;
        ai.model = service.model;
        ai.task_models = service.task_models;
        // GoogleFree normally skips endpoint validation, but this key is
        // also used by other tasks regardless of the translation provider.
        ai.provider = LyricsTranslationProvider::OpenaiCompatible;
        if ai.validate().is_err() {
            return Ok("rejected");
        }
        ai.provider = service.provider;
        let url = serde_json::Value::String(ai.base_url.clone());
        let value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
        // Stage the key behind the durable keyring suppression used for session
        // credentials. A crash or failed rollback cannot expose it to the old URL.
        let previous = self
            .store
            .get_json_preference(SESSION_ONLY_KEY)?
            .unwrap_or_else(|| serde_json::json!([]));
        let mut suppressed = previous.clone();
        let list = suppressed
            .as_array_mut()
            .ok_or("Invalid credential settings")?;
        list.retain(|v| v.as_str() != Some(AI_KEY));
        self.set_session_only_provider(AI_KEY, true)?;
        let result = self.keyring.set(AI_KEY, secret).and_then(|()| {
            self.store.activate_synced_ai(&[
                (SETTINGS_KEY.into(), value),
                (SESSION_ONLY_KEY.into(), suppressed),
                (SYNCED_AI_URL.into(), url),
            ])
        });
        if let Err(error) = result {
            if self.keyring.delete(AI_KEY).is_ok() {
                self.store
                    .set_json_preference(SESSION_ONLY_KEY, &previous)?;
            }
            return Err(error);
        }
        *revision = uuid::Uuid::new_v4().to_string();
        self.invalidate_credential_errors(Some(AI_KEY));
        connections_changed_for(&self.store);
        Ok("copied")
    }

    pub fn update(&self, update: ConnectionUpdate) -> Result<ConnectionStatus, String> {
        self.update_checked(update, None)
    }

    pub fn update_checked(
        &self,
        update: ConnectionUpdate,
        expected: Option<&str>,
    ) -> Result<ConnectionStatus, String> {
        let mut revision = self.ai_lock.lock().map_err(|e| e.to_string())?;
        if expected.is_some_and(|value| value != revision.as_str()) {
            return Err("AI settings changed. Reopen Connections and try again.".into());
        }
        let ai_changed = update.lyrics_translation_api_key.is_some()
            || update.settings.lyrics_translation != self.settings()?.lyrics_translation;
        update.settings.validate_lyrics_translation()?;
        if update.lyrics_translation_api_key.is_none()
            && self
                .store
                .get_json_preference(SYNCED_AI_URL)?
                .is_some_and(|url| url != update.settings.lyrics_translation.base_url.as_str())
        {
            return Err("Remove the synced AI key before changing the service address.".into());
        }
        if ai_changed {
            *revision = uuid::Uuid::new_v4().to_string();
        }
        for (provider, value) in [
            ("slskd", update.slskd_api_key),
            ("discogs", update.discogs_token),
            ("lastfm", update.lastfm_api_key),
            ("acoustid", update.acoustid_api_key),
            ("lyrics_translation", update.lyrics_translation_api_key),
            ("setlistfm", update.setlistfm_api_key),
        ] {
            if let Some(value) = value {
                self.save_credential(provider, &value, update.session_only)?;
            }
        }
        self.store.set_json_preference(
            SETTINGS_KEY,
            &serde_json::to_value(update.settings).map_err(|e| e.to_string())?,
        )?;
        self.invalidate_credential_errors(None);
        self.status_locked(&revision)
    }

    pub fn credential(&self, provider: &str) -> Result<Option<String>, String> {
        self.read_credential(provider, false)
    }

    fn invalidate_credential_errors(&self, username: Option<&'static str>) {
        let mut cache = self
            .credential_errors
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for state in cache.iter_mut().filter_map(|(name, state)| {
            (username.is_none() || username == Some(*name)).then_some(state)
        }) {
            state.generation = state.generation.wrapping_add(1);
            state.failure = None;
        }
    }

    fn read_credential(&self, provider: &str, refresh: bool) -> Result<Option<String>, String> {
        let username = credential_name(provider)?;
        if let Some(secret) = self
            .session
            .lock()
            .map_err(|e| e.to_string())?
            .get(username)
        {
            return Ok(Some(secret.clone()));
        }
        if self.is_session_only_provider(username)? {
            return Ok(None);
        }
        let generation = {
            let mut cache = self
                .credential_errors
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = cache.entry(username).or_default();
            if refresh {
                state.generation = state.generation.wrapping_add(1);
                state.failure = None;
            } else {
                if let Some((until, error)) = &state.failure {
                    if *until > Instant::now() {
                        return Err(error.clone());
                    }
                }
            }
            state.generation
        };
        let result = self.keyring.get(username).map_err(|error| {
            format!("Cannot read {provider} credential from the system keyring: {error}")
        });
        let mut cache = self
            .credential_errors
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let state = cache.entry(username).or_default();
        if state.generation == generation {
            state.failure = result
                .as_ref()
                .err()
                .map(|error| (Instant::now() + self.credential_error_ttl, error.clone()));
        }
        result
    }

    pub fn set_credential(
        &self,
        provider: &str,
        secret: &str,
        session_only: bool,
    ) -> Result<(), String> {
        let mut revision = self.ai_lock.lock().map_err(|e| e.to_string())?;
        if provider == AI_KEY {
            *revision = uuid::Uuid::new_v4().to_string();
        }
        self.save_credential(provider, secret, session_only)
    }

    fn save_credential(
        &self,
        provider: &str,
        secret: &str,
        session_only: bool,
    ) -> Result<(), String> {
        let username = credential_name(provider)?;
        self.invalidate_credential_errors(Some(username));
        let result = self.write_credential(provider, username, secret, session_only);
        self.invalidate_credential_errors(Some(username));
        if result.is_ok() && provider == AI_KEY {
            self.store
                .change_json_preferences(&[], &[SYNCED_AI_URL.into()])?;
        }
        if result.is_ok() && !session_only {
            connections_changed_for(&self.store);
        }
        result
    }

    fn write_credential(
        &self,
        provider: &str,
        username: &str,
        secret: &str,
        session_only: bool,
    ) -> Result<(), String> {
        if secret.is_empty() {
            self.session
                .lock()
                .map_err(|e| e.to_string())?
                .remove(username);
            if let Err(error) = self.keyring.delete(username) {
                // Suppress any old persistent credential even if the keyring is
                // locked; never fall back to it on the next app launch.
                self.set_session_only_provider(username, true)?;
                return Err(error);
            }
            self.set_session_only_provider(username, false)?;
            return Ok(());
        }
        if session_only {
            // Persist only a non-secret suppression marker so an older saved
            // token cannot silently return after this temporary token expires.
            self.set_session_only_provider(username, true)?;
            self.session
                .lock()
                .map_err(|e| e.to_string())?
                .insert(username.into(), secret.into());
            // Session mode must work when the keyring is unavailable. Clear an
            // older saved credential when possible; the in-memory value wins.
            let _ = self.keyring.delete(username);
        } else {
            self.keyring.set(username, secret).map_err(|e| {
                format!("Cannot save {provider} credential to the system keyring: {e}")
            })?;
            self.session
                .lock()
                .map_err(|e| e.to_string())?
                .remove(username);
            self.set_session_only_provider(username, false)?;
        }
        Ok(())
    }

    pub fn credential_status(&self, provider: &str) -> Result<CredentialStatus, String> {
        let username = credential_name(provider)?;
        if self
            .session
            .lock()
            .map_err(|e| e.to_string())?
            .contains_key(username)
        {
            return Ok(CredentialStatus {
                present: true,
                session_only: true,
                error: None,
            });
        }
        if self.is_session_only_provider(username)? {
            return Ok(CredentialStatus {
                present: false,
                session_only: true,
                error: None,
            });
        }
        match self.read_credential(provider, true) {
            Ok(secret) => Ok(CredentialStatus {
                present: secret.is_some(),
                session_only: false,
                error: None,
            }),
            Err(error) => Ok(CredentialStatus {
                present: false,
                session_only: false,
                error: Some(error),
            }),
        }
    }

    fn credential_status_if_enabled(&self, provider: &str, enabled: bool) -> CredentialStatus {
        if !enabled {
            return CredentialStatus::default();
        }
        self.credential_status(provider)
            .unwrap_or_else(|error| CredentialStatus {
                present: false,
                session_only: false,
                error: Some(error),
            })
    }

    fn is_session_only_provider(&self, provider: &str) -> Result<bool, String> {
        let providers = self
            .store
            .get_json_preference(SESSION_ONLY_KEY)?
            .unwrap_or_else(|| serde_json::json!([]));
        Ok(providers
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(provider))))
    }

    fn set_session_only_provider(&self, provider: &str, enabled: bool) -> Result<(), String> {
        let mut providers = self
            .store
            .get_json_preference(SESSION_ONLY_KEY)?
            .unwrap_or_else(|| serde_json::json!([]))
            .as_array()
            .cloned()
            .unwrap_or_default();
        providers.retain(|item| item.as_str() != Some(provider));
        if enabled {
            providers.push(serde_json::Value::String(provider.into()));
        }
        self.store
            .set_json_preference(SESSION_ONLY_KEY, &serde_json::Value::Array(providers))
    }

    pub fn slskd(&self) -> Result<Option<SlskdConnection>, String> {
        let settings = self.settings()?.slskd;
        if !settings.enabled {
            return Ok(None);
        }
        let parsed = url::Url::parse(settings.base_url.trim())
            .map_err(|_| "slskd URL must be a valid HTTP(S) URL".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(
                "slskd URL must be an HTTP(S) base URL without credentials or query parameters"
                    .into(),
            );
        }
        let api_key = self
            .credential("slskd")?
            .ok_or("Enter a slskd API key in Connections")?;
        Ok(Some(SlskdConnection {
            base_url: settings.base_url.trim().trim_end_matches('/').into(),
            api_key,
            downloads_path: settings.downloads_path,
            download_subfolder: settings.download_subfolder,
        }))
    }

    pub fn lyrics_translation(&self) -> Result<Option<LyricsTranslationConnection>, String> {
        self.lyrics_translation_with_provider(None, false)
    }

    pub fn lyrics_translation_using_fallback(
        &self,
    ) -> Result<Option<LyricsTranslationConnection>, String> {
        self.song_translation(true)
    }

    /// Only whole-song translation opts into AI first. Phrase and word requests
    /// use lyrics_translation(), which sees the free provider alone.
    pub fn song_translation(
        &self,
        fallback: bool,
    ) -> Result<Option<LyricsTranslationConnection>, String> {
        self.lyrics_translation_with_provider(
            fallback.then_some(LyricsTranslationProvider::OpenaiCompatible),
            true,
        )
    }

    /// AI context explicitly reuses the configured endpoint/model/key regardless of
    /// the lyrics translation enabled switch or its selected provider.
    pub fn media_context_connection(&self) -> Result<LyricsTranslationConnection, String> {
        self.ai_request(AiTask::Information, true)
    }

    /// Only the explicit “Explain with AI” action uses this path.
    pub fn explain_word_connection(&self) -> Result<LyricsTranslationConnection, String> {
        self.ai_request(AiTask::WordExplanations, true)
    }

    /// The one AI connection with the model chosen for `task`.
    pub fn ai_connection(&self, task: AiTask) -> Result<LyricsTranslationConnection, String> {
        self.ai_request(task, false)
    }

    fn ai_request(
        &self,
        task: AiTask,
        explicit: bool,
    ) -> Result<LyricsTranslationConnection, String> {
        let _guard = self.ai_lock.lock().map_err(|e| e.to_string())?;
        let settings = self
            .settings()
            .map_err(|_| "[settings_unavailable] Could not read AI context settings")?
            .lyrics_translation;
        // A queued match (including look-ahead) can still have a policy
        // captured before import. Recheck local consent with the key locked.
        if !explicit && self.has_synced_ai_key()? {
            let enabled = match task {
                AiTask::SongMatching => self.store.settings()?.ai_matching.enabled,
                AiTask::Information => settings.artist_texts == ArtistTexts::On,
                AiTask::WordExplanations => false,
                AiTask::LyricsTranslation => settings.enabled,
            };
            if !enabled {
                return Err("[not_configured] This AI feature is off".into());
            }
        }
        if !ai_context_settings_available(&settings, task) {
            return Err(
                "[not_configured] Set an HTTPS API endpoint and model in Connections for AI context lookup".into(),
            );
        }
        let api_key = self
            .ai_credential(&settings)
            .map_err(|_| "[settings_unavailable] Could not read AI credentials")?
            .filter(|value| !value.trim().is_empty())
            .ok_or("[not_configured] Add an API key in Connections for AI context lookup")?;
        Ok(LyricsTranslationConnection {
            provider: LyricsTranslationProvider::OpenaiCompatible,
            model: settings.model_for(task).to_owned(),
            base_url: settings.base_url,
            target_language: settings.target_language,
            api_key,
        })
    }

    fn lyrics_translation_with_provider(
        &self,
        provider: Option<LyricsTranslationProvider>,
        song: bool,
    ) -> Result<Option<LyricsTranslationConnection>, String> {
        let _guard = self.ai_lock.lock().map_err(|e| e.to_string())?;
        let mut settings = self.settings()?.lyrics_translation;
        if !settings.enabled {
            return Ok(None);
        }
        if song && settings.ai_first && settings.provider == LyricsTranslationProvider::GoogleFree {
            // Manual fallback is Google only, even when an AI key is present.
            settings.validate()?;
            if provider.is_none() {
                settings.provider = LyricsTranslationProvider::AiThenGoogle;
            }
        } else {
            if let Some(provider) = provider {
                settings.provider = provider;
            }
            settings.validate()?;
        }
        let api_key = if settings.provider == LyricsTranslationProvider::GoogleFree {
            String::new()
        } else {
            if matches!(
                settings.provider,
                LyricsTranslationProvider::Auto | LyricsTranslationProvider::AiThenGoogle
            ) {
                // An unavailable optional keyring must not prevent free translation.
                self.ai_credential(&settings)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            } else {
                self.ai_credential(&settings)?
                    .ok_or("Enter a translation API key in Connections")?
            }
        };
        Ok(Some(LyricsTranslationConnection {
            provider: settings.provider,
            model: settings.model_for(AiTask::LyricsTranslation).to_owned(),
            base_url: settings.base_url,
            target_language: settings.target_language,
            api_key,
        }))
    }
}

fn ai_context_settings_available(settings: &LyricsTranslationSettings, task: AiTask) -> bool {
    let base_url = settings.base_url.trim();
    let model = settings.model_for(task);
    if base_url.is_empty()
        || base_url.len() > 512
        || model.is_empty()
        || model.len() > 128
        || base_url.chars().any(char::is_control)
        || model.chars().any(char::is_control)
    {
        return false;
    }
    let Ok(url) = url::Url::parse(base_url) else {
        return false;
    };
    let loopback_http = url.scheme() == "http"
        && url
            .host_str()
            .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1"));
    (url.scheme() == "https" || loopback_http)
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

#[derive(Clone)]
pub struct LyricsTranslationConnection {
    pub provider: LyricsTranslationProvider,
    pub base_url: String,
    pub model: String,
    pub target_language: String,
    pub api_key: String,
}

impl LyricsTranslationConnection {
    /// For one request into another language than the one in the settings.
    pub fn into_language(mut self, language: Option<&str>) -> Result<Self, String> {
        if let Some(language) = language {
            if !is_language_code(language) {
                return Err("targetLanguage must be a language code such as fr or pt-BR".into());
            }
            self.target_language = language.to_owned();
        }
        Ok(self)
    }

    /// GPT-6 Luna on OpenRouter answers without reasoning; other models refuse that option.
    pub(crate) fn skips_reasoning(&self) -> bool {
        self.model == "openai/gpt-6-luna"
            && url::Url::parse(&self.base_url)
                .is_ok_and(|url| url.host_str() == Some("openrouter.ai"))
    }
}

impl ConnectionSettings {
    pub fn validate_lyrics_translation(&self) -> Result<(), String> {
        self.lyrics_translation.validate()
    }
}

impl LyricsTranslationSettings {
    /// The model `task` uses: its own, or the main one.
    pub fn model_for(&self, task: AiTask) -> &str {
        let own = match task {
            AiTask::LyricsTranslation => &self.task_models.lyrics_translation,
            AiTask::WordExplanations => &self.task_models.word_explanations,
            AiTask::SongMatching => &self.task_models.song_matching,
            AiTask::Information => &self.task_models.information,
        };
        match own.trim() {
            "" => self.model.trim(),
            own => own,
        }
    }

    fn validate(&self) -> Result<(), String> {
        let models = &self.task_models;
        if [
            &models.lyrics_translation,
            &models.word_explanations,
            &models.song_matching,
            &models.information,
        ]
        .iter()
        .any(|model| model.trim().len() > 128 || model.chars().any(char::is_control))
        {
            return Err("A model name for one of the AI tasks is too long".into());
        }
        let base_url = self.base_url.trim();
        let model = self.model.trim();
        let language = self.target_language.trim();
        if base_url.len() > 512
            || model.len() > 128
            || language.len() > 80
            || [base_url, model, language]
                .iter()
                .any(|value| value.chars().any(char::is_control))
        {
            return Err("Lyrics translation settings exceed their limits".into());
        }
        if [&self.second_language, &self.last_language]
            .into_iter()
            .flatten()
            .any(|language| !is_language_code(language))
        {
            return Err("Choose the second translation language from the list".into());
        }
        if matches!(
            self.provider,
            LyricsTranslationProvider::GoogleFree | LyricsTranslationProvider::Auto
        ) {
            if self.enabled && !is_language_code(language) {
                return Err(
                    "For Google Translate, use a language code such as en, fr, es, or pt-BR".into(),
                );
            }
            if self.provider == LyricsTranslationProvider::GoogleFree && !self.ai_first {
                return Ok(());
            }
        }
        if !base_url.is_empty() {
            let parsed = url::Url::parse(base_url).map_err(|_| {
                "Translation base URL must be an HTTPS API URL or loopback HTTP URL"
            })?;
            let loopback_http = parsed.scheme() == "http"
                && parsed.host_str().is_some_and(|host| {
                    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
                });
            if (parsed.scheme() != "https" && !loopback_http)
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err("Translation base URL must use HTTPS, or HTTP on loopback, without credentials or query parameters".into());
            }
        }
        if self.enabled
            && self.provider == LyricsTranslationProvider::OpenaiCompatible
            && (base_url.is_empty()
                || self.model_for(AiTask::LyricsTranslation).is_empty()
                || language.is_empty())
        {
            return Err(
                "Set a translation API URL, model, and target language before enabling translation"
                    .into(),
            );
        }
        Ok(())
    }
}

fn credential_name(provider: &str) -> Result<&'static str, String> {
    match provider {
        "slskd" => Ok("slskd"),
        "discogs" => Ok("discogs"),
        "lastfm" => Ok("lastfm"),
        "acoustid" => Ok("acoustid"),
        "setlistfm" => Ok("setlistfm"),
        "lyrics_translation" => Ok("lyrics_translation"),
        "lidarr" => Ok("lidarr"),
        "jellyfin_notify" => Ok("jellyfin_notify"),
        _ => Err("Unknown credential provider".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_discogs_is_enabled_by_default_and_respects_explicit_opt_out() {
        assert!(ConnectionSettings::default().discogs_enabled);
        let legacy: ConnectionSettings = serde_json::from_str("{}").unwrap();
        assert!(legacy.discogs_enabled);
        let opted_out: ConnectionSettings =
            serde_json::from_str(r#"{"discogsEnabled":false}"#).unwrap();
        assert!(!opted_out.discogs_enabled);
    }

    struct FailingKeyring;
    impl CredentialStore for FailingKeyring {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Err("keyring locked".into())
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            Err("keyring locked".into())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("keyring locked".into())
        }
    }

    #[test]
    fn cargo_test_binaries_are_recognized_and_shipped_ones_are_not() {
        use std::path::Path;
        for test in [
            "/t/debug/deps/one_path-32325fcd0d287d91",
            "/t/debug/build/burrata-daemon/32325fcd0d287d91/out/one_path-32325fcd0d287d91",
            "/t/debug/deps/anything",
        ] {
            assert!(is_cargo_test_binary(Path::new(test)), "{test}");
        }
        for shipped in [
            "/t/debug/burrata-daemon",
            "/usr/bin/burrata",
            "/opt/burrata-app/burrata",
        ] {
            assert!(!is_cargo_test_binary(Path::new(shipped)), "{shipped}");
        }
    }

    #[test]
    fn the_os_keyring_store_refuses_to_run_in_a_test() {
        let result = std::panic::catch_unwind(|| OsCredentialStore.get("anything"));
        assert!(
            result.is_err(),
            "the real keyring must be unreachable from tests"
        );
    }

    #[derive(Default)]
    struct MemoryKeyring(Mutex<HashMap<String, String>>);
    impl CredentialStore for MemoryKeyring {
        fn get(&self, provider: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(provider).cloned())
        }
        fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .insert(provider.into(), secret.into());
            Ok(())
        }
        fn delete(&self, provider: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(provider);
            Ok(())
        }
    }

    #[derive(Default)]
    struct CountingKeyring {
        failed: std::sync::atomic::AtomicBool,
        reads: std::sync::atomic::AtomicUsize,
        inner: MemoryKeyring,
    }

    impl CredentialStore for CountingKeyring {
        fn get(&self, username: &str) -> Result<Option<String>, String> {
            use std::sync::atomic::Ordering::SeqCst;
            self.reads.fetch_add(1, SeqCst);
            if self.failed.load(SeqCst) {
                Err("keyring locked".into())
            } else {
                self.inner.get(username)
            }
        }
        fn set(&self, username: &str, secret: &str) -> Result<(), String> {
            self.inner.set(username, secret)
        }
        fn delete(&self, username: &str) -> Result<(), String> {
            self.inner.delete(username)
        }
    }

    #[test]
    fn credential_errors_are_cached_until_refresh_or_provider_update() {
        use std::sync::atomic::Ordering::SeqCst;
        let root = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&root.path().join("library.sqlite")).unwrap());
        let keyring = Arc::new(CountingKeyring::default());
        let mut manager = ConnectionManager::with_keyring(store, keyring.clone());
        keyring.failed.store(true, SeqCst);
        assert!(manager.credential("discogs").is_err());
        assert!(manager.credential("discogs").is_err());
        assert_eq!(keyring.reads.load(SeqCst), 1);
        assert!(manager.credential("lastfm").is_err());
        assert_eq!(keyring.reads.load(SeqCst), 2);
        keyring.failed.store(false, SeqCst);
        assert!(!manager.credential_status("discogs").unwrap().present);
        assert_eq!(manager.credential("discogs").unwrap(), None);
        assert_eq!(manager.credential("discogs").unwrap(), None);
        assert_eq!(keyring.reads.load(SeqCst), 5);
        manager.set_credential("lastfm", "fixture", false).unwrap();
        assert_eq!(
            manager.credential("lastfm").unwrap().as_deref(),
            Some("fixture")
        );

        manager.credential_error_ttl = Duration::ZERO;
        keyring.failed.store(true, SeqCst);
        assert!(manager.credential("discogs").is_err());
        keyring.failed.store(false, SeqCst);
        assert_eq!(manager.credential("discogs").unwrap(), None);
    }

    #[test]
    fn slow_keyring_failure_cannot_override_a_replaced_credential() {
        use std::sync::mpsc::{channel, Receiver, Sender};
        struct DelayedKeyring {
            first_read: Mutex<Option<(Sender<()>, Receiver<()>)>>,
            inner: MemoryKeyring,
        }
        impl CredentialStore for DelayedKeyring {
            fn get(&self, username: &str) -> Result<Option<String>, String> {
                let first_read = self.first_read.lock().unwrap().take();
                if let Some((started, finish)) = first_read {
                    started.send(()).unwrap();
                    finish.recv_timeout(Duration::from_secs(5)).unwrap();
                    return Err("earlier keyring read failed".into());
                }
                self.inner.get(username)
            }
            fn set(&self, username: &str, secret: &str) -> Result<(), String> {
                self.inner.set(username, secret)
            }
            fn delete(&self, username: &str) -> Result<(), String> {
                self.inner.delete(username)
            }
        }

        let root = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&root.path().join("library.sqlite")).unwrap());
        let (started, started_rx) = channel();
        let (finish, finish_rx) = channel();
        let keyring = Arc::new(DelayedKeyring {
            first_read: Mutex::new(Some((started, finish_rx))),
            inner: MemoryKeyring::default(),
        });
        let manager = Arc::new(ConnectionManager::with_keyring(store, keyring));
        let reader = {
            let manager = manager.clone();
            std::thread::spawn(move || manager.credential("discogs"))
        };
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        manager
            .set_credential("discogs", "replacement", false)
            .unwrap();
        finish.send(()).unwrap();
        assert!(reader.join().unwrap().is_err());
        assert_eq!(
            manager.credential("discogs").unwrap().as_deref(),
            Some("replacement")
        );
    }

    #[test]
    fn factory_reset_scopes_deletion_and_suppresses_unremoved_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let keyring = Arc::new(MemoryKeyring::default());
        keyring.set("discogs", "recorded-token").unwrap();
        keyring.set("unrelated", "keep").unwrap();
        let manager = ConnectionManager::with_keyring(store.clone(), keyring.clone());
        assert!(reset_credentials(&store, None).unwrap().is_empty());
        assert_eq!(
            keyring.get("discogs").unwrap().as_deref(),
            Some("recorded-token")
        );
        assert_eq!(manager.credential("discogs").unwrap(), None);
        assert_eq!(
            reset_credentials(&store, Some(&FailingKeyring))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(manager.credential("discogs").unwrap(), None);
        assert!(reset_credentials(&store, Some(keyring.as_ref()))
            .unwrap()
            .is_empty());
        assert_eq!(keyring.get("discogs").unwrap(), None);
        assert_eq!(keyring.get("unrelated").unwrap().as_deref(), Some("keep"));
    }

    #[test]
    fn download_subfolder_is_portable_and_relative() {
        for bad in [
            "/root",
            r"\root",
            r"\\host\share",
            "C:/tmp",
            "C:tmp",
            "..",
            "a/../b",
            r"a\..\b",
            "a/.. /b",
            "a\0b",
        ] {
            assert!(
                DownloadSubfolder::try_from(bad.to_owned()).is_err(),
                "{bad:?}"
            );
        }
        let legacy: SlskdSettings = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert_eq!(legacy.download_subfolder.destination("id"), "id");
        let folder = DownloadSubfolder::try_from(r"test\\./albums//".to_owned()).unwrap();
        assert_eq!(folder.destination("id"), "test/albums/id");
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            folder.local_root(root.path()).unwrap(),
            root.path().join("test/albums")
        );
        assert!(!root.path().join("test").exists());
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.path().join("test")).unwrap();
            assert!(folder.local_root(root.path()).is_err());
        }
    }

    #[test]
    fn explicit_session_secret_works_when_keyring_fails_and_suppresses_stale_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let manager = ConnectionManager::with_keyring(store.clone(), Arc::new(FailingKeyring));
        manager
            .set_credential("slskd", "temporary-secret", true)
            .unwrap();
        assert_eq!(
            manager.credential("slskd").unwrap().as_deref(),
            Some("temporary-secret")
        );
        let status = manager.credential_status("slskd").unwrap();
        assert!(status.present && status.session_only);
        let serialized = serde_json::to_string(&status).unwrap();
        assert!(!serialized.contains("temporary-secret"));
        drop(manager);

        let after_restart = ConnectionManager::with_keyring(store, Arc::new(FailingKeyring));
        assert_eq!(after_restart.credential("slskd").unwrap(), None);
        let status = after_restart.credential_status("slskd").unwrap();
        assert!(!status.present && status.session_only);
    }

    #[test]
    fn lyrics_translation_secret_uses_keyring_and_status_never_serializes_it() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let keyring = Arc::new(MemoryKeyring::default());
        let manager = ConnectionManager::with_keyring(store.clone(), keyring.clone());
        let mut settings = ConnectionSettings::default();
        settings.lyrics_translation = LyricsTranslationSettings {
            provider: LyricsTranslationProvider::OpenaiCompatible,
            enabled: true,
            base_url: "https://api.example.test/v1".into(),
            model: "translate-model".into(),
            target_language: "fr".into(),
            ..Default::default()
        };
        let status = manager
            .update(ConnectionUpdate {
                settings,
                lyrics_translation_api_key: Some("translation-secret".into()),
                ..ConnectionUpdate::default()
            })
            .unwrap();
        assert!(status.lyrics_translation_credential.present);
        assert!(!status.lyrics_translation_credential.session_only);
        assert!(!serde_json::to_string(&status)
            .unwrap()
            .contains("translation-secret"));
        assert!(!store
            .get_json_preference(SETTINGS_KEY)
            .unwrap()
            .unwrap()
            .to_string()
            .contains("translation-secret"));
        assert_eq!(
            keyring.get("lyrics_translation").unwrap().as_deref(),
            Some("translation-secret")
        );
        let connection = manager.lyrics_translation().unwrap().unwrap();
        assert_eq!(connection.model, "translate-model");
        assert_eq!(connection.target_language, "fr");
        assert_eq!(connection.api_key, "translation-secret");
    }

    #[test]
    fn explicit_context_lookup_uses_existing_ai_config_independent_of_translation_policy() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let keyring = Arc::new(MemoryKeyring::default());
        let manager = ConnectionManager::with_keyring(store, keyring);
        let settings = ConnectionSettings {
            lyrics_translation: LyricsTranslationSettings {
                provider: LyricsTranslationProvider::GoogleFree,
                enabled: false,
                base_url: "https://api.example.test/v1".into(),
                model: "context-model".into(),
                target_language: "en".into(),
                ..Default::default()
            },
            ..ConnectionSettings::default()
        };
        let status = manager
            .update(ConnectionUpdate {
                settings,
                lyrics_translation_api_key: Some("test-context-key".into()),
                ..ConnectionUpdate::default()
            })
            .unwrap();
        assert!(!status.settings.lyrics_translation.enabled);
        assert_eq!(
            status.settings.lyrics_translation.provider,
            LyricsTranslationProvider::GoogleFree
        );
        assert!(status.lyrics_translation_credential.present);
        assert!(status.context_lookup_available);
        let connection = manager.media_context_connection().unwrap();
        assert_eq!(
            connection.provider,
            LyricsTranslationProvider::OpenaiCompatible
        );
        assert_eq!(connection.model, "context-model");
        assert_eq!(connection.api_key, "test-context-key");
        assert!(!serde_json::to_string(&status)
            .unwrap()
            .contains("test-context-key"));
    }

    #[test]
    fn each_ai_task_uses_its_own_model_or_the_main_one() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        // Settings saved by an older version have no task models.
        store
            .set_json_preference(
                SETTINGS_KEY,
                &serde_json::json!({"lyricsTranslation":{"provider":"openaiCompatible","enabled":true,
                    "baseUrl":"https://api.example.test/v1","model":"main","targetLanguage":"en"}}),
            )
            .unwrap();
        let manager = ConnectionManager::with_keyring(store, Arc::new(MemoryKeyring::default()));
        let mut settings = manager.settings().unwrap();
        for task in [
            AiTask::LyricsTranslation,
            AiTask::WordExplanations,
            AiTask::SongMatching,
            AiTask::Information,
        ] {
            assert_eq!(settings.lyrics_translation.model_for(task), "main");
        }
        assert_eq!(settings.lyrics_translation.artist_texts, ArtistTexts::Off);
        for (saved, wanted) in [("auto", ArtistTexts::Off), ("on", ArtistTexts::On)] {
            let read: LyricsTranslationSettings =
                serde_json::from_value(serde_json::json!({"artistTexts":saved})).unwrap();
            assert_eq!(read.artist_texts, wanted);
        }
        settings.lyrics_translation.task_models.song_matching = " matcher ".into();
        settings.lyrics_translation.task_models.lyrics_translation = "translator".into();
        let update = |settings: &ConnectionSettings| ConnectionUpdate {
            settings: settings.clone(),
            lyrics_translation_api_key: Some("task-key".into()),
            ..ConnectionUpdate::default()
        };
        let status = manager.update(update(&settings)).unwrap();
        assert!(!serde_json::to_string(&status).unwrap().contains("task-key"));
        let model = |task| manager.ai_connection(task).unwrap().model;
        assert_eq!(model(AiTask::SongMatching), "matcher");
        assert_eq!(model(AiTask::Information), "main");
        assert_eq!(manager.media_context_connection().unwrap().model, "main");
        assert_eq!(
            manager.lyrics_translation().unwrap().unwrap().model,
            "translator"
        );
        settings.lyrics_translation.task_models.information = "x".repeat(129);
        assert!(manager.update(update(&settings)).is_err());
    }

    #[test]
    fn context_lookup_availability_requires_endpoint_model_and_credential() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let manager = ConnectionManager::with_keyring(store, Arc::new(MemoryKeyring::default()));
        let mut settings = ConnectionSettings::default();
        settings.lyrics_translation.enabled = false;
        settings.lyrics_translation.provider = LyricsTranslationProvider::GoogleFree;
        settings.lyrics_translation.base_url = "https://api.example.test/v1".into();
        settings.lyrics_translation.model = "context-model".into();
        manager
            .update(ConnectionUpdate {
                settings,
                ..ConnectionUpdate::default()
            })
            .unwrap();
        assert!(!manager.status().unwrap().context_lookup_available);
        assert!(manager
            .media_context_connection()
            .err()
            .unwrap()
            .starts_with("[not_configured]"));
    }

    #[test]
    fn google_lyrics_translation_needs_no_key_and_preserves_legacy_provider() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
        );
        let manager = ConnectionManager::with_keyring(store, Arc::new(MemoryKeyring::default()));
        let mut settings = ConnectionSettings::default();
        settings.lyrics_translation = LyricsTranslationSettings {
            provider: LyricsTranslationProvider::GoogleFree,
            enabled: true,
            target_language: "fr".into(),
            ..Default::default()
        };
        let status = manager
            .update(ConnectionUpdate {
                settings,
                ..Default::default()
            })
            .unwrap();
        assert!(!status.lyrics_translation_credential.present);
        let connection = manager.lyrics_translation().unwrap().unwrap();
        assert_eq!(connection.provider, LyricsTranslationProvider::GoogleFree);
        assert!(connection.api_key.is_empty());
        let legacy: LyricsTranslationSettings = serde_json::from_value(serde_json::json!({"enabled":true,"baseUrl":"https://api.example/v1","model":"model","targetLanguage":"French"})).unwrap();
        assert_eq!(legacy.provider, LyricsTranslationProvider::OpenaiCompatible);
        assert!(legacy.validate().is_ok());
        let mut free = LyricsTranslationSettings {
            provider: LyricsTranslationProvider::GoogleFree,
            enabled: true,
            target_language: "French".into(),
            ..Default::default()
        };
        assert!(free.validate().is_err());
        free.target_language = "pt-BR".into();
        assert!(free.validate().is_ok());
        // Settings from before there was a second language stay as they were.
        assert_eq!(
            (&legacy.second_language, &legacy.last_language),
            (&None, &None)
        );
        let kept = serde_json::to_value(&legacy).unwrap();
        assert!(kept.get("secondLanguage").is_none() && kept.get("lastLanguage").is_none());
        free.second_language = Some("sv".into());
        free.last_language = Some("fr".into());
        assert!(free.validate().is_ok());
        let kept: LyricsTranslationSettings =
            serde_json::from_value(serde_json::to_value(&free).unwrap()).unwrap();
        assert_eq!(kept, free);
        free.last_language = Some("fr\nx".into());
        assert!(free.validate().is_err());
    }

    #[test]
    fn explicit_translation_fallback_reads_saved_key_without_changing_free_provider() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("fallback.sqlite")).unwrap(),
        );
        let manager = ConnectionManager::with_keyring(store, Arc::new(MemoryKeyring::default()));
        let mut settings = ConnectionSettings::default();
        settings.lyrics_translation = LyricsTranslationSettings {
            provider: LyricsTranslationProvider::GoogleFree,
            enabled: true,
            base_url: "https://api.example/v1".into(),
            model: "configured-model".into(),
            target_language: "en".into(),
            ..Default::default()
        };
        manager
            .update(ConnectionUpdate {
                settings,
                lyrics_translation_api_key: Some("saved-fallback-test-key".into()),
                ..ConnectionUpdate::default()
            })
            .unwrap();
        assert!(manager
            .lyrics_translation()
            .unwrap()
            .unwrap()
            .api_key
            .is_empty());
        let fallback = manager
            .lyrics_translation_using_fallback()
            .unwrap()
            .unwrap();
        assert_eq!(
            fallback.provider,
            LyricsTranslationProvider::OpenaiCompatible
        );
        assert_eq!(fallback.api_key, "saved-fallback-test-key");
        let mut settings = manager.settings().unwrap();
        settings.lyrics_translation.ai_first = true;
        let mut wire = serde_json::to_value(&settings.lyrics_translation).unwrap();
        assert_eq!(wire["provider"], "googleFree");
        assert_eq!(
            wire.as_object_mut().unwrap().remove("aiFirst"),
            Some(serde_json::json!(true))
        );
        // An older reader ignores the extra flag and can use only Google.
        let old: LyricsTranslationSettings = serde_json::from_value(wire).unwrap();
        assert!(!old.ai_first);
        assert_eq!(old.provider, LyricsTranslationProvider::GoogleFree);
        let status = manager
            .update(ConnectionUpdate {
                settings,
                ..Default::default()
            })
            .unwrap();
        assert!(!status.phrase_model_available);
        let song = manager.song_translation(false).unwrap().unwrap();
        assert_eq!(song.provider, LyricsTranslationProvider::AiThenGoogle);
        assert_eq!(song.api_key, "saved-fallback-test-key");
        for free in [manager.lyrics_translation(), manager.song_translation(true)] {
            let free = free.unwrap().unwrap();
            assert_eq!(free.provider, LyricsTranslationProvider::GoogleFree);
            assert!(free.api_key.is_empty());
        }
        assert_eq!(
            manager.settings().unwrap().lyrics_translation.provider,
            LyricsTranslationProvider::GoogleFree
        );
    }

    #[test]
    fn lyrics_translation_settings_allow_https_or_loopback_http_only() {
        let good = [
            "https://api.example.test/v1",
            "http://localhost:1234/v1",
            "http://127.0.0.1:1234/v1",
        ];
        for base_url in good {
            let settings = LyricsTranslationSettings {
                provider: LyricsTranslationProvider::OpenaiCompatible,
                enabled: true,
                base_url: base_url.into(),
                model: "model".into(),
                target_language: "en".into(),
                ..Default::default()
            };
            assert!(settings.validate().is_ok(), "{base_url}");
        }
        for base_url in [
            "http://example.test/v1",
            "file:///tmp/api",
            "https://user:secret@example.test/v1",
            "https://example.test/v1?token=secret",
        ] {
            let settings = LyricsTranslationSettings {
                provider: LyricsTranslationProvider::OpenaiCompatible,
                enabled: true,
                base_url: base_url.into(),
                model: "model".into(),
                target_language: "en".into(),
                ..Default::default()
            };
            assert!(settings.validate().is_err(), "{base_url}");
        }
    }
}

/// Import the user's existing OneTagger Discogs token without exposing it to the UI.
pub fn import_onetagger_discogs(
    manager: &ConnectionManager,
    session_only: bool,
) -> Result<ConnectionStatus, String> {
    let path = dirs::config_dir()
        .ok_or("Cannot locate application settings")?
        .join("onetagger/settings.json");
    let metadata = std::fs::metadata(&path)
        .map_err(|_| "OneTagger settings were not found on this computer")?;
    if metadata.len() > 4 * 1024 * 1024 {
        return Err("OneTagger settings exceed the size limit".into());
    }
    let value: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&path).map_err(|_| "Cannot read OneTagger settings")?,
    )
    .map_err(|_| "Cannot parse OneTagger settings")?;
    let token = value
        .pointer("/ui/autoTaggerConfig/custom/discogs/token")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or("OneTagger has no saved Discogs token")?;
    let (mut settings, revision) = manager.settings_with_revision()?;
    settings.discogs_enabled = true;
    manager.update_checked(
        ConnectionUpdate {
            settings,
            discogs_token: Some(token.to_owned()),
            session_only,
            ..ConnectionUpdate::default()
        },
        Some(&revision),
    )
}

/// AcoustID key for lookups: the user's own key from Connections when set,
/// otherwise the application key embedded at build time (if any).
pub fn effective_acoustid_key(user_key: Option<&str>) -> Option<String> {
    user_key
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .or_else(builtin_acoustid_key)
}

/// The application AcoustID key embedded at build time, if the build had one.
pub fn builtin_acoustid_key() -> Option<String> {
    crate::tools::builtin_acoustid_key()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod acoustid_key_tests {
    #[test]
    fn user_key_overrides_the_built_in_application_key() {
        assert_eq!(
            super::effective_acoustid_key(Some(" userkey123 ")).as_deref(),
            Some("userkey123")
        );
        // Blank user keys fall back to whatever the build embedded (possibly none).
        assert_eq!(
            super::effective_acoustid_key(Some("  ")),
            super::builtin_acoustid_key()
        );
        assert_eq!(
            super::effective_acoustid_key(None),
            super::builtin_acoustid_key()
        );
    }
}

/// Check every enabled source connection (slskd, Discogs, Last.fm) with its
/// saved credential. Results carry a message only, never a credential.
/// Shared by the Connections page and the `test_connections` tool.
pub async fn test_connections(manager: &ConnectionManager) -> Result<serde_json::Value, String> {
    let mut results = Vec::new();
    let settings = manager.settings()?;
    if settings.slskd.enabled {
        let result = match manager.slskd() {
            Ok(Some(config)) => {
                match crate::slskd::SlskdClient::new(&config.base_url, &config.api_key) {
                    Ok(client) => client.check_connection().await,
                    Err(error) => Err(error),
                }
            }
            Ok(None) => Err("slskd is not configured".into()),
            Err(error) => Err(error),
        };
        results.push(serde_json::json!({"provider":"slskd","available":result.is_ok(),"message":result.err().unwrap_or_else(|| "Connected; completed files will use the configured local folder.".into())}));
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("Burrata/0.1")
        .build()
        .map_err(|e| e.to_string())?;
    for (provider, enabled) in [
        ("discogs", settings.discogs_enabled),
        ("lastfm", settings.lastfm_enabled),
    ] {
        if !enabled {
            continue;
        }
        let result: Result<(), String> = async {
            let credential = manager
                .credential(provider)?
                .ok_or_else(|| format!("Configure a {provider} credential first"))?;
            let request = if provider == "discogs" {
                http.get("https://api.discogs.com/oauth/identity")
                    .header("Authorization", format!("Discogs token={credential}"))
            } else {
                http.get("https://ws.audioscrobbler.com/2.0/").query(&[
                    ("method", "artist.getInfo"),
                    ("artist", "Daft Punk"),
                    ("format", "json"),
                    ("api_key", credential.as_str()),
                ])
            };
            let response = request
                .send()
                .await
                .map_err(|_| format!("Could not reach {provider}; check the connection"))?;
            check_source_response(provider, response).await
        }
        .await;
        results.push(serde_json::json!({"provider":provider,"available":result.is_ok(),"message":result.err().unwrap_or_else(|| "Connected".into())}));
    }
    if results.is_empty() {
        results.push(serde_json::json!({"provider":"Sources","available":false,"message":"Enable and save a source connection first."}));
    }
    Ok(serde_json::Value::Array(results))
}

async fn check_source_response(
    provider: &str,
    mut response: reqwest::Response,
) -> Result<(), String> {
    let status = response.status();
    if !status.is_success() {
        if provider == "lastfm"
            && status == reqwest::StatusCode::FORBIDDEN
            && lastfm_read::read_error_code(&mut response).await
                == Some(lastfm_read::PRO_REQUIRED_CODE)
        {
            return Err(lastfm_read::PRO_REQUIRED.into());
        }
        return Err(format!(
            "{provider} rejected the request (HTTP {})",
            status.as_u16()
        ));
    }
    let lastfm_json = provider == "lastfm" && lastfm_read::supports_json(&response);
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| format!("{provider} returned an invalid response"))?;
    if lastfm_json && lastfm_read::error_code(&body) == Some(lastfm_read::PRO_REQUIRED_CODE) {
        return Err(lastfm_read::PRO_REQUIRED.into());
    }
    if body.get("error").is_some() {
        return Err(format!("{provider} rejected the API key"));
    }
    Ok(())
}

#[cfg(test)]
mod lastfm_connection_test {
    use super::*;

    #[tokio::test]
    async fn lastfm_connection_reports_only_verified_pro_required_errors() {
        let pro = r#"{"error":33,"message":"synthetic-fixture-key at https://fixture.invalid/"}"#;
        let generic = "lastfm rejected the request (HTTP 403)";
        for (status, media, body, expected) in [
            (
                403,
                "application/json; charset=UTF-8",
                pro,
                Some(lastfm_read::PRO_REQUIRED),
            ),
            (
                200,
                "application/json",
                pro,
                Some(lastfm_read::PRO_REQUIRED),
            ),
            (403, "text/html", pro, Some(generic)),
            (
                404,
                "application/json",
                pro,
                Some("lastfm rejected the request (HTTP 404)"),
            ),
            (
                403,
                "application/json",
                r#"{"error":9,"message":"Pro Required"}"#,
                Some(generic),
            ),
            (403, "application/json", r#"{"error":"33"}"#, Some(generic)),
            (403, "application/json", r#"{"error":33"#, Some(generic)),
            (
                200,
                "application/json",
                r#"{"error":9}"#,
                Some("lastfm rejected the API key"),
            ),
            (200, "application/json", r#"{"artist":{}}"#, None),
        ] {
            let response = lastfm_read::fixture_response(status, media, body).await;
            assert_eq!(
                check_source_response("lastfm", response)
                    .await
                    .err()
                    .as_deref(),
                expected
            );
        }
        let oversized = format!("{pro}{}", " ".repeat(4096));
        let response = lastfm_read::fixture_response(403, "application/json", &oversized).await;
        assert_eq!(
            check_source_response("lastfm", response).await.unwrap_err(),
            generic
        );
        let response = lastfm_read::fixture_response(403, "application/json", pro).await;
        assert_eq!(
            check_source_response("discogs", response)
                .await
                .unwrap_err(),
            "discogs rejected the request (HTTP 403)"
        );
    }
}
