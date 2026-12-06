//! Authenticated, loopback-only automation API. The MCP wire protocol lives in the
//! companion bridge; this module exposes a small JSON tool-call transport.
use crate::{
    acquisition::{AcquisitionManager, AcquisitionProvider},
    analysis::AnalysisManager,
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistService},
    connections::ConnectionManager,
    discovery::{DiscoveryRequest, DiscoveryService},
    models::*,
    playback::PlaybackService,
    playback_history::{PlaybackHistory, PlaybackHistorySearchOptions},
    Store,
};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager};
use tokio::sync::oneshot;
use uuid::Uuid;

const PERMISSIONS_KEY: &str = "automation.permissions.v1";
const IDEMPOTENCY_KEY: &str = "automation.idempotency.v1";
const MAX_PAGE: usize = 100;
const AUTOMATION_REQUEST_BODY_LIMIT: usize =
    crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 64 * 1024;
const WEBVIEW_STEREO_DIAGNOSTIC_ENV: &str = "BURRATA_WEBVIEW_STEREO_DIAGNOSTIC";
const WEBVIEW_STEREO_DIAGNOSTIC_MAX_SECONDS: u64 = 2;
const PRIVATE_QUALIFICATION_PULSE_SERVER: &str =
    "unix:/tmp/burrata-first-four-private-audio-v1/runtime/pulse/native";
const DISCOVERY_SOURCE_IDS: &[&str] = &[
    "library",
    "musicbrainz",
    "deezer",
    "itunes",
    "discogs",
    "youtube",
    "youtube-music",
    "soundcloud",
    "bandcamp",
    "soulseek",
    "monochrome",
    "spotify",
];
const SEARCH_UI_SOURCE_IDS: &[&str] = &[
    "all",
    "merged",
    "library",
    "musicbrainz",
    "deezer",
    "itunes",
    "discogs",
    "youtube",
    "youtube-music",
    "soundcloud",
    "bandcamp",
    "soulseek",
    "monochrome",
    "spotify",
];
const SEARCH_UI_KINDS: &[&str] = &[
    "all",
    "tracks",
    "artists",
    "albums",
    "videos",
    "playlists",
    "profiles",
    "channels",
];
const SEARCH_UI_ERROR_CODES: &[&str] = &[
    "no_sources",
    "source_unavailable",
    "request_failed",
    "cancelled",
    "invalid_request",
];
const MAX_SEARCH_UI_RESULT_COUNT: u64 = 10_000;
const UI_NAVIGATION_VIEWS: &[&str] = &[
    "library",
    "favorites",
    "history",
    "downloads",
    "settings",
    "radio",
];

const UI_SETTINGS_CATEGORIES: &[&str] = &[
    "general",
    "playback",
    "library",
    "downloads",
    "connections",
    "integrations",
    "advanced",
];

/// Settings-search result targets (`target` in src/lib/settings-search.ts)
/// and their categories. A test keeps this list equal to the frontend's.
const UI_SETTINGS_SEARCH_TARGETS: &[(&str, &str)] = &[
    ("appearance-theme", "general"),
    ("provider-counts-setting", "general"),
    ("compact-playback-setting", "general"),
    ("search-suggestions-setting", "general"),
    ("preferred-streaming-source", "playback"),
    ("recording-matching", "playback"),
    ("crossfade-settings", "playback"),
    ("soft-next-setting", "playback"),
    ("soft-track-selection-setting", "playback"),
    ("loudness-title", "playback"),
    ("auto-preview-setting", "playback"),
    ("radio-recognition-setting", "playback"),
    ("radio-on-click-setting", "playback"),
    ("radio-history-setting", "playback"),
    ("playback-startup-timeout", "playback"),
    ("playlist-source-preference-setting", "playback"),
    ("radio-source-preparation-setting", "playback"),
    ("loudness-idle-setting", "playback"),
    ("open-song-source-settings", "playback"),
    ("audio-analysis-settings", "playback"),
    ("playlist-settings-title", "library"),
    ("playlist-mirroring-setting", "library"),
    ("playlist-export-settings", "library"),
    ("group-unspecified-release-types-setting", "library"),
    ("library-catalog-filter-setting", "library"),
    ("playlist-shortcuts-settings", "library"),
    ("dj-xml-settings", "library"),
    ("history-mirror-settings-title", "library"),
    ("playlist-enrichment-setting", "library"),
    ("playlist-folders-title", "library"),
    ("backup-settings", "library"),
    ("music-directory-setting", "downloads"),
    ("download-layout-setting", "downloads"),
    ("preferred-download-source", "downloads"),
    ("allow-lossy-setting", "downloads"),
    ("embed-lyrics-setting", "downloads"),
    ("autotag-title", "downloads"),
    ("autotag-shazam-setting", "downloads"),
    ("soulseek-policy-settings", "downloads"),
    ("remote-account-title", "connections"),
    ("subsonic-settings", "connections"),
    ("jellyfin-settings", "connections"),
    ("ai-connection", "connections"),
    ("lyrics-translation-connection", "connections"),
    ("soulseek-connection", "connections"),
    ("discogs-connection", "connections"),
    ("lastfm-connection", "connections"),
    ("acoustid-connection", "connections"),
    ("credential-session-setting", "connections"),
    ("connections-advanced", "connections"),
    ("browser-companion-title", "integrations"),
    ("assistant-settings-title", "integrations"),
    ("assistant-permissions-settings", "integrations"),
    ("release-setup-title", "advanced"),
    ("playback-diagnostics-settings", "advanced"),
    ("tool-setup-title", "advanced"),
];

/// Library tabs automation can open, by internal id. "composers" is the
/// visible name of the "works" tab.
const UI_LIBRARY_TABS: &[&str] = &["tracks", "artists", "albums", "works", "bookmarks"];

fn library_tab_id(value: &str) -> Option<&'static str> {
    match value {
        "composers" => Some("works"),
        other => UI_LIBRARY_TABS.iter().copied().find(|tab| *tab == other),
    }
}

/// A composer or work key of the classical library index, or a composer
/// name: plain bounded text.
fn library_classical_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= 300 && !text.chars().any(char::is_control))
        .map(str::to_owned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ComposerTarget {
    Key(String),
    Name(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayerPanel {
    NowPlaying,
    NowPlayingDetails,
    Lyrics,
    Queue,
    Info,
    Closed,
}

impl PlayerPanel {
    fn as_str(self) -> &'static str {
        match self {
            Self::NowPlaying => "now-playing",
            Self::NowPlayingDetails => "now-playing-details",
            Self::Lyrics => "lyrics",
            Self::Queue => "queue",
            Self::Info => "info",
            Self::Closed => "closed",
        }
    }
}

/// Optional Discography filters applied after the artist's Discography section opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DiscographyOptions {
    kind: Option<String>,
    source: Option<String>,
    shared: Option<bool>,
    sort: Option<String>,
}
impl DiscographyOptions {
    fn is_empty(&self) -> bool {
        self.kind.is_none() && self.source.is_none() && self.shared.is_none() && self.sort.is_none()
    }
    fn to_value(&self) -> Value {
        let mut map = serde_json::Map::new();
        if let Some(kind) = &self.kind {
            map.insert("type".into(), json!(kind));
        }
        if let Some(source) = &self.source {
            map.insert("source".into(), json!(source));
        }
        if let Some(shared) = self.shared {
            map.insert("shared".into(), json!(shared));
        }
        if let Some(sort) = &self.sort {
            map.insert("sort".into(), json!(sort));
        }
        Value::Object(map)
    }
}

/// Public artist-page section names and the page's internal section ids.
const UI_ARTIST_SECTIONS: [(&str, &str); 6] = [
    ("overview", "overview"),
    ("discography", "releases"),
    ("tracks", "tracks"),
    ("collaborations", "collaborations"),
    ("local", "local"),
    ("history", "history"),
];

fn parse_discography_options(value: &Value) -> Result<DiscographyOptions, ToolError> {
    let object = value
        .as_object()
        .ok_or_else(|| ToolError::bad("discography must be an object"))?;
    let mut options = DiscographyOptions::default();
    for (key, value) in object {
        match key.as_str() {
            "type" => {
                let kind = value
                    .as_str()
                    .filter(|kind| matches!(*kind, "albums" | "eps" | "singles" | "all"))
                    .ok_or_else(|| {
                        ToolError::bad("discography.type must be albums, eps, singles or all")
                    })?;
                options.kind = Some(kind.to_owned());
            }
            "source" => {
                let source = value
                    .as_str()
                    .filter(|source| {
                        !source.is_empty()
                            && source.len() <= 64
                            && source.bytes().all(|byte| {
                                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                            })
                    })
                    .ok_or_else(|| {
                        ToolError::bad("discography.source must be a provider id or all")
                    })?;
                options.source = Some(source.to_owned());
            }
            "shared" => {
                options.shared = Some(
                    value
                        .as_bool()
                        .ok_or_else(|| ToolError::bad("discography.shared must be a boolean"))?,
                );
            }
            "sort" => {
                let sort = value
                    .as_str()
                    .filter(|sort| matches!(*sort, "newest" | "oldest" | "title"))
                    .ok_or_else(|| {
                        ToolError::bad("discography.sort must be newest, oldest or title")
                    })?;
                options.sort = Some(sort.to_owned());
            }
            _ => return Err(ToolError::bad("discography has an unsupported option")),
        }
    }
    let shared_source_conflict = match (options.shared, options.source.as_deref()) {
        (Some(true), Some(source)) => source != "all",
        (Some(false), Some(source)) => source == "all",
        _ => false,
    };
    if shared_source_conflict {
        return Err(ToolError::bad(
            "discography.shared conflicts with discography.source",
        ));
    }
    Ok(options)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UiNavigationTarget {
    View(String),
    LibraryTab(String),
    LibraryComposer(ComposerTarget),
    LibraryWork(String),
    SettingsCategory(String),
    /// A settings-search target id and its category.
    SettingsTarget(String, String),
    SettingsControl(String),
    SpotifyArtist(String),
    CatalogArtist(ArtistRef, String, DiscographyOptions),
    CatalogRelease(ArtistRef, ArtistRef),
    SpotifyProfile(String),
    SpotifyPlaylist(String),
    LocalPlaylist(String),
    HistoryDirection(String),
}
impl UiNavigationTarget {
    fn kind(&self) -> &'static str {
        match self {
            Self::View(_)
            | Self::LibraryTab(_)
            | Self::LibraryComposer(_)
            | Self::LibraryWork(_)
            | Self::SettingsCategory(_)
            | Self::SettingsTarget(_, _)
            | Self::SettingsControl(_) => "view",
            Self::SpotifyArtist(_) => "spotify_artist",
            Self::CatalogArtist(_, _, _) => "catalog_artist",
            Self::CatalogRelease(_, _) => "catalog_release",
            Self::SpotifyProfile(_) => "spotify_profile",
            Self::SpotifyPlaylist(_) => "spotify_playlist",
            Self::HistoryDirection(_) => "history",
            Self::LocalPlaylist(_) => "local_playlist",
        }
    }
    fn ack_key(&self) -> &str {
        match self {
            Self::View(view) => view,
            Self::LibraryTab(_) | Self::LibraryComposer(_) | Self::LibraryWork(_) => "library",
            Self::CatalogArtist(artist, _, _) => &artist.id,
            Self::CatalogRelease(_, release) => &release.id,
            Self::SettingsCategory(_) | Self::SettingsTarget(_, _) | Self::SettingsControl(_) => {
                "settings"
            }
            Self::SpotifyArtist(id)
            | Self::SpotifyProfile(id)
            | Self::SpotifyPlaylist(id)
            | Self::HistoryDirection(id) => id,
            Self::LocalPlaylist(id) => id,
        }
    }
    fn payload(&self) -> Value {
        match self {
            Self::View(view) => json!({"kind":"view","view":view}),
            Self::LibraryTab(tab) => json!({"kind":"view","view":"library","libraryTab":tab}),
            Self::LibraryComposer(ComposerTarget::Key(key)) => {
                json!({"kind":"view","view":"library","libraryTab":"works","composerKey":key})
            }
            Self::LibraryComposer(ComposerTarget::Name(name)) => {
                json!({"kind":"view","view":"library","libraryTab":"works","composerName":name})
            }
            Self::LibraryWork(key) => {
                json!({"kind":"view","view":"library","libraryTab":"works","workKey":key})
            }
            Self::SettingsCategory(category) => {
                json!({"kind":"view","view":"settings","settingsCategory":category})
            }
            Self::SettingsTarget(target, category) => json!({
                "kind":"view","view":"settings","settingsCategory":category,"settingsTarget":target
            }),
            Self::SettingsControl(control) => json!({
                "kind":"view","view":"settings","settingsCategory":"playback","settingsControl":control
            }),
            Self::SpotifyArtist(id) => json!({"kind":"spotify_artist","spotifyArtistId":id}),
            Self::CatalogArtist(artist, section, discography) => {
                let mut payload = json!({"kind":"catalog_artist","catalogArtist":artist,"catalogArtistSection":section});
                if !discography.is_empty() {
                    payload["discography"] = discography.to_value();
                }
                payload
            }
            Self::CatalogRelease(artist, release) => {
                json!({"kind":"catalog_release","catalogArtist":artist,"catalogRelease":release})
            }
            Self::SpotifyProfile(id) => json!({"kind":"spotify_profile","spotifyProfileId":id}),
            Self::SpotifyPlaylist(id) => json!({"kind":"spotify_playlist","spotifyPlaylistId":id}),
            Self::HistoryDirection(direction) => {
                json!({"kind":"history","historyDirection":direction})
            }
            Self::LocalPlaylist(id) => json!({"kind":"local_playlist","collectionId":id}),
        }
    }
}
fn parse_ui_navigation_request(arguments: &Value) -> Result<UiNavigationTarget, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("UI navigation arguments must be an object"))?;
    if object.contains_key("catalogRelease")
        || object.contains_key("catalogArtist") && object.contains_key("catalogRelease")
    {
        if object.len() != 2
            || !object.contains_key("catalogArtist")
            || !object.contains_key("catalogRelease")
        {
            return Err(ToolError::bad(
                "Catalog release navigation requires only artist and release identities",
            ));
        }
        let artist = parse_catalog_release_identity(&object["catalogArtist"], false)?;
        let release = parse_catalog_release_identity(&object["catalogRelease"], true)?;
        if artist.provider != release.provider {
            return Err(ToolError::bad(
                "Catalog artist and release providers must match",
            ));
        }
        return Ok(UiNavigationTarget::CatalogRelease(artist, release));
    }
    if object.contains_key("catalogArtist")
        || object.contains_key("catalogArtistSection")
        || object.contains_key("section")
        || object.contains_key("discography")
    {
        if !object.keys().all(|key| {
            matches!(
                key.as_str(),
                "catalogArtist" | "catalogArtistSection" | "section" | "discography"
            )
        }) {
            return Err(ToolError::bad(
                "Catalog artist navigation accepts only an artist, optional section and optional discography filters",
            ));
        }
        if object.contains_key("catalogArtistSection") && object.contains_key("section") {
            return Err(ToolError::bad(
                "Use either section or catalogArtistSection, not both",
            ));
        }
        let artist = object
            .get("catalogArtist")
            .and_then(Value::as_object)
            .filter(|artist| artist.len() == 2)
            .ok_or_else(|| ToolError::bad("Catalog artist requires only provider and id"))?;
        let provider = artist.get("provider").and_then(Value::as_str).unwrap_or("");
        let id = artist.get("id").and_then(Value::as_str).unwrap_or("");
        let valid = match provider {
            "musicbrainz" => {
                id.len() == 36
                    && Uuid::parse_str(id)
                        .is_ok_and(|value| value.to_string() == id.to_ascii_lowercase())
            }
            "discogs" => id
                .parse::<u64>()
                .is_ok_and(|value| value > 0 && value.to_string() == id),
            "youtube-music" => crate::youtube_music::catalog::valid_artist_id(id),
            "bandcamp" => crate::bandcamp_artist_http::native_artist_origin(id).is_some(),
            _ => false,
        };
        if !valid {
            return Err(ToolError::bad("Catalog artist identity is invalid"));
        }
        let discography = match object.get("discography") {
            None => DiscographyOptions::default(),
            Some(value) => parse_discography_options(value)?,
        };
        let section: &str = match (object.get("catalogArtistSection"), object.get("section")) {
            (None, None) if !discography.is_empty() => "releases",
            (None, None) => "overview",
            (Some(Value::String(section)), None)
                if matches!(section.as_str(), "overview" | "releases" | "tracks") =>
            {
                section.as_str()
            }
            (None, Some(Value::String(section))) => UI_ARTIST_SECTIONS
                .iter()
                .find(|(public, _)| *public == section.as_str())
                .map(|(_, internal)| *internal)
                .ok_or_else(|| ToolError::bad("Artist section is unsupported"))?,
            _ => return Err(ToolError::bad("Catalog artist section is unsupported")),
        };
        if !discography.is_empty() && section != "releases" {
            return Err(ToolError::bad(
                "discography filters require the discography section",
            ));
        }
        return Ok(UiNavigationTarget::CatalogArtist(
            ArtistRef {
                provider: provider.into(),
                id: id.into(),
            },
            section.into(),
            discography,
        ));
    }
    if let Some(target) = object.get("settingsTarget") {
        let (target, category) = target
            .as_str()
            .and_then(|target| {
                UI_SETTINGS_SEARCH_TARGETS
                    .iter()
                    .find(|(id, _)| *id == target)
            })
            .ok_or_else(|| ToolError::bad("settingsTarget must be a settings-search target id"))?;
        let consistent = object.iter().all(|(key, value)| match key.as_str() {
            "settingsTarget" => true,
            "view" => value.as_str() == Some("settings"),
            "settingsCategory" => value.as_str() == Some(*category),
            _ => false,
        });
        if !consistent {
            return Err(ToolError::bad(
                "settingsTarget accepts only view=settings and its own settingsCategory",
            ));
        }
        return Ok(UiNavigationTarget::SettingsTarget(
            (*target).to_owned(),
            (*category).to_owned(),
        ));
    }
    let classical = ["composerKey", "composerName", "workKey"]
        .into_iter()
        .filter(|key| object.contains_key(*key))
        .collect::<Vec<_>>();
    if !classical.is_empty() {
        let consistent = classical.len() == 1
            && object.iter().all(|(key, value)| match key.as_str() {
                "composerKey" | "composerName" | "workKey" => true,
                "view" => value.as_str() == Some("library"),
                "libraryTab" => value.as_str().and_then(library_tab_id) == Some("works"),
                _ => false,
            });
        if !consistent {
            return Err(ToolError::bad(
                "Use exactly one of composerKey, composerName or workKey, with only view=library and libraryTab=composers",
            ));
        }
        let key = classical[0];
        let value = library_classical_text(&object[key]).ok_or_else(|| {
            ToolError::bad("Composer and work targets must be 1 to 300 characters of text")
        })?;
        return Ok(match key {
            "composerKey" => UiNavigationTarget::LibraryComposer(ComposerTarget::Key(value)),
            "composerName" => UiNavigationTarget::LibraryComposer(ComposerTarget::Name(value)),
            _ => UiNavigationTarget::LibraryWork(value),
        });
    }
    if let Some(category) = object.get("settingsCategory") {
        if object.len() == 3
            && object.get("view").and_then(Value::as_str) == Some("settings")
            && category.as_str() == Some("playback")
            && object.get("settingsControl").and_then(Value::as_str)
                == Some("playbackStartupTimeout")
        {
            return Ok(UiNavigationTarget::SettingsControl(
                "playbackStartupTimeout".into(),
            ));
        }
        if object.len() == 2 && object.get("view").and_then(Value::as_str) == Some("settings") {
            if let Some(category) = category
                .as_str()
                .filter(|category| UI_SETTINGS_CATEGORIES.contains(category))
            {
                return Ok(UiNavigationTarget::SettingsCategory(category.to_owned()));
            }
        }
        return Err(ToolError::bad(
            "A supported settingsCategory requires only view=settings",
        ));
    }
    if object.contains_key("settingsControl") {
        return Err(ToolError::bad(
            "A supported settingsControl requires view=settings and settingsCategory=playback",
        ));
    }
    if let Some(tab) = object.get("libraryTab") {
        if object.len() == 2 && object.get("view").and_then(Value::as_str) == Some("library") {
            if let Some(tab) = tab.as_str().and_then(library_tab_id) {
                return Ok(UiNavigationTarget::LibraryTab(tab.to_owned()));
            }
        }
        return Err(ToolError::bad(
            "A supported libraryTab requires only view=library",
        ));
    }
    if object.len() != 1 {
        return Err(ToolError::bad("UI navigation accepts exactly one target"));
    }
    if let Some(id) = object.get("collectionId").and_then(Value::as_str) {
        if id.len() <= 300
            && !id.is_empty()
            && id.chars().all(|c| !c.is_control())
            && !matches!(id, "favorites" | "history")
        {
            return Ok(UiNavigationTarget::LocalPlaylist(id.to_owned()));
        }
    }
    if let Some(view) = object.get("view").and_then(Value::as_str) {
        if UI_NAVIGATION_VIEWS.contains(&view) {
            return Ok(UiNavigationTarget::View(view.to_owned()));
        }
        return Err(ToolError::bad("UI view is unsupported"));
    }
    if let Some(id) = object.get("spotifyArtistId").and_then(Value::as_str) {
        if id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Ok(UiNavigationTarget::SpotifyArtist(id.to_owned()));
        }
    }
    if let Some(id) = object.get("spotifyPlaylistId").and_then(Value::as_str) {
        if id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Ok(UiNavigationTarget::SpotifyPlaylist(id.to_owned()));
        }
    }
    if let Some(direction) = object.get("historyDirection").and_then(Value::as_str) {
        if matches!(direction, "back" | "forward") {
            return Ok(UiNavigationTarget::HistoryDirection(direction.to_owned()));
        }
    }
    if let Some(id) = object.get("spotifyProfileId").and_then(Value::as_str) {
        let request = crate::remote_playlists::SpotifyProfileInspectionRequest {
            owner_id: id.to_owned(),
            offset: None,
            limit: None,
            mode: None,
            playlist_limit: None,
        };
        // Only a canonical ID is a UI target; URLs and encoded alternatives are not targets.
        if !id.contains("://")
            && request
                .normalized_owner_id()
                .is_ok_and(|normalized| normalized == id)
        {
            return Ok(UiNavigationTarget::SpotifyProfile(id.to_owned()));
        }
    }
    Err(ToolError::bad("UI navigation target is invalid"))
}
fn sanitize_navigation_timings(timings: &Value) -> Option<Value> {
    let object = timings.as_object().filter(|object| object.len() == 3)?;
    let clock_mark = |key| {
        object
            .get(key)?
            .as_f64()
            .filter(|value| value.is_finite() && (0.0..=9_007_199_254_740_991.0).contains(value))
    };
    let route_start = clock_mark("routeStartMs")?;
    let first_content = clock_mark("firstContentMs")?;
    let settled = clock_mark("settledMs")?;
    (route_start <= first_content && first_content <= settled).then(|| {
        json!({
            "routeStartMs": route_start,
            "firstContentMs": first_content,
            "settledMs": settled,
        })
    })
}

fn sanitize_ui_navigation_completion(
    expected: &UiNavigationTarget,
    destination: &str,
    status: &str,
) -> Result<Value, String> {
    if expected.ack_key() != destination || !matches!(status, "complete" | "failed" | "cancelled") {
        return Err("UI navigation response did not match the request".into());
    }
    let mut result =
        json!({"status":status,"targetKind":expected.kind(),"destination":expected.ack_key()});
    match expected {
        UiNavigationTarget::LibraryTab(tab) => result["libraryTab"] = json!(tab),
        UiNavigationTarget::LibraryComposer(composer) => {
            result["libraryTab"] = json!("works");
            match composer {
                ComposerTarget::Key(key) => result["composerKey"] = json!(key),
                ComposerTarget::Name(name) => result["composerName"] = json!(name),
            }
        }
        UiNavigationTarget::LibraryWork(key) => {
            result["libraryTab"] = json!("works");
            result["workKey"] = json!(key);
        }
        UiNavigationTarget::SettingsTarget(target, category) => {
            result["settingsCategory"] = json!(category);
            result["settingsTarget"] = json!(target);
        }
        UiNavigationTarget::CatalogArtist(artist, section, discography) => {
            result["catalogArtist"] = json!(artist);
            result["catalogArtistSection"] = json!(section);
            if let Some((public, _)) = UI_ARTIST_SECTIONS
                .iter()
                .find(|(_, internal)| *internal == section.as_str())
            {
                result["section"] = json!(public);
            }
            if !discography.is_empty() {
                result["discography"] = discography.to_value();
            }
        }
        UiNavigationTarget::CatalogRelease(artist, release) => {
            result["catalogArtist"] = json!(artist);
            result["catalogRelease"] = json!(release);
        }
        UiNavigationTarget::LocalPlaylist(id) => {
            result["collectionId"] = json!(id);
            if status == "failed" {
                result["reason"] = json!(
                    "Could not open this ID as a saved local playlist. Use collectionId for saved local playlists."
                );
            }
        }
        UiNavigationTarget::SettingsCategory(category) => {
            result["settingsCategory"] = json!(category)
        }
        UiNavigationTarget::SettingsControl(control) => {
            result["settingsCategory"] = json!("playback");
            result["settingsControl"] = json!(control);
        }
        _ => {}
    }
    if matches!(
        expected,
        UiNavigationTarget::SpotifyPlaylist(_)
            | UiNavigationTarget::LibraryTab(_)
            | UiNavigationTarget::LibraryComposer(_)
            | UiNavigationTarget::LibraryWork(_)
            | UiNavigationTarget::HistoryDirection(_)
            | UiNavigationTarget::CatalogArtist(_, _, _)
            | UiNavigationTarget::CatalogRelease(_, _)
    ) {
        result["completionScope"] = json!("route_transition");
    }
    Ok(result)
}

const MAX_CLASSICAL_PAGE_WORKS: usize = 200;

/// The composer (and work) page the UI opened: identities and titles only,
/// so a caller can follow up with an exact composerKey or workKey.
fn sanitize_classical_page(value: &Value) -> Option<Value> {
    let text = |value: &Value| library_classical_text(value);
    let object = value.as_object()?;
    let composer = object.get("composer")?.as_object()?;
    let mut page = json!({
        "composer": {"key": text(composer.get("key")?)?, "name": text(composer.get("name")?)?},
    });
    let works = object.get("works")?.as_array()?;
    page["works"] = Value::Array(
        works
            .iter()
            .take(MAX_CLASSICAL_PAGE_WORKS)
            .filter_map(|work| {
                let work = work.as_object()?;
                let mut row =
                    json!({"key": text(work.get("key")?)?, "title": text(work.get("title")?)?});
                if let Some(catalogue) = work.get("catalogue").and_then(library_classical_text) {
                    row["catalogue"] = json!(catalogue);
                }
                Some(row)
            })
            .collect(),
    );
    page["worksTruncated"] = json!(works.len() > MAX_CLASSICAL_PAGE_WORKS);
    if let Some(work) = object.get("work").filter(|work| !work.is_null()) {
        let work = work.as_object()?;
        page["work"] = json!({"key": text(work.get("key")?)?, "title": text(work.get("title")?)?});
    }
    Some(page)
}

const MAX_RELEASE_DOWNLOAD_OPERATIONS: usize = 128;

fn parse_catalog_release_identity(value: &Value, is_release: bool) -> Result<ArtistRef, ToolError> {
    let object = value
        .as_object()
        .filter(|object| {
            object.len() == 2 && object.contains_key("provider") && object.contains_key("id")
        })
        .ok_or_else(|| ToolError::bad("Catalog identity must contain only provider and id"))?;
    let provider = object["provider"].as_str().unwrap_or("");
    let id = object["id"].as_str().unwrap_or("");
    let valid = match provider {
        "musicbrainz" => {
            id.len() == 36
                && Uuid::parse_str(id)
                    .is_ok_and(|parsed| parsed.to_string() == id.to_ascii_lowercase())
        }
        "discogs" => id
            .parse::<u64>()
            .is_ok_and(|parsed| parsed > 0 && parsed.to_string() == id),
        "bandcamp" if is_release => id.split_once(':').is_some_and(|(kind, raw)| {
            matches!(kind, "album" | "track")
                && raw
                    .parse::<u64>()
                    .is_ok_and(|parsed| parsed > 0 && parsed.to_string() == raw)
        }),
        "bandcamp" => crate::bandcamp_artist_http::native_artist_origin(id)
            .is_some_and(|url| url.origin().ascii_serialization() == id),
        _ => false,
    };
    if valid {
        Ok(ArtistRef {
            provider: provider.into(),
            id: id.into(),
        })
    } else {
        Err(ToolError::bad("Catalog identity is invalid"))
    }
}

fn validate_release_revision(value: &str) -> Result<(), ToolError> {
    let Some((count, hash)) = value.split_once(':') else {
        return Err(ToolError::bad("releaseRevision is invalid"));
    };
    let count = count.parse::<usize>().ok();
    if count.is_some_and(|count| (1..=500).contains(&count))
        && hash.len() == 8
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err(ToolError::bad("releaseRevision is invalid"))
    }
}

fn validate_playlist_revision(value: &str, allow_empty: bool) -> Result<(), ToolError> {
    playlist_revision_count(value, allow_empty, 500).map(|_| ())
}

const MAX_LOCAL_PLAYLIST_NAVIGATION_ROWS: usize = 100_000;

fn playlist_revision_count(
    value: &str,
    allow_empty: bool,
    max_count: usize,
) -> Result<usize, ToolError> {
    let Some((count, hash)) = value.split_once(':') else {
        return Err(ToolError::bad("collectionRevision is invalid"));
    };
    let count = count.parse::<usize>().ok();
    if count.is_some_and(|count| count <= max_count && (allow_empty || count > 0))
        && hash.len() == 8
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(count.expect("validated playlist revision count"))
    } else {
        Err(ToolError::bad("collectionRevision is invalid"))
    }
}

fn validate_playlist_navigation_revision(
    value: &str,
    expected_count: usize,
) -> Result<(), ToolError> {
    let revision_count = playlist_revision_count(value, true, MAX_LOCAL_PLAYLIST_NAVIGATION_ROWS)?;
    if revision_count == expected_count {
        Ok(())
    } else {
        Err(ToolError::bad(
            "collectionRevision count does not match the loaded playlist",
        ))
    }
}

fn prepare_local_playlist_download_request(
    arguments: &Value,
) -> Result<(String, Value), ToolError> {
    let object = arguments
        .as_object()
        .filter(|object| {
            object.len() == 3
                && ["operationId", "collectionId", "collectionRevision"]
                    .iter()
                    .all(|key| object.contains_key(*key))
        })
        .ok_or_else(|| {
            ToolError::bad(
                "Local playlist download requires operationId, collectionId and collectionRevision",
            )
        })?;
    let id = object["operationId"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .map(|id| id.to_string())
        .ok_or_else(|| ToolError::bad("operationId must be a UUID"))?;
    let collection = object["collectionId"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 300
                && id.chars().all(|c| !c.is_control())
                && !matches!(*id, "favorites" | "history")
        })
        .ok_or_else(|| ToolError::bad("collectionId must identify a saved local playlist"))?;
    let revision = object["collectionRevision"]
        .as_str()
        .ok_or_else(|| ToolError::bad("collectionRevision is required"))?;
    validate_playlist_revision(revision, false)?;
    Ok((
        id,
        json!({"collectionId":collection,"collectionRevision":revision}),
    ))
}

fn prepare_release_download_request(arguments: &Value) -> Result<(String, Value), ToolError> {
    let object = arguments.as_object().filter(|object| {
        ["operationId", "catalogArtist", "catalogRelease", "releaseRevision"].iter().all(|key| object.contains_key(*key))
            && object.keys().all(|key| matches!(key.as_str(), "operationId" | "catalogArtist" | "catalogRelease" | "releaseRevision" | "sourceProviderId"))
    }).ok_or_else(|| ToolError::bad("Catalog release download accepts operationId, catalogArtist, catalogRelease, releaseRevision and optional sourceProviderId"))?;
    let source_provider = object
        .get("sourceProviderId")
        .map(|value| {
            value
                .as_str()
                .filter(|provider| {
                    crate::source_fallback::DOWNLOAD_SOURCE_PROVIDERS.contains(provider)
                })
                .ok_or_else(|| ToolError::bad("Invalid album download source provider"))
        })
        .transpose()?;
    let id = object
        .get("operationId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .map(|id| id.to_string())
        .ok_or_else(|| ToolError::bad("operationId must be a UUID"))?;
    let artist = object
        .get("catalogArtist")
        .ok_or_else(|| ToolError::bad("catalogArtist is required"))?;
    let release = object
        .get("catalogRelease")
        .ok_or_else(|| ToolError::bad("catalogRelease is required"))?;
    let revision = object
        .get("releaseRevision")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::bad("releaseRevision is required"))?;
    let artist_identity = parse_catalog_release_identity(artist, false)?;
    let release_identity = parse_catalog_release_identity(release, true)?;
    if artist_identity.provider != release_identity.provider {
        return Err(ToolError::bad(
            "Catalog artist and release providers must match",
        ));
    }
    validate_release_revision(revision)?;
    let mut request =
        json!({"catalogArtist":artist,"catalogRelease":release,"releaseRevision":revision});
    if let Some(provider) = source_provider {
        request["sourceProviderId"] = json!(provider);
    }
    Ok((id.to_owned(), request))
}

fn parse_release_download_operation_id(arguments: &Value) -> Result<String, ToolError> {
    let object = arguments
        .as_object()
        .filter(|object| object.len() == 1 && object.contains_key("operationId"))
        .ok_or_else(|| ToolError::bad("Status lookup accepts only operationId"))?;
    object
        .get("operationId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .map(|id| id.to_string())
        .ok_or_else(|| ToolError::bad("operationId must be a UUID"))
}

fn register_release_download_operation(
    operations: &mut HashMap<String, Value>,
    id: &str,
    request: Value,
) -> Result<(Value, bool), ToolError> {
    if let Some(existing) = operations.get(id) {
        if existing["request"] != request {
            return Err(ToolError::bad(
                "operationId was already used for a different release or revision",
            ));
        }
        return Ok((existing.clone(), false));
    }
    if operations.len() >= MAX_RELEASE_DOWNLOAD_OPERATIONS {
        return Err(ToolError::failed(
            "Too many retained catalog download operations",
        ));
    }
    let operation = json!({"operationId":id,"status":"accepted","request":request,"receipt":null});
    operations.insert(id.to_owned(), operation.clone());
    Ok((operation, true))
}

fn safe_receipt_id(value: &Value, allow_empty: bool) -> Option<String> {
    let id = value.as_str()?;
    if (allow_empty && id.is_empty())
        || (!id.is_empty()
            && id.len() <= 300
            && id.chars().all(|character| !character.is_control())
            && !id.contains("://"))
    {
        Some(id.to_owned())
    } else {
        None
    }
}

fn sanitize_release_download_receipt(report: &Value) -> Result<Value, String> {
    let status = report["status"]
        .as_str()
        .filter(|status| {
            matches!(
                *status,
                "accepted" | "running" | "completed" | "cancelled" | "busy" | "empty" | "failed"
            )
        })
        .ok_or("Invalid download operation status")?;
    let requested = report["requestedCount"]
        .as_u64()
        .filter(|count| *count <= 500)
        .ok_or("Invalid requested track count")?;
    let completed = report["completedCount"]
        .as_u64()
        .filter(|count| *count <= requested)
        .ok_or("Invalid completed track count")?;
    let mut categories: Vec<Value> = Vec::new();
    for (name, has_job) in [("queuedJobs", true), ("skipped", false), ("failed", false)] {
        let rows = report[name]
            .as_array()
            .filter(|rows| rows.len() <= 500)
            .ok_or("Invalid track receipt list")?;
        let mut safe_rows = Vec::new();
        for row in rows {
            let index = row["index"]
                .as_i64()
                .filter(|index| *index >= -1 && *index < requested as i64)
                .ok_or("Invalid track receipt index")?;
            let track_id = safe_receipt_id(&row["trackId"], index == -1)
                .ok_or("Invalid track receipt identity")?;
            if index == -1 && !track_id.is_empty() {
                return Err("Invalid system receipt identity".into());
            }
            if has_job {
                let job_id = row["jobId"]
                    .as_str()
                    .filter(|id| Uuid::parse_str(id).is_ok())
                    .ok_or("Invalid queued job identity")?;
                safe_rows.push(json!({"index":index,"trackId":track_id,"jobId":job_id}));
            } else if index >= 0 {
                safe_rows.push(json!({"index":index,"trackId":track_id}));
            }
        }
        categories.push(Value::Array(safe_rows));
    }
    let queued = categories.remove(0);
    let skipped = categories.remove(0);
    let failed = categories.remove(0);
    if queued.as_array().unwrap().len()
        + skipped.as_array().unwrap().len()
        + failed.as_array().unwrap().len()
        > completed as usize
    {
        return Err("Track receipt counts exceed completed work".into());
    }
    Ok(
        // This receipt tracks selection/enqueue work, not terminal download jobs.
        // Retain completedCount for existing clients; expose the unambiguous name
        // and direct callers to download_jobs for actual acquisition outcomes.
        json!({"status":status,"requestedCount":requested,"processedCount":completed,"completedCount":completed,"completionScope":"selectionAndEnqueue","queuedJobs":queued,"skipped":skipped,"failed":failed}),
    )
}

fn parse_player_panel_request(arguments: &Value) -> Result<PlayerPanel, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Player panel arguments must be an object"))?;
    if object.len() != 1 || !object.contains_key("panel") {
        return Err(ToolError::bad("Player panel accepts only a panel value"));
    }
    match object.get("panel").and_then(Value::as_str) {
        Some("now-playing") => Ok(PlayerPanel::NowPlaying),
        Some("now-playing-details") => Ok(PlayerPanel::NowPlayingDetails),
        Some("lyrics") => Ok(PlayerPanel::Lyrics),
        Some("queue") => Ok(PlayerPanel::Queue),
        Some("info") => Ok(PlayerPanel::Info),
        Some("closed") => Ok(PlayerPanel::Closed),
        _ => Err(ToolError::bad(
            "Player panel must be now-playing, now-playing-details, lyrics, queue, info, or closed",
        )),
    }
}

fn complete_identify_pending(
    pending: &Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    id: &str,
    result: Value,
    error: Option<String>,
) -> bool {
    let sender = pending.lock().ok().and_then(|mut map| map.remove(id));
    let Some(sender) = sender else {
        return false;
    };
    let response = if let Some(error) = error {
        if error.chars().count() <= 500 {
            Err(error)
        } else {
            Err("Audio identification failed".into())
        }
    } else {
        sanitize_identification_result(result)
    };
    let _ = sender.send(response);
    true
}

fn validate_playing_identification_snapshot(
    snapshot: &Value,
    native_enabled: bool,
) -> Result<(), String> {
    if native_enabled {
        return Err("Playback engine changed during audio identification".into());
    }
    if snapshot.get("status").and_then(Value::as_str) != Some("playing") {
        return Err("Playback is not currently playing".into());
    }
    if snapshot
        .get("trackId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 512)
        .is_none()
    {
        return Err("There is no current playback track".into());
    }
    if snapshot
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .is_none()
    {
        return Err("Current playback session is unavailable".into());
    }
    if snapshot
        .get("sourceGeneration")
        .and_then(Value::as_u64)
        .is_none()
    {
        return Err("Current WebView playback source is unavailable".into());
    }
    if snapshot.get("seekSerial").and_then(Value::as_u64).is_none() {
        return Err("Current playback seek state is unavailable".into());
    }
    if snapshot.get("chapterId").is_some_and(|value| {
        !value.is_null()
            && value
                .as_str()
                .is_none_or(|chapter| chapter.is_empty() || chapter.len() > 256)
    }) {
        return Err("Current playback chapter identity is invalid".into());
    }
    Ok(())
}

fn validate_playing_identification_result(
    expected: &Value,
    current: &Value,
    native_enabled: bool,
    result: Value,
) -> Result<Value, String> {
    validate_playing_identification_snapshot(expected, false)?;
    validate_playing_identification_snapshot(current, native_enabled)?;
    for key in [
        "trackId",
        "sessionId",
        "sourceGeneration",
        "seekSerial",
        "chapterId",
    ] {
        if expected.get(key) != current.get(key) {
            return Err("Playback changed during audio identification".into());
        }
    }
    let result = sanitize_identification_result(result)?;
    if result.get("trackId") != expected.get("trackId") {
        return Err("Identification result did not match the current playback track".into());
    }
    Ok(result)
}

fn sanitize_identification_result(result: Value) -> Result<Value, String> {
    let object = result
        .as_object()
        .ok_or("Identification response must be an object")?;
    let text = |key: &str, limit: usize| -> Result<Option<String>, String> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) if value.chars().count() <= limit => Ok(Some(value.clone())),
            _ => Err(format!("Identification field {key} is invalid")),
        }
    };
    let track_id = text("trackId", 512)?
        .filter(|value| !value.is_empty())
        .ok_or("Identification response has no track identity")?;
    let title = text("title", 500)?;
    let artist = text("artist", 500)?;
    let note = text("note", 2000)?;
    let artwork_url =
        crate::radio::safe_recognition_artwork_url(text("artworkUrl", 4096)?.as_deref());
    Ok(
        json!({"trackId":track_id,"title":title,"artist":artist,"artworkUrl":artwork_url,"note":note}),
    )
}

fn sanitize_player_panel_completion(
    expected: PlayerPanel,
    panel: &str,
    status: &str,
) -> Result<Value, String> {
    if panel != expected.as_str() || status != "complete" {
        return Err("Player panel response did not match the request".into());
    }
    Ok(json!({"panel": expected.as_str(), "status": "complete"}))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchUiRequest {
    query: String,
    source_id: String,
    kind: String,
}

fn parse_search_ui_request(arguments: &Value) -> Result<SearchUiRequest, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Search UI arguments must be an object"))?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "query" | "sourceId" | "kind"))
    {
        return Err(ToolError::bad("Unsupported search UI argument"));
    }
    let query = object
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty() && query.chars().take(501).count() <= 500)
        .ok_or_else(|| ToolError::bad("Search query must contain 1 to 500 characters"))?;
    let source_id = object
        .get("sourceId")
        .and_then(Value::as_str)
        .filter(|source| SEARCH_UI_SOURCE_IDS.contains(source))
        .ok_or_else(|| ToolError::bad("Search source is unsupported"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| SEARCH_UI_KINDS.contains(kind))
        .ok_or_else(|| ToolError::bad("Search result type is unsupported"))?;
    Ok(SearchUiRequest {
        query: query.to_owned(),
        source_id: source_id.to_owned(),
        kind: kind.to_owned(),
    })
}

fn sanitize_search_ui_completion(
    expected_source: &str,
    expected_kind: &str,
    status: &str,
    source_id: &str,
    kind: &str,
    result_counts: &Value,
    error_code: Option<&str>,
) -> Result<Value, String> {
    sanitize_search_ui_completion_with_coverage(
        expected_source,
        expected_kind,
        status,
        source_id,
        kind,
        result_counts,
        error_code,
        None,
    )
}

fn sanitize_search_ui_completion_with_coverage(
    expected_source: &str,
    expected_kind: &str,
    status: &str,
    source_id: &str,
    kind: &str,
    result_counts: &Value,
    error_code: Option<&str>,
    source_coverage: Option<&Value>,
) -> Result<Value, String> {
    if !matches!(status, "complete" | "failed" | "cancelled")
        || source_id != expected_source
        || kind != expected_kind
    {
        return Err("Search UI response did not match the request".into());
    }
    let mut counts = serde_json::Map::new();
    let values = result_counts
        .as_object()
        .ok_or_else(|| "Search UI result counts were invalid".to_string())?;
    if values.len() > SEARCH_UI_SOURCE_IDS.len() {
        return Err("Search UI result counts were invalid".into());
    }
    for (source, count) in values {
        if matches!(source.as_str(), "all" | "merged")
            || !SEARCH_UI_SOURCE_IDS.contains(&source.as_str())
            || (!matches!(expected_source, "all" | "merged") && source != expected_source)
        {
            return Err("Search UI result counts were invalid".into());
        }
        let count = count
            .as_u64()
            .filter(|count| *count <= MAX_SEARCH_UI_RESULT_COUNT)
            .ok_or_else(|| "Search UI result counts were invalid".to_string())?;
        counts.insert(source.clone(), json!(count));
    }
    if let Some(code) = error_code {
        if !SEARCH_UI_ERROR_CODES.contains(&code) {
            return Err("Search UI response code was invalid".into());
        }
    }
    if status == "failed" && (error_code.is_none() || error_code == Some("cancelled")) {
        return Err("Search UI failure code was missing".into());
    }
    if status == "cancelled" && error_code != Some("cancelled") {
        return Err("Search UI cancellation code was missing".into());
    }
    let mut sanitized = json!({
        "status": status,
        "sourceId": expected_source,
        "kind": expected_kind,
        "resultCounts": counts,
        "errorCode": error_code,
    });
    if let Some(coverage) = source_coverage {
        let values = coverage
            .as_object()
            .ok_or_else(|| "Search UI source coverage was invalid".to_string())?;
        if values.len() > SEARCH_UI_SOURCE_IDS.len().saturating_sub(1) {
            return Err("Search UI source coverage was invalid".into());
        }
        let mut safe_coverage = serde_json::Map::new();
        for (source, value) in values {
            if matches!(source.as_str(), "all" | "merged")
                || !SEARCH_UI_SOURCE_IDS.contains(&source.as_str())
                || (!matches!(expected_source, "all" | "merged") && source != expected_source)
            {
                return Err("Search UI source coverage was invalid".into());
            }
            let entry = value
                .as_object()
                .filter(|entry| entry.len() == 2)
                .ok_or_else(|| "Search UI source coverage was invalid".to_string())?;
            let has_more = entry
                .get("hasMore")
                .and_then(Value::as_bool)
                .ok_or_else(|| "Search UI source coverage was invalid".to_string())?;
            let incomplete = entry
                .get("incomplete")
                .and_then(Value::as_bool)
                .ok_or_else(|| "Search UI source coverage was invalid".to_string())?;
            safe_coverage.insert(
                source.clone(),
                json!({"hasMore":has_more,"incomplete":incomplete}),
            );
        }
        sanitized["sourceCoverage"] = Value::Object(safe_coverage);
    }
    Ok(sanitized)
}

fn validate_discovery_sources(sources: &[String]) -> Result<(), ToolError> {
    if sources
        .iter()
        .any(|source| !DISCOVERY_SOURCE_IDS.contains(&source.as_str()))
    {
        return Err(ToolError::bad("sourceIds contains an unsupported source"));
    }
    Ok(())
}

fn managed_provider_qualification_status(
    status: &crate::managed_provider_session::ManagedProviderSessionStatus,
) -> Value {
    json!({
        "enabled": status.enabled,
        "running": status.running,
        "mode": status.mode.clone(),
        "connectionSeen": status.connection_seen,
        "confirmedAccounts": {
            "spotify": status.spotify_account_id.is_some(),
            "youtube": status.youtube_account_id.is_some(),
        },
        "accountRevisions": status.account_revisions.clone(),
        "transport": status.transport.clone(),
        "credentialStorage": status.credential_storage.clone(),
        "youtubeLoginPage": status.youtube_login_page.clone(),
        "youtubeReconnectRequired": status.youtube_reconnect_required,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPermissions {
    pub read: bool,
    pub control: bool,
    pub manage: bool,
}
impl Default for AutomationPermissions {
    fn default() -> Self {
        Self {
            read: true,
            control: true,
            manage: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AutomationFile {
    url: String,
    token: String,
}
#[derive(Debug, Deserialize)]
struct ToolCall {
    name: String,
    #[serde(default)]
    arguments: Value,
}
#[derive(Debug)]
pub(super) struct ToolError {
    code: &'static str,
    message: String,
}
#[derive(Serialize)]
struct AutomationErrorPayload<'a> {
    code: &'static str,
    message: &'a str,
    retryable: bool,
    details: Value,
}

impl ToolError {
    fn payload(&self, tool: Option<&str>) -> AutomationErrorPayload<'_> {
        let scope = tool.and_then(tool_scope);
        let retryable = match self.code {
            "FRONTEND_NOT_READY" | "RATE_LIMITED" => true,
            // A timed-out mutation can already have been accepted. Only a read
            // timeout is safe for an agent to retry without reconciliation.
            "TIMEOUT" => scope == Some("read"),
            "BUSY" => true,
            _ => false,
        };
        let mut details = json!({});
        if let Some(tool) = tool.filter(|_| scope.is_some()) {
            details["tool"] = json!(tool);
        }
        if self.code == "STALE_QUEUE_UI" {
            details["requiresRefresh"] = json!(true);
        }
        AutomationErrorPayload {
            code: self.code,
            message: &self.message,
            retryable,
            details,
        }
    }

    fn response(&self, tool: Option<&str>) -> Value {
        json!({
            "content": [{"type":"text","text":self.message}],
            "structuredContent": {"error":self.payload(tool)},
            "isError":true
        })
    }

    fn bad(s: impl Into<String>) -> Self {
        Self {
            code: "INVALID_ARGUMENT",
            message: s.into(),
        }
    }
    fn failed(s: impl Into<String>) -> Self {
        Self {
            code: "OPERATION_FAILED",
            message: s.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResizeWindowRequest {
    width: u32,
    height: u32,
    restore_maximized: Option<bool>,
}

fn parse_resize_window_request(arguments: &Value) -> Result<ResizeWindowRequest, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("arguments must be an object"))?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "width" | "height" | "restoreMaximized"))
    {
        return Err(ToolError::bad("Unsupported resize_app_window argument"));
    }
    let dimension = |key: &str, minimum: u64, maximum: u64| -> Result<u32, ToolError> {
        let value = object
            .get(key)
            .and_then(Value::as_u64)
            .filter(|value| (minimum..=maximum).contains(value))
            .ok_or_else(|| {
                ToolError::bad(format!(
                    "{key} must be an integer from {minimum} through {maximum}"
                ))
            })?;
        Ok(value as u32)
    };
    let restore_maximized = object
        .get("restoreMaximized")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| ToolError::bad("restoreMaximized must be a boolean"))
        })
        .transpose()?;
    Ok(ResizeWindowRequest {
        width: dimension("width", 320, 7680)?,
        height: dimension("height", 240, 4320)?,
        restore_maximized,
    })
}

fn logical_window_size(window: &tauri::WebviewWindow) -> Result<Value, ToolError> {
    let scale_factor = window
        .scale_factor()
        .map_err(|error| ToolError::failed(error.to_string()))?;
    let size = window
        .inner_size()
        .map_err(|error| ToolError::failed(error.to_string()))?;
    Ok(logical_size_value(size, scale_factor))
}

fn logical_size_value(size: tauri::PhysicalSize<u32>, scale_factor: f64) -> Value {
    let size = size.to_logical::<f64>(scale_factor);
    json!({"width":size.width,"height":size.height})
}

const PLAYBACK_LAYOUT_ROLES: &[&str] = &[
    "footer",
    "now_playing",
    "transport",
    "next_recording",
    "scrubber",
    "right",
    "quality",
    "error",
    "queue_panel",
    "queue_header",
    "queue_title",
    "identify",
    "queue_close",
    "panel_close",
    "expanded_player",
    "expanded_artwork",
    "expanded_close",
    "expanded_cards",
];
const REQUIRED_PLAYBACK_LAYOUT_ROLES: &[&str] =
    &["footer", "now_playing", "transport", "scrubber", "right"];
const PLAYBACK_TRACK_LIST_ROLES: &[&str] = &["search", "library", "history", "artist", "remote"];
const MAX_PLAYBACK_TRACK_LIST_ROWS: u64 = 10_000;
fn sanitize_track_list_counts(report: &Value) -> Result<Vec<Value>, ToolError> {
    let empty = || {
        PLAYBACK_TRACK_LIST_ROLES
            .iter()
            .map(|role| json!({"role":role,"visibleRows":0,"playing":0,"paused":0,"buffering":0}))
            .collect::<Vec<_>>()
    };
    let Some(raw) = report.get("trackListsCounts") else {
        return Ok(empty());
    };
    let raw = raw
        .as_array()
        .filter(|items| items.len() == PLAYBACK_TRACK_LIST_ROLES.len())
        .ok_or_else(|| ToolError::bad("Invalid playback track list counts"))?;
    let mut counts = std::collections::HashMap::new();
    for item in raw {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| PLAYBACK_TRACK_LIST_ROLES.contains(role))
            .ok_or_else(|| ToolError::bad("Invalid playback track list role"))?;
        let count = |key: &str| {
            item.get(key)
                .and_then(Value::as_u64)
                .filter(|value| *value <= MAX_PLAYBACK_TRACK_LIST_ROWS)
                .ok_or_else(|| ToolError::bad(format!("Invalid playback track list {key}")))
        };
        let visible_rows = count("visibleRows")?;
        let playing = count("playing")?;
        let paused = count("paused")?;
        let buffering = count("buffering")?;
        let optional_count = |key: &str| item.get(key).map(|_| count(key)).transpose();
        let loaded_logical_rows = optional_count("loadedLogicalRows")?;
        let visible_selected_rows = optional_count("visibleSelectedRows")?;
        let visible_checkboxes = optional_count("visibleCheckboxes")?;
        let visible_checked_checkboxes = optional_count("visibleCheckedCheckboxes")?;
        let visible_reorder_handles = optional_count("visibleReorderHandles")?;
        if playing > visible_rows || paused > visible_rows || buffering > visible_rows {
            return Err(ToolError::bad(
                "Playback track state count exceeds visible rows",
            ));
        }
        if visible_selected_rows.is_some_and(|selected| selected > visible_rows)
            || visible_checkboxes.is_some_and(|checkboxes| checkboxes > visible_rows)
            || visible_checked_checkboxes
                .is_some_and(|checked| checked > visible_checkboxes.unwrap_or(visible_rows))
            || visible_reorder_handles.is_some_and(|handles| handles > visible_rows)
        {
            return Err(ToolError::bad(
                "Playback track control count exceeds visible or loaded rows",
            ));
        }
        let mut sanitized = json!({"role":role,"visibleRows":visible_rows,"playing":playing,"paused":paused,"buffering":buffering});
        for (key, value) in [
            ("loadedLogicalRows", loaded_logical_rows),
            ("visibleSelectedRows", visible_selected_rows),
            ("visibleCheckboxes", visible_checkboxes),
            ("visibleCheckedCheckboxes", visible_checked_checkboxes),
            ("visibleReorderHandles", visible_reorder_handles),
        ] {
            if let Some(value) = value {
                sanitized[key] = json!(value);
            }
        }
        if counts.insert(role, sanitized).is_some() {
            return Err(ToolError::bad("Duplicate playback track list role"));
        }
    }
    if counts.len() != PLAYBACK_TRACK_LIST_ROLES.len() {
        return Err(ToolError::bad("Incomplete playback track list counts"));
    }
    Ok(PLAYBACK_TRACK_LIST_ROLES
        .iter()
        .map(|role| counts.remove(role).expect("validated track list role"))
        .collect())
}
fn bounded_metric(value: &Value, key: &str, max: f64) -> Result<f64, ToolError> {
    let number = value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0. && *n <= max)
        .ok_or_else(|| ToolError::bad(format!("Invalid playback layout {key}")))?;
    Ok(number)
}
fn sanitize_artwork_diagnostics(report: &Value) -> Result<Value, ToolError> {
    let Some(raw) = report.get("artworkDiagnostics") else {
        return Ok(Value::Null);
    };
    let boolean = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic boolean"))
    };
    let scheme_key = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| {
                matches!(
                    *value,
                    "none" | "asset" | "http" | "https" | "data" | "blob" | "other"
                )
            })
            .map(str::to_owned)
            .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic scheme"))
    };
    let scheme = |value: &Value| scheme_key(value, "urlScheme");
    let optional_scheme = |value: &Value, key: &str| -> Result<Option<String>, ToolError> {
        value.get(key).map(|_| scheme_key(value, key)).transpose()
    };
    let optional_boolean = |value: &Value, key: &str| -> Result<Option<bool>, ToolError> {
        value
            .get(key)
            .map(|field| {
                field
                    .as_bool()
                    .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic boolean"))
            })
            .transpose()
    };
    let optional_enum =
        |value: &Value, key: &str, allowed: &[&str]| -> Result<Option<String>, ToolError> {
            value
                .get(key)
                .map(|field| {
                    field
                        .as_str()
                        .filter(|value| allowed.contains(value))
                        .map(str::to_owned)
                        .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic state"))
                })
                .transpose()
        };
    let raw_images = raw
        .get("images")
        .and_then(Value::as_array)
        .filter(|images| (2..=3).contains(&images.len()))
        .ok_or_else(|| ToolError::bad("Invalid artwork diagnostic images"))?;
    let mut images = Vec::new();
    for (image, role) in raw_images.iter().zip(["footer", "details", "fullscreen"]) {
        if image.get("role").and_then(Value::as_str) != Some(role) {
            return Err(ToolError::bad("Invalid artwork diagnostic role"));
        }
        let mut sanitized = json!({"role":role,"present":boolean(image,"present")?,"complete":boolean(image,"complete")?,"naturalWidth":bounded_metric(image,"naturalWidth",32768.)?,"naturalHeight":bounded_metric(image,"naturalHeight",32768.)?,"urlScheme":scheme(image)?});
        for key in ["srcScheme", "currentSrcScheme"] {
            if let Some(value) = optional_scheme(image, key)? {
                sanitized[key] = json!(value);
            }
        }
        for key in ["srcMatchesExpected", "currentSrcMatchesExpected"] {
            if let Some(value) = optional_boolean(image, key)? {
                sanitized[key] = json!(value);
            }
        }
        if let Some(value) = optional_enum(
            image,
            "loadState",
            &["absent", "loading", "loaded", "failed"],
        )? {
            sanitized["loadState"] = json!(value);
        }
        images.push(sanitized);
    }
    let status = raw
        .get("probeStatus")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "not_local" | "loaded" | "failed" | "timeout"))
        .ok_or_else(|| ToolError::bad("Invalid artwork probe status"))?;
    let mut sanitized = json!({"urlScheme":scheme(raw)?,"blacklisted":boolean(raw,"blacklisted")?,"images":images,"probeStatus":status,"probeWidth":bounded_metric(raw,"probeWidth",32768.)?,"probeHeight":bounded_metric(raw,"probeHeight",32768.)?,"cspBlocked":boolean(raw,"cspBlocked")?});
    for key in ["probeSrcScheme", "probeCurrentSrcScheme"] {
        if let Some(value) = optional_scheme(raw, key)? {
            sanitized[key] = json!(value);
        }
    }
    for key in [
        "probeSrcMatchesExpected",
        "probeCurrentSrcMatchesExpected",
        "probeOnError",
    ] {
        if let Some(value) = optional_boolean(raw, key)? {
            sanitized[key] = json!(value);
        }
    }
    Ok(sanitized)
}
fn sanitize_playback_layout(report: Value) -> Result<Value, ToolError> {
    let viewport = report
        .get("viewport")
        .ok_or_else(|| ToolError::bad("Missing playback layout viewport"))?;
    let viewport_width = bounded_metric(viewport, "width", 100_000.)?;
    let viewport_height = bounded_metric(viewport, "height", 100_000.)?;
    if viewport_width <= 0. || viewport_height <= 0. {
        return Err(ToolError::bad("Invalid playback layout viewport"));
    }
    let footer_height = bounded_metric(&report, "footerHeight", 2_000.)?;
    let raw = report
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::bad("Missing playback layout elements"))?;
    if raw.len() != PLAYBACK_LAYOUT_ROLES.len() {
        return Err(ToolError::bad("Invalid playback layout element set"));
    }
    let mut elements = Vec::with_capacity(raw.len());
    let mut seen = std::collections::HashSet::new();
    for item in raw {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| PLAYBACK_LAYOUT_ROLES.contains(role))
            .ok_or_else(|| ToolError::bad("Invalid playback layout role"))?;
        if !seen.insert(role) {
            return Err(ToolError::bad("Duplicate playback layout role"));
        }
        let present = item
            .get("present")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid playback layout presence"))?;
        let visible = item
            .get("visible")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid playback layout visibility"))?;
        let x = item
            .get("x")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.abs() <= 100_000.)
            .ok_or_else(|| ToolError::bad("Invalid playback layout x"))?;
        let y = item
            .get("y")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.abs() <= 100_000.)
            .ok_or_else(|| ToolError::bad("Invalid playback layout y"))?;
        let width = bounded_metric(item, "width", 100_000.)?;
        let height = bounded_metric(item, "height", 100_000.)?;
        let client_width = bounded_metric(item, "clientWidth", 100_000.)?;
        let scroll_width = bounded_metric(item, "scrollWidth", 100_000.)?;
        if !present
            && (visible
                || x != 0.
                || y != 0.
                || width != 0.
                || height != 0.
                || client_width != 0.
                || scroll_width != 0.)
        {
            return Err(ToolError::bad("Absent playback layout role has geometry"));
        }
        let in_viewport = present
            && visible
            && x < viewport_width
            && y < viewport_height
            && x + width > 0.
            && y + height > 0.;
        elements.push(json!({"role":role,"present":present,"visible":visible,"inViewport":in_viewport,"x":x,"y":y,"width":width,"height":height,"clientWidth":client_width,"scrollWidth":scroll_width}));
    }
    if seen.len() != PLAYBACK_LAYOUT_ROLES.len() {
        return Err(ToolError::bad("Incomplete playback layout element set"));
    }
    let geometry = |role: &str| -> Option<(f64, f64, f64, f64, bool, bool, f64, f64)> {
        elements
            .iter()
            .find(|element| element["role"] == role)
            .map(|element| {
                (
                    element["x"].as_f64().unwrap_or(0.),
                    element["y"].as_f64().unwrap_or(0.),
                    element["width"].as_f64().unwrap_or(0.),
                    element["height"].as_f64().unwrap_or(0.),
                    element["present"].as_bool().unwrap_or(false),
                    element["visible"].as_bool().unwrap_or(false),
                    element["clientWidth"].as_f64().unwrap_or(0.),
                    element["scrollWidth"].as_f64().unwrap_or(0.),
                )
            })
    };
    let visible_geometry = |role: &str| {
        let value = geometry(role)?;
        if !matches!(role, "expanded_artwork" | "expanded_cards") {
            return Some(value);
        }
        let (px, py, pw, ph, pp, pv, _, _) = geometry("expanded_player")?;
        let (x, y, w, h, present, visible, client, scroll) = value;
        let left = x.max(px);
        let top = y.max(py);
        let width = (x + w).min(px + pw) - left;
        let height = (y + h).min(py + ph) - top;
        Some((
            left,
            top,
            width.max(0.),
            height.max(0.),
            present,
            visible && pp && pv && width > 0. && height > 0.,
            client,
            scroll,
        ))
    };
    let mut findings = Vec::new();
    for role in REQUIRED_PLAYBACK_LAYOUT_ROLES {
        match geometry(role) {
            Some((_, _, _, _, false, _, _, _)) | None => {
                findings.push(json!({"code":"missing_required_role","roles":[role]}))
            }
            Some((_, _, _, _, true, false, _, _)) => {
                findings.push(json!({"code":"hidden_required_role","roles":[role]}))
            }
            _ => {}
        }
    }
    if let Some((x, y, width, height, true, true, client, scroll)) = geometry("expanded_player") {
        if x < -1.
            || y < -1.
            || x + width > viewport_width + 1.
            || y + height > viewport_height + 1.
            || scroll > client + 1.
        {
            findings.push(json!({"code":"expanded_player_overflow","roles":["expanded_player"]}));
        }
        if let Some((_, footer_y, _, _, true, true, _, _)) = geometry("footer") {
            if y + height > footer_y + 1. {
                findings.push(json!({"code":"expanded_player_footer_overlap","roles":["expanded_player","footer"]}));
            }
        }
        if !geometry("expanded_close").is_some_and(|(cx, cy, cw, ch, present, visible, _, _)| {
            let within = |left: f64, top: f64, w: f64, h: f64| {
                cx >= left - 1.
                    && cy >= top - 1.
                    && cx + cw <= left + w + 1.
                    && cy + ch <= top + h + 1.
            };
            present
                && visible
                && (within(x, y, width, height)
                    || geometry("footer").is_some_and(|(fx, fy, fw, fh, fp, fv, _, _)| {
                        fp && fv && within(fx, fy, fw, fh)
                    }))
        }) {
            findings.push(json!({"code":"expanded_player_close_unreachable","roles":["expanded_player","expanded_close"]}));
        }
    }
    let queue_panel_visible = geometry("queue_panel").is_some_and(|g| g.4 && g.5);
    let queue_header_visible = geometry("queue_header").is_some_and(|g| g.4 && g.5);
    if queue_panel_visible {
        if !queue_header_visible {
            findings
                .push(json!({"code":"hidden_queue_header","roles":["queue_panel","queue_header"]}));
        }
        if !geometry("panel_close").is_some_and(|g| g.4 && g.5) {
            findings
                .push(json!({"code":"hidden_panel_close","roles":["queue_panel","panel_close"]}));
        }
    }
    if queue_header_visible && !geometry("queue_title").is_some_and(|g| g.4 && g.5) {
        findings.push(json!({"code":"hidden_queue_title","roles":["queue_header","queue_title"]}));
    }
    if queue_header_visible {
        for child in ["queue_title", "identify", "queue_close"] {
            let Some((cx, cy, cw, ch, child_present, child_visible, _, _)) = geometry(child) else {
                continue;
            };
            if !child_present || !child_visible {
                continue;
            }
            let (hx, hy, hw, hh, _, _, _, _) = geometry("queue_header").unwrap();
            if cx < hx || cy < hy || cx + cw > hx + hw || cy + ch > hy + hh {
                findings
                    .push(json!({"code":"queue_header_clipping","roles":["queue_header",child]}));
            }
        }
    }
    for role in PLAYBACK_LAYOUT_ROLES {
        let Some((x, y, w, h, present, visible, client, scroll)) = visible_geometry(role) else {
            continue;
        };
        if !present || !visible {
            continue;
        }
        if x < 0. || y < 0. || x + w > viewport_width || y + h > viewport_height {
            findings.push(json!({"code":"out_of_viewport","roles":[role],"edges":{"left":x<0.,"top":y<0.,"right":x+w>viewport_width,"bottom":y+h>viewport_height}}));
        }
        if scroll > client + 1. {
            findings.push(json!({"code":"horizontal_overflow","roles":[role],"overflowPx":(scroll-client).round()}));
        }
    }
    for (i, a) in PLAYBACK_LAYOUT_ROLES.iter().enumerate() {
        if *a == "footer" {
            continue;
        }
        let Some((ax, ay, aw, ah, ap, av, _, _)) = visible_geometry(a) else {
            continue;
        };
        if !ap || !av {
            continue;
        }
        for b in PLAYBACK_LAYOUT_ROLES.iter().skip(i + 1) {
            if *b == "footer" {
                continue;
            }
            let Some((bx, by, bw, bh, bp, bv, _, _)) = visible_geometry(b) else {
                continue;
            };
            if !bp || !bv {
                continue;
            }
            let ix = (ax + aw).min(bx + bw) - ax.max(bx);
            let iy = (ay + ah).min(by + bh) - ay.max(by);
            let area = ix.max(0.) * iy.max(0.);
            // Suppress only known semantic containment: the footer wraps every zone,
            // and the quality indicator is part of the now-playing control.
            let queue_panel_child = |role: &str| {
                matches!(
                    role,
                    "queue_header" | "queue_title" | "identify" | "queue_close"
                )
            };
            let queue_header_child =
                |role: &str| matches!(role, "queue_title" | "identify" | "queue_close");
            let semantic_container_pair = *a == "footer"
                || *b == "footer"
                || (*a == "expanded_player" && b.starts_with("expanded_"))
                || (*b == "expanded_player" && a.starts_with("expanded_"))
                || (*a == "now_playing" && *b == "quality")
                || (*a == "quality" && *b == "now_playing")
                || (*a == "transport" && *b == "next_recording")
                || (*a == "right" && *b == "expanded_close")
                || (*b == "right" && *a == "expanded_close")
                || (*a == "queue_panel" && queue_panel_child(*b))
                || (*b == "queue_panel" && queue_panel_child(*a))
                || (*a == "queue_header" && queue_header_child(*b))
                || (*b == "queue_header" && queue_header_child(*a));
            if ix > 1. && iy > 1. && !semantic_container_pair {
                findings.push(json!({"code":"overlap","roles":[a,b],"areaPx":area.round()}));
            }
        }
    }
    let artwork_diagnostics = sanitize_artwork_diagnostics(&report)?;
    let track_lists = sanitize_track_list_counts(&report)?;
    let waveform_diagnostics = report
        .get("waveformDiagnostics")
        .map(sanitize_waveform_diagnostics)
        .transpose()?;
    let mut sanitized = json!({"schemaVersion":1,"viewport":{"width":viewport_width,"height":viewport_height},"footerHeight":footer_height,"elements":elements,"findings":findings,"trackListsCounts":track_lists,"artworkDiagnostics":artwork_diagnostics});
    if let Some(diagnostics) = waveform_diagnostics {
        sanitized["waveformDiagnostics"] = diagnostics;
    }
    if let Some(diagnostics) = report
        .get("liveBpmDiagnostics")
        .filter(|value| !value.is_null())
    {
        sanitized["liveBpmDiagnostics"] = sanitize_live_bpm_diagnostics(diagnostics)?;
    }
    Ok(sanitized)
}

fn sanitize_live_bpm_diagnostics(raw: &Value) -> Result<Value, ToolError> {
    if raw.get("engine").and_then(Value::as_str) != Some("native") {
        return Err(ToolError::bad("Invalid live BPM diagnostic engine"));
    }
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| {
            [
                "warming",
                "estimating",
                "insufficient",
                "unavailable",
                "unsupported",
                "waiting",
            ]
            .contains(status)
        })
        .ok_or_else(|| ToolError::bad("Invalid live BPM diagnostic status"))?;
    let mut result = json!({"engine":"native", "status":status});
    for key in ["generation", "seekSerial"] {
        result[key] = match raw.get(key) {
            None | Some(Value::Null) => Value::Null,
            Some(value) => json!(value
                .as_u64()
                .filter(|value| *value <= 9_007_199_254_740_991)
                .ok_or_else(|| ToolError::bad("Invalid live BPM diagnostic owner"))?),
        };
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn live_bpm_diagnostics_are_bounded_and_never_return_pcm_or_source_urls() {
    let raw = json!({"engine":"native", "generation":0, "seekSerial":2, "status":"warming",
        "samples":[0.5], "sourceUrl":"https://private.invalid/token"});
    let clean = sanitize_live_bpm_diagnostics(&raw).unwrap();
    assert_eq!(
        clean,
        json!({"engine":"native", "generation":0, "seekSerial":2, "status":"warming"})
    );
    for (key, value) in [
        ("engine", json!("webview")),
        ("status", json!("https://private.invalid/token")),
        ("generation", json!(-1)),
        ("seekSerial", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut invalid = raw.clone();
        invalid[key] = value;
        assert!(sanitize_live_bpm_diagnostics(&invalid).is_err());
    }
    assert_eq!(
        sanitize_live_bpm_diagnostics(&json!({"engine":"native", "status":"waiting"})).unwrap()
            ["generation"],
        Value::Null
    );
}

fn sanitize_waveform_diagnostics(raw: &Value) -> Result<Value, ToolError> {
    let boolean = |key: &str| -> Result<bool, ToolError> {
        raw.get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let bounded_count = |key: &str| -> Result<u64, ToolError> {
        raw.get(key)
            .and_then(Value::as_u64)
            .filter(|value| *value <= 4096)
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let optional_fraction = |key: &str| -> Result<f64, ToolError> {
        raw.get(key)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
            .ok_or_else(|| ToolError::bad(format!("Invalid waveform diagnostic {key}")))
    };
    let nullable_string = |key: &str, allowed: &[&str]| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Null) => Ok(Value::Null),
            Some(Value::String(value)) if allowed.contains(&value.as_str()) => Ok(json!(value)),
            _ => Err(ToolError::bad(format!("Invalid waveform diagnostic {key}"))),
        }
    };
    let nullable_unit_float = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Null) => Ok(Value::Null),
            Some(Value::Number(value))
                if value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && (0.0..=1.0).contains(&n)) =>
            {
                Ok(value.clone().into())
            }
            _ => Err(ToolError::bad(format!("Invalid waveform diagnostic {key}"))),
        }
    };
    let bin_count = bounded_count("binCount")?;
    let populated_bins = bounded_count("populatedBins")?;
    if populated_bins > bin_count {
        return Err(ToolError::bad("Invalid waveform diagnostic coverage"));
    }
    let coverage = optional_fraction("coverageFraction")?;
    if (bin_count == 0 && coverage != 0.0)
        || (bin_count > 0
            && (coverage - populated_bins as f64 / bin_count as f64).abs() > 0.000_001)
    {
        return Err(ToolError::bad("Invalid waveform diagnostic coverage"));
    }
    let source = nullable_string(
        "source",
        &["observed-playback", "local-analysis", "stream-analysis"],
    )?;
    let route = nullable_string("route", &["native"])?;
    let reason_code = nullable_string(
        "reasonCode",
        &[
            "disabled",
            "no-playback-source",
            "unsupported-audio-route",
            "no-waveform-snapshot",
            "generation-mismatch",
            "track-mismatch",
            "duration-mismatch",
            "resource-binding-mismatch",
            "no-sampled-bins",
            "waveform-ready",
        ],
    )?;
    let analysis_state = nullable_string(
        "fullStreamAnalysisState",
        &[
            "idle",
            "starting",
            "queued",
            "running",
            "cancelling",
            "completed",
            "failed",
            "cancelled",
        ],
    )?;
    let volume = nullable_unit_float("mediaVolume")?;
    let graph_user_volume = nullable_unit_float("mediaGraphUserVolume")?;
    let mut result = json!({
        "enabled": boolean("enabled")?,
        "backgroundAnalysisEnabled": boolean("backgroundAnalysisEnabled")?,
        "fullStreamAnalysisEligible": boolean("fullStreamAnalysisEligible")?,
        "fullStreamAnalysisState": analysis_state,
        "reasonCode": reason_code,
        "snapshotPresent": boolean("snapshotPresent")?,
        "source": source,
        "complete": boolean("complete")?,
        "generationMatches": boolean("generationMatches")?,
        "trackMatches": boolean("trackMatches")?,
        "durationMatches": boolean("durationMatches")?,
        "displayBindingMatches": boolean("displayBindingMatches")?,
        "binCount": bin_count,
        "populatedBins": populated_bins,
        "coverageFraction": coverage,
        "route": route,
        "routeActive": boolean("routeActive")?,
        "analyserAttached": boolean("analyserAttached")?,
        "mediaGraphUserVolume": graph_user_volume,
        "mediaVolume": volume,
        "mediaMuted": match raw.get("mediaMuted") {
            Some(Value::Bool(value)) => json!(value),
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid waveform diagnostic mediaMuted")),
        },
    });
    if let Some(cache) = raw.get("observedCache") {
        let mut sanitized = serde_json::Map::new();
        for key in [
            "resourceAvailable",
            "bindingPrepared",
            "persistable",
            "trackMatches",
            "generationMatches",
        ] {
            let value = cache
                .get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad(format!("Invalid observed waveform cache {key}")))?;
            sanitized.insert(key.into(), json!(value));
        }
        let status = cache
            .get("resourceStatus")
            .and_then(Value::as_str)
            .filter(|status| ["ready", "unavailable", "waiting"].contains(status))
            .ok_or_else(|| ToolError::bad("Invalid observed waveform cache resourceStatus"))?;
        sanitized.insert("resourceStatus".into(), json!(status));
        for key in ["memoryEntries", "persistentEntries"] {
            let value = cache
                .get(key)
                .and_then(Value::as_u64)
                .filter(|count| *count <= 16)
                .ok_or_else(|| ToolError::bad(format!("Invalid observed waveform cache {key}")))?;
            sanitized.insert(key.into(), json!(value));
        }
        result["observedCache"] = Value::Object(sanitized);
    }
    Ok(result)
}

fn sanitize_webview_media_inspection(raw: Value) -> Result<Value, ToolError> {
    let media = raw
        .get("media")
        .and_then(Value::as_object)
        .ok_or_else(|| ToolError::bad("Missing WebView media sample"))?;
    if raw.get("engine").and_then(Value::as_str) != Some("webview")
        || raw.get("applicable").and_then(Value::as_bool) != Some(true)
    {
        return Err(ToolError::bad("Invalid WebView media sample engine"));
    }
    let nullable_string = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::String(value)) if value.len() <= 512 => Ok(json!(value)),
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media sample {key}"))),
        }
    };
    let nullable_u64 = |key: &str| -> Result<Value, ToolError> {
        match raw.get(key) {
            Some(Value::Number(value)) if value.as_u64().is_some() => {
                Ok(json!(value.as_u64().unwrap()))
            }
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media sample {key}"))),
        }
    };
    let current_index = raw
        .get("currentIndex")
        .and_then(Value::as_i64)
        .filter(|value| *value >= -1 && *value <= 1_000_000)
        .ok_or_else(|| ToolError::bad("Invalid media sample currentIndex"))?;
    let queue_total = raw
        .get("queueTotal")
        .and_then(Value::as_u64)
        .filter(|value| *value <= 1_000_000)
        .ok_or_else(|| ToolError::bad("Invalid media sample queueTotal"))?;
    let entry_id = match raw.get("entryId") {
        Some(Value::String(value)) if value.len() <= 256 => json!(value),
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media sample entryId")),
    };
    let queue_track_id = match raw.get("queueTrackId") {
        Some(Value::String(value)) if value.len() <= 512 => json!(value),
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media sample queueTrackId")),
    };
    let media_present = media
        .get("present")
        .and_then(Value::as_bool)
        .ok_or_else(|| ToolError::bad("Invalid media element presence"))?;
    let finite_or_null = |key: &str, max: f64| -> Result<Value, ToolError> {
        match media.get(key) {
            Some(Value::Number(value))
                if value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n >= 0. && n <= max) =>
            {
                Ok(json!(value.as_f64().unwrap()))
            }
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media element {key}"))),
        }
    };
    let boolean = |key: &str| {
        media
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad(format!("Invalid media element {key}")))
    };
    let nullable_boolean = |key: &str| -> Result<Value, ToolError> {
        match media.get(key) {
            Some(Value::Bool(value)) => Ok(json!(value)),
            Some(Value::Null) => Ok(Value::Null),
            _ => Err(ToolError::bad(format!("Invalid media element {key}"))),
        }
    };
    let ready_state = finite_or_null("readyState", 4.)?;
    let network_state = finite_or_null("networkState", 3.)?;
    let error_code = match media.get("errorCode") {
        Some(Value::Number(value)) if value.as_u64().is_some_and(|n| n <= 4) => {
            json!(value.as_u64().unwrap())
        }
        Some(Value::Null) => Value::Null,
        _ => return Err(ToolError::bad("Invalid media element errorCode")),
    };
    let current_time = finite_or_null("currentTime", 1.0e9)?;
    let duration = finite_or_null("duration", 1.0e9)?;
    let source_stable = media
        .get("sourceStable")
        .and_then(Value::as_bool)
        .ok_or_else(|| ToolError::bad("Invalid media element source stability"))?;
    if media_present && (current_time.is_null() || ready_state.is_null() || network_state.is_null())
    {
        return Err(ToolError::bad(
            "Present media element is missing a finite sample",
        ));
    }
    if media_present && (media.get("paused").and_then(Value::as_bool).is_none() || !source_stable) {
        return Err(ToolError::bad(
            "Present media element identity changed during inspection",
        ));
    }
    let diagnostics = match raw.get("diagnostics") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let object = value
                .as_object()
                .ok_or_else(|| ToolError::bad("Invalid media diagnostics"))?;
            let owner = object
                .get("owner")
                .and_then(Value::as_object)
                .ok_or_else(|| ToolError::bad("Invalid media diagnostic owner"))?;
            let events = object
                .get("events")
                .and_then(Value::as_array)
                .filter(|items| items.len() <= 64)
                .ok_or_else(|| ToolError::bad("Invalid media diagnostic events"))?;
            let owner_matches = owner.get("sessionId") == raw.get("sessionId")
                && owner.get("sourceGeneration") == raw.get("sourceGeneration")
                && owner.get("entryId") == raw.get("entryId")
                && owner.get("seekSerial") == raw.get("seekSerial");
            if !owner_matches {
                return Err(ToolError::bad("Stale media diagnostic owner"));
            }
            let allowed = [
                "play",
                "playing",
                "waiting",
                "stalled",
                "canplay",
                "canplaythrough",
                "loadedmetadata",
                "durationchange",
                "seeking",
                "seeked",
                "watchdog-expired",
                "ended",
                "error",
            ];
            let nullable_small = |item: &Value, key: &str, max: u64| -> Result<Value, ToolError> {
                match item.get(key) {
                    Some(Value::Number(number)) if number.as_u64().is_some_and(|v| v <= max) => {
                        Ok(json!(number.as_u64().unwrap()))
                    }
                    Some(Value::Null) => Ok(Value::Null),
                    _ => Err(ToolError::bad("Invalid media diagnostic state")),
                }
            };
            let nullable_finite = |item: &Value, key: &str, max: f64| -> Result<Value, ToolError> {
                match item.get(key) {
                    Some(Value::Number(number))
                        if number
                            .as_f64()
                            .is_some_and(|v| v.is_finite() && v >= 0. && v <= max) =>
                    {
                        Ok(json!(number.as_f64().unwrap()))
                    }
                    Some(Value::Null) => Ok(Value::Null),
                    _ => Err(ToolError::bad("Invalid media diagnostic number")),
                }
            };
            let mut safe_events = Vec::with_capacity(events.len());
            for event in events {
                let kind = event
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|value| allowed.contains(value))
                    .ok_or_else(|| ToolError::bad("Invalid media diagnostic event type"))?;
                let paused = match event.get("paused") {
                    Some(Value::Bool(value)) => json!(value),
                    Some(Value::Null) => Value::Null,
                    _ => return Err(ToolError::bad("Invalid media diagnostic paused state")),
                };
                let ranges = event
                    .get("buffered")
                    .and_then(Value::as_array)
                    .filter(|items| items.len() <= 8)
                    .ok_or_else(|| ToolError::bad("Invalid media diagnostic buffered ranges"))?;
                let mut safe_ranges = Vec::with_capacity(ranges.len());
                for range in ranges {
                    let start = range
                        .get("start")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0. && *v <= 1.0e9)
                        .ok_or_else(|| ToolError::bad("Invalid media diagnostic range"))?;
                    let end = range
                        .get("end")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= start && *v <= 1.0e9)
                        .ok_or_else(|| ToolError::bad("Invalid media diagnostic range"))?;
                    safe_ranges.push(json!({"start":start,"end":end}));
                }
                safe_events.push(json!({"atMs":nullable_finite(event,"atMs",1.0e12)?,"type":kind,"readyState":nullable_small(event,"readyState",4)?,"networkState":nullable_small(event,"networkState",3)?,"paused":paused,"currentTime":nullable_finite(event,"currentTime",1.0e9)?,"buffered":safe_ranges}));
            }
            let source_format = match object.get("sourceFormat") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let format = value
                        .as_object()
                        .ok_or_else(|| ToolError::bad("Invalid media source format"))?;
                    let safe_token = |key: &str,
                                      max_len: usize,
                                      allow: &dyn Fn(u8) -> bool|
                     -> Result<Value, ToolError> {
                        match format.get(key) {
                            Some(Value::String(text))
                                if !text.is_empty()
                                    && text.len() <= max_len
                                    && text.bytes().all(allow) =>
                            {
                                Ok(json!(text))
                            }
                            Some(Value::Null) => Ok(Value::Null),
                            _ => Err(ToolError::bad("Invalid media source format")),
                        }
                    };
                    let codec = safe_token("codec", 64, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-')
                    })?;
                    let mime_type = safe_token("mimeType", 96, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'+' | b'-')
                    })?;
                    if mime_type.as_str().is_some_and(|mime| {
                        mime.matches('/').count() != 1
                            || mime.starts_with('/')
                            || mime.ends_with('/')
                    }) {
                        return Err(ToolError::bad("Invalid media source format"));
                    }
                    let format_id = safe_token("formatId", 40, &|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')
                    })?;
                    let has_video = match format.get("hasVideo") {
                        Some(Value::Bool(v)) => json!(v),
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    let expected_length = match format.get("expectedContentLength") {
                        Some(Value::Number(number))
                            if number.as_u64().is_some_and(|v| v <= 17_179_869_184) =>
                        {
                            json!(number.as_u64().unwrap())
                        }
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    let stream_kind = match format.get("streamKind") {
                        Some(Value::String(v))
                            if v == "direct" || v == "hls" || v == "unavailable" =>
                        {
                            json!(v)
                        }
                        Some(Value::Null) => Value::Null,
                        _ => return Err(ToolError::bad("Invalid media source format")),
                    };
                    Some(
                        json!({"codec":codec,"mimeType":mime_type,"formatId":format_id,"hasVideo":has_video,"expectedContentLength":expected_length,"streamKind":stream_kind}),
                    )
                }
            };
            let mut safe = json!({"owner":{"sessionId":owner.get("sessionId").cloned().unwrap_or(Value::Null),"sourceGeneration":owner.get("sourceGeneration").cloned().unwrap_or(Value::Null),"entryId":owner.get("entryId").cloned().unwrap_or(Value::Null),"seekSerial":owner.get("seekSerial").cloned().unwrap_or(Value::Null)},"events":safe_events});
            if let Some(source_format) = source_format {
                safe["sourceFormat"] = source_format;
            }
            Some(safe)
        }
    };
    let mut output = json!({"engine":"webview","applicable":true,"trackId":nullable_string("trackId")?,"sessionId":nullable_string("sessionId")?,"sourceGeneration":nullable_u64("sourceGeneration")?,"seekSerial":nullable_u64("seekSerial")?,"currentIndex":current_index,"queueTotal":queue_total,"entryId":entry_id,"queueTrackId":queue_track_id,"previewKind":match raw.get("previewKind"){Some(Value::String(v)) if v.len()<=32=>json!(v),Some(Value::Null)=>Value::Null,_=>return Err(ToolError::bad("Invalid media sample previewKind"))},"media":{"present":media_present,"currentTime":current_time,"duration":duration,"paused":nullable_boolean("paused")?,"readyState":ready_state,"networkState":network_state,"errorCode":error_code,"sourcePresent":boolean("sourcePresent")?,"sourceStable":source_stable}});
    if let Some(startup) =
        crate::playback_diagnostics_context::project_webview(raw.get("startupDiagnostics"))
    {
        output["startupDiagnostics"] = startup;
    }
    // Optional fields preserve compatibility with older frontends while exposing
    // only bounded numeric playback ranges, never source URLs or headers.
    if let Some(value) = media.get("seeking") {
        if !value.is_boolean() && !value.is_null() {
            return Err(ToolError::bad("Invalid media element seeking"));
        }
        output["media"]["seeking"] = value.clone();
    }
    for key in ["buffered", "seekable"] {
        if let Some(value) = media.get(key) {
            let rows = value
                .as_array()
                .filter(|rows| rows.len() <= 8)
                .ok_or_else(|| ToolError::bad("Invalid media element ranges"))?;
            let mut safe = Vec::new();
            for row in rows {
                let pair = row
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| ToolError::bad("Invalid media element range"))?;
                let start = pair[0]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.)
                    .ok_or_else(|| ToolError::bad("Invalid media range start"))?;
                let end = pair[1]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= start && *n <= 1.0e9)
                    .ok_or_else(|| ToolError::bad("Invalid media range end"))?;
                safe.push(json!([start, end]));
            }
            output["media"][key] = json!(safe);
        }
    }
    if let Some(value) = media.get("volume") {
        match value {
            Value::Number(number)
                if number
                    .as_f64()
                    .is_some_and(|volume| volume.is_finite() && (0.0..=1.0).contains(&volume)) =>
            {
                output["media"]["volume"] = value.clone();
            }
            Value::Null => output["media"]["volume"] = Value::Null,
            _ => return Err(ToolError::bad("Invalid media element volume")),
        }
    }
    if let Some(value) = media.get("muted") {
        if !value.is_boolean() && !value.is_null() {
            return Err(ToolError::bad("Invalid media element muted state"));
        }
        output["media"]["muted"] = value.clone();
    }
    if let Some(value) = media.get("webAudioGainGraph") {
        let graph = value
            .as_object()
            .ok_or_else(|| ToolError::bad("Invalid Web Audio gain graph inspection"))?;
        let attached = graph
            .get("attached")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::bad("Invalid Web Audio graph attachment state"))?;
        let gain_linear = match graph.get("gainLinear") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|gain| gain.is_finite() && (0.0..=2.0).contains(&gain)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio normalization gain")),
        };
        let user_volume_linear = match graph.get("userVolumeLinear") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|gain| gain.is_finite() && (0.0..=1.0).contains(&gain)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio user volume")),
        };
        let context_state = match graph.get("contextState") {
            Some(Value::String(state)) if state.len() <= 32 => json!(state),
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio context state")),
        };
        let context_time = match graph.get("contextTimeSeconds") {
            Some(Value::Number(number))
                if number
                    .as_f64()
                    .is_some_and(|time| time.is_finite() && (0.0..=1.0e9).contains(&time)) =>
            {
                json!(number.as_f64().unwrap())
            }
            Some(Value::Null) => Value::Null,
            _ => return Err(ToolError::bad("Invalid Web Audio context time")),
        };
        if !attached
            && (!gain_linear.is_null()
                || !user_volume_linear.is_null()
                || !context_state.is_null()
                || !context_time.is_null())
        {
            return Err(ToolError::bad(
                "Unattached Web Audio graph contains live state",
            ));
        }
        output["media"]["webAudioGainGraph"] = json!({
            "attached": attached,
            "gainLinear": gain_linear,
            "userVolumeLinear": user_volume_linear,
            "contextState": context_state,
            "contextTimeSeconds": context_time,
        });
    }
    if let Some(seek) = raw.get("seekCompletion").filter(|value| !value.is_null()) {
        let mut safe = serde_json::Map::new();
        for (key, maximum) in [
            ("target", 1.0e9),
            ("elapsedMs", 1.0e12),
            ("playbackRate", 32.0),
        ] {
            let value = match seek.get(key) {
                Some(Value::Number(value))
                    if value
                        .as_f64()
                        .is_some_and(|n| n.is_finite() && n >= 0. && n <= maximum) =>
                {
                    json!(value.as_f64().unwrap())
                }
                Some(Value::Null) => Value::Null,
                _ => return Err(ToolError::bad(format!("Invalid seek completion {key}"))),
            };
            safe.insert(key.into(), value);
        }
        for key in [
            "mediaPaused",
            "appPaused",
            "ownerCurrent",
            "hasError",
            "withinWindow",
        ] {
            let value = seek
                .get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad(format!("Invalid seek completion {key}")))?;
            safe.insert(key.into(), json!(value));
        }
        output["seekCompletion"] = Value::Object(safe);
    }
    if let Some(diagnostics) = diagnostics {
        output["diagnostics"] = diagnostics;
    }
    Ok(output)
}

fn webview_media_identity_matches(
    before: &Value,
    after: &Value,
    sample: &Value,
    before_entry: &Value,
    after_entry: &Value,
) -> bool {
    [
        "trackId",
        "sessionId",
        "sourceGeneration",
        "seekSerial",
        "currentIndex",
        "queueTotal",
    ]
    .iter()
    .all(|key| before[*key] == after[*key] && before[*key] == sample[*key])
        && before_entry == after_entry
        && sample["entryId"] == *before_entry
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum QueueUiAction {
    Select {
        index: u16,
        modifier: QueueUiModifier,
    },
    Arrow {
        index: u16,
        direction: QueueUiDirection,
    },
    Drag {
        from: u16,
        to: u16,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum QueueUiModifier {
    None,
    Ctrl,
    Shift,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum QueueUiDirection {
    Up,
    Down,
}
fn parse_queue_ui_action(value: &Value) -> Result<QueueUiAction, ToolError> {
    let request: QueueUiAction = serde_json::from_value(value.clone())
        .map_err(|_| ToolError::bad("Invalid finite queue UI action"))?;
    let valid = match request {
        QueueUiAction::Select { index, .. } | QueueUiAction::Arrow { index, .. } => index < 200,
        QueueUiAction::Drag { from, to } => from < 200 && to < 200,
    };
    if !valid {
        return Err(ToolError::bad("Queue UI index exceeds bound"));
    }
    Ok(request)
}
fn queue_ui_profile_allowed(data: &std::path::Path) -> bool {
    let Ok(data) = data.canonicalize() else {
        return false;
    };
    let Some(profile) = data.parent().and_then(std::path::Path::parent) else {
        return false;
    };
    let name = profile
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !cfg!(target_os = "linux")
        || profile.parent() != Some(std::path::Path::new("/tmp"))
        || !name.starts_with("burrata-launch.")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || data != profile.join("data/org.burrata.discovery")
    {
        return false;
    }
    let marker = profile.join(".burrata-isolated-profile");
    std::fs::symlink_metadata(&marker).is_ok_and(|m| {
        m.file_type().is_file() && m.len() == b"burrata isolated memory run\n".len() as u64
    }) && std::fs::read(marker).is_ok_and(|b| b == b"burrata isolated memory run\n")
}
fn queue_ui_snapshot_valid(snapshot: &Value) -> bool {
    let ids = snapshot["queueEntryIds"].as_array();
    snapshot["engine"] == "native"
        && snapshot["status"] == "paused"
        && snapshot["paused"] == true
        && snapshot["generation"].as_u64().is_some()
        && snapshot["queueRevision"].as_u64().is_some()
        && snapshot["entryId"].as_str().is_some()
        && snapshot["currentIndex"]
            .as_u64()
            .zip(ids)
            .is_some_and(|(index, ids)| ids.get(index as usize) == Some(&snapshot["entryId"]))
        && ids.is_some_and(|ids| {
            !ids.is_empty()
                && ids.len() <= 200
                && snapshot["queueTotal"].as_u64() == Some(ids.len() as u64)
                && ids
                    .iter()
                    .all(|id| id.as_str().is_some_and(|id| !id.is_empty()))
                && ids.iter().enumerate().all(|(i, id)| !ids[..i].contains(id))
        })
}
fn sanitize_queue_ui_result(value: Value) -> Result<Value, ToolError> {
    let object = value
        .as_object()
        .filter(|o| o.len() == 12)
        .ok_or_else(|| ToolError::bad("Invalid queue UI result"))?;
    let expected = [
        "protocolVersion",
        "action",
        "dispatched",
        "syntheticEvents",
        "trustedGesture",
        "movePending",
        "selectedIndices",
        "focusedIndex",
        "rowCount",
        "errorCode",
        "acknowledgedMoves",
        "mutationState",
    ];
    if object.keys().any(|key| !expected.contains(&key.as_str()))
        || value["protocolVersion"] != 1
        || value["syntheticEvents"] != true
        || value["trustedGesture"] != false
        || !matches!(value["action"].as_str(), Some("select" | "arrow" | "drag"))
        || value["dispatched"].as_bool().is_none()
        || value["movePending"].as_bool().is_none()
    {
        return Err(ToolError::bad("Invalid queue UI flags"));
    }
    let rows = value["rowCount"]
        .as_u64()
        .filter(|n| *n <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue UI count"))?;
    let indices = value["selectedIndices"]
        .as_array()
        .filter(|v| v.len() <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue selection"))?;
    if indices.iter().any(|i| i.as_u64().is_none_or(|i| i >= rows))
        || indices
            .windows(2)
            .any(|pair| pair[0].as_u64() >= pair[1].as_u64())
        || (!value["focusedIndex"].is_null()
            && value["focusedIndex"].as_u64().is_none_or(|i| i >= rows))
        || (!value["errorCode"].is_null()
            && !matches!(
                value["errorCode"].as_str(),
                Some(
                    "invalid_request"
                        | "unavailable"
                        | "stale"
                        | "busy"
                        | "unsupported_drag"
                        | "cancelled"
                        | "timeout"
                        | "move_failed"
                )
            ))
    {
        return Err(ToolError::bad("Invalid queue UI bounds"));
    }
    let moves = value["acknowledgedMoves"]
        .as_array()
        .filter(|m| m.len() <= 200)
        .ok_or_else(|| ToolError::bad("Invalid queue move acknowledgements"))?;
    if moves.iter().any(|m| {
        m.as_object()
            .is_none_or(|o| o.len() != 2 || !o.contains_key("from") || !o.contains_key("to"))
            || m["from"].as_u64().is_none_or(|n| n >= rows)
            || m["to"].as_u64().is_none_or(|n| n >= rows)
    }) || !matches!(
        value["mutationState"].as_str(),
        Some("unchanged" | "completed" | "partial_or_unknown")
    ) || (value["mutationState"] == "unchanged" && !moves.is_empty())
        || (value["mutationState"] == "completed" && moves.is_empty())
        || (value["action"] == "select" && !moves.is_empty())
        || (value["mutationState"] == "partial_or_unknown" && value["errorCode"].is_null())
    {
        return Err(ToolError::bad("Invalid queue mutation state"));
    }
    if value["errorCode"].is_null()
        && (value["dispatched"] != true
            || value["movePending"] != false
            || value["mutationState"] == "partial_or_unknown")
    {
        return Err(ToolError::bad("Incomplete queue UI acknowledgement"));
    }
    Ok(value)
}
struct PendingQueueUiGuard<'a> {
    service: &'a AutomationService,
    id: String,
}
impl Drop for PendingQueueUiGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.service.pending.lock() {
            map.remove(&self.id);
        }
        if let Ok(mut active) = self.service.queue_ui_active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        let _ = self.service.emit_event(
            "automation-queue-ui-cancelled",
            json!({"requestId":self.id}),
        );
    }
}

fn queued_acceptance_snapshot_matches(receipt: &Value, playback: &Value) -> bool {
    if playback["protocolVersion"] != 1
        || playback["queueUpdate"]["kind"] != "full"
        || playback["failureHistoryUpdate"]["kind"] != "full"
        || playback["queueRevision"] != receipt["queueRevision"]
        || playback["queueEntryIds"] != receipt["queueEntryIds"]
    {
        return false;
    }
    let Some(requested) = receipt["trackIds"].as_array() else {
        return false;
    };
    let Some(queue) = playback["queue"].as_array() else {
        return false;
    };
    if queue.len() != requested.len()
        || !queue
            .iter()
            .zip(requested)
            .all(|(row, id)| row["id"] == *id)
    {
        return false;
    }
    let Some(index) = playback["currentIndex"]
        .as_u64()
        .map(|i| i as usize)
        .filter(|i| *i < requested.len())
    else {
        return false;
    };
    playback["trackId"] == requested[index]
        && playback["entryId"] == receipt["queueEntryIds"][index]
}

fn accept_queued_projection(
    registry: &mut crate::queued_playback::Registry<Value>,
    id: &str,
    transport: &str,
    receipt: Value,
    playback: Value,
    publish: impl FnOnce(Value) -> Value,
) -> Value {
    let rejected = || json!({"accepted":false,"retryable":false});
    let Some(row) = registry.get(id) else {
        return rejected();
    };
    if row.transport != transport || row.status.terminal() {
        return rejected();
    }
    let Some(ids) = row.tracks else {
        return rejected();
    };
    let Some(received) = receipt["trackIds"]
        .as_array()
        .filter(|a| a.len() == ids.len())
    else {
        return rejected();
    };
    let Some(entries) = receipt["queueEntryIds"]
        .as_array()
        .filter(|a| a.len() == ids.len())
    else {
        return rejected();
    };
    let Some(received) = received
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
    else {
        return rejected();
    };
    let Some(entries) = entries
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
    else {
        return rejected();
    };
    if receipt["engine"] != "webview"
        || !crate::queued_playback::valid_webview_receipt(
            &ids,
            crate::queued_playback::ReceiptIdentity {
                tracks: &received,
                entries: &entries,
                revision: receipt["queueRevision"].as_str().unwrap_or(""),
                generation: receipt["acceptedGeneration"].as_u64(),
            },
        )
    {
        return rejected();
    }
    let safe = json!({"operationId":id,"status":"accepted","engine":"webview","trackIds":ids,"queueRevision":receipt["queueRevision"],"queueEntryIds":receipt["queueEntryIds"],"acceptedGeneration":receipt["acceptedGeneration"],"requestedCount":ids.len()});
    if let Some(previous) = row.receipt {
        // An identical retry is idempotent and cannot rewrite a newer projection.
        return json!({"accepted":previous==safe,"retryable":false});
    }
    if !queued_acceptance_snapshot_matches(&safe, &playback) {
        return rejected();
    }
    let ack = publish(playback);
    let published = ack["protocolVersion"] == 1 && ack["accepted"] == true;
    let accepted = published && registry.accept(id, transport, safe);
    json!({"accepted":accepted,"playbackAck":ack,"retryable":!published})
}

struct QueuedPlaybackPrepareGuard<'a> {
    service: &'a AutomationService,
    operation_id: String,
    transport: String,
}
impl Drop for QueuedPlaybackPrepareGuard<'_> {
    fn drop(&mut self) {
        let expired = self
            .service
            .queued_playback
            .lock()
            .map(|mut r| r.expire(&self.operation_id, &self.transport))
            .unwrap_or(false);
        if expired {
            let _ = self.service.emit_event(
                "automation-queued-playback-cancelled",
                json!({"operationId":self.operation_id,"requestId":self.transport}),
            );
        }
    }
}

struct PendingPlaybackGuard<'a> {
    pending: &'a Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    id: String,
}
impl<'a> PendingPlaybackGuard<'a> {
    fn new(service: &'a AutomationService, id: String) -> Self {
        Self {
            pending: &service.pending,
            id,
        }
    }
}
impl Drop for PendingPlaybackGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

struct PendingIdentifyGuard<'a> {
    events: &'a dyn crate::app_context::EventSink,
    pending: &'a Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    active: &'a Mutex<Option<String>>,
    id: String,
    resolved: bool,
}
impl PendingIdentifyGuard<'_> {
    fn disarm(&mut self) {
        self.resolved = true;
    }
}
impl Drop for PendingIdentifyGuard<'_> {
    fn drop(&mut self) {
        let was_pending = self
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&self.id))
            .is_some();
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved && was_pending {
            let _ = crate::app_context::try_emit(
                self.events,
                "automation-identify-cancelled",
                json!({"captureId":self.id}),
            );
        }
    }
}

struct PendingSearchUi {
    tx: oneshot::Sender<Result<Value, String>>,
    source_id: String,
    kind: String,
}

struct PendingSearchControl {
    tx: oneshot::Sender<Result<Value, String>>,
    action: String,
    expires_at_ms: u64,
}

fn parse_search_control_arguments(action: &str, arguments: &Value) -> Result<Value, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Arguments must be an object"))?;
    let allowed: &[&str] = match action {
        "inspect" | "inspect_cards" => &["offset", "limit"],
        "set_continue" => &["revision", "enabled"],
        "play" => &["revision", "occurrenceToken"],
        "open_card" => &["revision", "cardToken"],
        _ => return Err(ToolError::bad("Unknown search control")),
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(ToolError::bad("Unexpected search control argument"));
    }
    let mut payload = json!({"action":action});
    match action {
        "inspect" | "inspect_cards" => {
            let offset = match object.get("offset") {
                None => 0,
                Some(v) => v
                    .as_u64()
                    .filter(|v| *v <= 1_000_000)
                    .ok_or_else(|| ToolError::bad("offset must be an integer from 0 to 1000000"))?,
            };
            let limit = match object.get("limit") {
                None => 100,
                Some(v) => v
                    .as_u64()
                    .filter(|v| (1..=200).contains(v))
                    .ok_or_else(|| ToolError::bad("limit must be an integer from 1 to 200"))?,
            };
            payload["offset"] = json!(offset);
            payload["limit"] = json!(limit);
        }
        "set_continue" => {
            let revision = object
                .get("revision")
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad("valid revision UUID is required"))?;
            let enabled = object
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad("enabled is required"))?;
            payload["revision"] = json!(revision);
            payload["enabled"] = json!(enabled);
        }
        "play" | "open_card" => {
            let token_key = if action == "play" {
                "occurrenceToken"
            } else {
                "cardToken"
            };
            let revision = object
                .get("revision")
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad("valid revision UUID is required"))?;
            let token = object
                .get(token_key)
                .and_then(Value::as_str)
                .filter(|v| is_control_uuid(v))
                .ok_or_else(|| ToolError::bad(format!("valid {token_key} is required")))?;
            payload["revision"] = json!(revision);
            payload[token_key] = json!(token);
        }
        _ => return Err(ToolError::bad("Unknown search control")),
    }
    Ok(payload)
}

fn search_control_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
fn search_control_expired(expires_at_ms: u64, now_ms: u64) -> bool {
    now_ms >= expires_at_ms
}
fn search_control_completion_expired(
    action: &str,
    result: &Value,
    expires_at_ms: u64,
    now_ms: u64,
) -> bool {
    let status = result.get("status").and_then(Value::as_str).unwrap_or("");
    let acted_at_ms = match (action, status) {
        ("inspect" | "inspect_cards", "ready") => {
            result.get("observedAtMs").and_then(Value::as_u64)
        }
        ("set_continue", "complete") => result.get("appliedAtMs").and_then(Value::as_u64),
        ("play" | "open_card", "dispatched") => {
            result.get("dispatchedAtMs").and_then(Value::as_u64)
        }
        _ => None,
    };
    if matches!(
        (action, status),
        ("inspect" | "inspect_cards", "ready")
            | ("set_continue", "complete")
            | ("play" | "open_card", "dispatched")
    ) {
        acted_at_ms
            .map(|time| time >= expires_at_ms)
            .unwrap_or(true)
    } else {
        search_control_expired(expires_at_ms, now_ms)
    }
}

fn is_control_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|i| bytes[*i] == b'-')
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| [8, 13, 18, 23].contains(&i) || b.is_ascii_hexdigit())
}

fn search_control_card_kind(card: &Value) -> Result<(&str, &str), String> {
    match (card["sourceId"].as_str(), card["kind"].as_str()) {
        (Some(source @ ("spotify" | "youtube")), Some("playlist")) => Ok((source, "playlist")),
        (Some("youtube"), Some("channel")) => Ok(("youtube", "channel")),
        _ => Err("invalid search card source or kind".into()),
    }
}

fn sanitize_search_control_result(action: &str, result: &Value) -> Result<Value, String> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing status".to_string())?;
    if matches!(status, "expired" | "unavailable") {
        return Ok(json!({"status":status}));
    }
    if matches!(status, "failed" | "invalid_request") {
        return Err("search UI action failed".into());
    }
    let revision = result
        .get("revision")
        .and_then(Value::as_str)
        .filter(|v| is_control_uuid(v))
        .ok_or_else(|| "invalid revision".to_string())?;
    match (action, status) {
        ("inspect", "ready") => {
            let query = result["query"]
                .as_str()
                .filter(|v| v.len() <= 500)
                .ok_or_else(|| "invalid query".to_string())?;
            let mode = result["mode"]
                .as_str()
                .filter(|v| matches!(*v, "online" | "library"))
                .ok_or_else(|| "invalid mode".to_string())?;
            let source = result["sourceId"]
                .as_str()
                .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v))
                .ok_or_else(|| "invalid source".to_string())?;
            let kind = result["kind"]
                .as_str()
                .filter(|v| SEARCH_UI_KINDS.contains(v))
                .ok_or_else(|| "invalid kind".to_string())?;
            if (mode == "library" && source != "library")
                || (mode == "online" && source == "library")
            {
                return Err("source/mode mismatch".into());
            }
            let total = result["total"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid total".to_string())?;
            let offset = result["offset"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid offset".to_string())?;
            let rows = result["rows"]
                .as_array()
                .filter(|v| v.len() <= 200)
                .ok_or_else(|| "invalid rows".to_string())?;
            let mut safe_rows = Vec::with_capacity(rows.len());
            for row in rows {
                let token = row["occurrenceToken"]
                    .as_str()
                    .filter(|v| is_control_uuid(v))
                    .ok_or_else(|| "invalid token".to_string())?;
                let row_source = row["sourceId"]
                    .as_str()
                    .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v) && !matches!(*v, "all" | "merged"))
                    .ok_or_else(|| "invalid row source".to_string())?;
                if !matches!(source, "all" | "merged") && row_source != source {
                    return Err("result source mismatch".into());
                }
                let title = row["title"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid title".to_string())?;
                let artist = row["artist"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid artist".to_string())?;
                let duration = match &row["durationSeconds"] {
                    Value::Null => Value::Null,
                    Value::Number(n) if n.as_f64().is_some_and(|v| v.is_finite() && v > 0.0) => {
                        json!(n.as_f64().unwrap())
                    }
                    _ => return Err("invalid duration".into()),
                };
                safe_rows.push(json!({"occurrenceToken":token,"sourceId":row_source,"title":title,"artist":artist,"durationSeconds":duration}));
            }
            let has_more = result["hasMore"]
                .as_bool()
                .ok_or_else(|| "invalid hasMore".to_string())?;
            let collecting = result["collecting"]
                .as_bool()
                .ok_or_else(|| "invalid collecting".to_string())?;
            let continuation = result["continueSearch"]
                .as_bool()
                .ok_or_else(|| "invalid continuation".to_string())?;
            let query_pending = result["queryInputPending"]
                .as_bool()
                .ok_or_else(|| "invalid query state".to_string())?;
            let mut response = json!({"status":"ready","revision":revision,"query":query,"queryInputPending":query_pending,"mode":mode,"sourceId":source,"kind":kind,"continueSearch":continuation,"total":total,"offset":offset,"hasMore":has_more,"collecting":collecting,"rows":safe_rows});
            if let Some(raw) = result.get("unavailableSourceIds") {
                let sources = raw
                    .as_array()
                    .filter(|values| values.len() < SEARCH_UI_SOURCE_IDS.len())
                    .ok_or("invalid unavailable sources")?;
                let mut unavailable = Vec::with_capacity(sources.len());
                for value in sources {
                    let id = value
                        .as_str()
                        .filter(|id| {
                            !matches!(*id, "all" | "merged") && SEARCH_UI_SOURCE_IDS.contains(id)
                        })
                        .ok_or("invalid unavailable source")?;
                    if (!matches!(source, "all" | "merged") && id != source)
                        || unavailable.contains(&id)
                    {
                        return Err("invalid unavailable source".into());
                    }
                    unavailable.push(id);
                }
                response["unavailableSourceIds"] = json!(unavailable);
            }
            Ok(response)
        }
        ("inspect_cards", "ready") => {
            let total = result["total"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid total".to_string())?;
            let offset = result["offset"]
                .as_u64()
                .filter(|v| *v <= 1_000_000)
                .ok_or_else(|| "invalid offset".to_string())?;
            let cards = result["cards"]
                .as_array()
                .filter(|v| v.len() <= 200 && v.len() as u64 <= total.saturating_sub(offset))
                .ok_or_else(|| "invalid cards".to_string())?;
            let mut safe_cards = Vec::with_capacity(cards.len());
            for card in cards {
                let token = card["cardToken"]
                    .as_str()
                    .filter(|v| is_control_uuid(v))
                    .ok_or_else(|| "invalid card token".to_string())?;
                let (source, kind) = search_control_card_kind(card)?;
                let title = card["title"]
                    .as_str()
                    .filter(|v| v.len() <= 300)
                    .ok_or_else(|| "invalid title".to_string())?;
                safe_cards
                    .push(json!({"cardToken":token,"sourceId":source,"kind":kind,"title":title}));
            }
            let mut response = json!({
                "status":"ready","revision":revision,"total":total,"offset":offset,
                "hasMore":offset + (cards.len() as u64) < total,"cards":safe_cards
            });
            if let Some(groups) = result.get("groups") {
                let validated = (|| -> Result<(u64, Vec<Value>), String> {
                    let group_total = result["groupTotal"]
                        .as_u64()
                        .filter(|v| *v <= 1_000_000)
                        .ok_or_else(|| "invalid group total".to_string())?;
                    let groups = groups
                        .as_array()
                        .filter(|v| {
                            v.len() <= 40 && v.len() as u64 <= group_total.saturating_sub(offset)
                        })
                        .ok_or_else(|| "invalid groups".to_string())?;
                    let read_label = |value: &Value, limit| {
                        value
                            .as_str()
                            .filter(|v| v.len() <= limit)
                            .map(str::to_owned)
                            .ok_or_else(|| "invalid group label".to_string())
                    };
                    let mut safe_groups = Vec::with_capacity(groups.len());
                    for group in groups {
                        let kind = group["kind"]
                            .as_str()
                            .filter(|kind| {
                                matches!(
                                    *kind,
                                    "track"
                                        | "artist"
                                        | "album"
                                        | "video"
                                        | "set"
                                        | "playlist"
                                        | "profile"
                                        | "channel"
                                )
                            })
                            .ok_or_else(|| "invalid group kind".to_string())?;
                        let count = group["memberCount"]
                            .as_u64()
                            .filter(|count| (1..=1_000_000).contains(count))
                            .ok_or_else(|| "invalid group member count".to_string())?;
                        let members = group["members"]
                            .as_array()
                            .filter(|members| members.len() as u64 == count.min(24))
                            .ok_or_else(|| "invalid group members".to_string())?;
                        let mut safe_members = Vec::with_capacity(members.len());
                        for member in members {
                            let source = member["sourceId"]
                                .as_str()
                                .filter(|source| {
                                    (SEARCH_UI_SOURCE_IDS.contains(source)
                                        || matches!(*source, "beatport" | "traxsource"))
                                        && !matches!(*source, "all" | "merged")
                                })
                                .ok_or_else(|| "invalid member source".to_string())?;
                            safe_members.push(
                                json!({"sourceId":source,"title":read_label(&member["title"], 160)?,
                                "subtitle":read_label(&member["subtitle"], 160)?}),
                            );
                        }
                        safe_groups.push(
                            json!({"kind":kind,"title":read_label(&group["title"], 300)?,
                            "memberCount":count,"members":safe_members}),
                        );
                    }
                    Ok((group_total, safe_groups))
                })();
                match validated {
                    Ok((group_total, groups)) => {
                        response["groupTotal"] = json!(group_total);
                        response["groupsHaveMore"] =
                            json!(offset + (groups.len() as u64) < group_total);
                        response["groups"] = json!(groups);
                    }
                    Err(_) => response["groupsError"] = json!("invalid_group_membership"),
                }
            }
            Ok(response)
        }
        ("open_card", "dispatched") => {
            let (source, kind) = search_control_card_kind(result)?;
            Ok(json!({"status":"dispatched","revision":revision,"sourceId":source,"kind":kind}))
        }
        ("open_card", "stale") => Ok(json!({"status":"stale","revision":revision})),
        ("set_continue", "complete") => {
            let enabled = result["enabled"]
                .as_bool()
                .ok_or_else(|| "invalid preference".to_string())?;
            Ok(json!({"status":"complete","revision":revision,"enabled":enabled}))
        }
        ("set_continue", "stale") => Ok(json!({"status":"stale","revision":revision})),
        ("play", "dispatched") => {
            let source = result["sourceId"]
                .as_str()
                .filter(|v| SEARCH_UI_SOURCE_IDS.contains(v) && !matches!(*v, "all" | "merged"))
                .ok_or_else(|| "invalid source".to_string())?;
            Ok(json!({"status":"dispatched","revision":revision,"sourceId":source}))
        }
        ("play", "stale") => Ok(json!({"status":"stale","revision":revision})),
        _ => Err("unexpected search control completion".into()),
    }
}

struct PendingSearchControlGuard<'a> {
    events: &'a dyn crate::app_context::EventSink,
    pending: &'a Mutex<HashMap<String, PendingSearchControl>>,
    active: &'a Mutex<Option<String>>,
    id: String,
    resolved: bool,
}

impl Drop for PendingSearchControlGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            let _ = crate::app_context::try_emit(
                self.events,
                "automation-search-controls-cancelled",
                json!({"requestId":self.id}),
            );
        }
    }
}

struct PendingSearchUiGuard<'a> {
    events: Option<&'a dyn crate::app_context::EventSink>,
    pending: &'a Mutex<HashMap<String, PendingSearchUi>>,
    active: &'a Mutex<Option<String>>,
    id: String,
    resolved: bool,
}

impl PendingSearchUiGuard<'_> {
    fn disarm(&mut self) {
        self.resolved = true;
    }
}

impl Drop for PendingSearchUiGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            if let Some(events) = self.events {
                let _ = crate::app_context::try_emit(
                    events,
                    "automation-search-ui-cancelled",
                    json!({"requestId":self.id}),
                );
            }
        }
    }
}

struct PendingPlayerPanel {
    tx: oneshot::Sender<Result<Value, String>>,
    panel: PlayerPanel,
}
struct PendingUiNavigation {
    tx: oneshot::Sender<Result<Value, String>>,
    target: UiNavigationTarget,
}

struct PendingUiNavigationGuard<'a> {
    events: &'a dyn crate::app_context::EventSink,
    pending: &'a Mutex<HashMap<String, PendingUiNavigation>>,
    active: &'a Mutex<Option<String>>,
    id: String,
    resolved: bool,
}
impl PendingUiNavigationGuard<'_> {
    fn disarm(&mut self) {
        self.resolved = true;
    }
}
impl Drop for PendingUiNavigationGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
        if !self.resolved {
            let _ = crate::app_context::try_emit(
                self.events,
                "automation-ui-navigation-cancelled",
                json!({"requestId":self.id}),
            );
        }
    }
}

struct PendingPlayerPanelGuard<'a> {
    pending: &'a Mutex<HashMap<String, PendingPlayerPanel>>,
    active: &'a Mutex<Option<String>>,
    id: String,
}

impl Drop for PendingPlayerPanelGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
        if let Ok(mut active) = self.active.lock() {
            if active.as_deref() == Some(self.id.as_str()) {
                *active = None;
            }
        }
    }
}

const PLAYBACK_PUBLISHER_PROTOCOL: u64 = 1;
const MAX_RETIRED_PLAYBACK_CLIENTS: usize = 16;

#[derive(Default)]
struct PlaybackPublisherProtocol {
    active_client: Option<String>,
    last_sequence: u64,
    queue_revision: Option<String>,
    failure_history_revision: Option<String>,
    retired_clients: VecDeque<String>,
}

struct WebViewPlaybackState {
    fields: Value,
    queue: Arc<Vec<Value>>,
    queue_entry_ids: Arc<Vec<Value>>,
}

impl Default for WebViewPlaybackState {
    fn default() -> Self {
        Self {
            fields: json!({"status":"idle"}),
            queue: Arc::new(Vec::new()),
            queue_entry_ids: Arc::new(Vec::new()),
        }
    }
}

impl WebViewPlaybackState {
    fn watch_snapshot(&self) -> Value {
        // Watch consumers need control state, not the explicit status/query ledger.
        // Skip its Value before cloning any diagnostics, rather than clone then remove.
        let mut snapshot = if let Some(fields) = self.fields.as_object() {
            let mut projection = serde_json::Map::new();
            for (key, value) in fields {
                let value = if key == "diagnostics" {
                    if let Some(fields) = value.as_object() {
                        let mut diagnostics = serde_json::Map::new();
                        for (key, value) in fields {
                            if key != "recentTrackFailures" {
                                diagnostics.insert(key.clone(), value.clone());
                            }
                        }
                        Value::Object(diagnostics)
                    } else {
                        value.clone()
                    }
                } else {
                    value.clone()
                };
                projection.insert(key.clone(), value);
            }
            Value::Object(projection)
        } else {
            self.fields.clone()
        };
        if let Some(object) = snapshot.as_object_mut() {
            object.insert("queueTotal".into(), json!(self.queue.len()));
        }
        snapshot
    }

    fn page(&self, offset: usize, limit: usize) -> Value {
        let limit = limit.clamp(1, 200);
        let total = self.queue.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let mut page = self.fields.clone();
        if !page.is_object() {
            page = json!({});
        }
        if let Some(object) = page.as_object_mut() {
            object.insert("queue".into(), json!(self.queue[start..end]));
            object.insert(
                "queueEntryIds".into(),
                json!(self.queue_entry_ids.get(start..end).unwrap_or(&[])),
            );
            object.insert("queueTotal".into(), json!(total));
            object.insert("queueOffset".into(), json!(start));
            object.insert("queueLimit".into(), json!(limit));
            object.insert("queueHasMore".into(), json!(end < total));
        }
        page
    }
}

fn playback_update_ack(
    accepted: bool,
    need_full: bool,
    failure_history_revision: Option<&str>,
) -> Value {
    let mut ack = json!({"protocolVersion": PLAYBACK_PUBLISHER_PROTOCOL, "accepted": accepted, "needFull": need_full});
    if accepted {
        if let Some(revision) = failure_history_revision {
            ack["failureHistoryRevision"] = json!(revision);
        }
    }
    ack
}

/// Accept only the bounded failure DTO; never forward arbitrary frontend metadata.
fn sanitize_recent_track_failures(raw: &Value, revision: Option<&Value>) -> Option<Value> {
    use crate::playback::{
        safe_failure_identity, safe_failure_text, track_failure_category, MAX_RECENT_TRACK_FAILURES,
    };
    let failures = raw.as_array()?;
    if failures.len() > MAX_RECENT_TRACK_FAILURES {
        return None;
    }
    let mut safe = Vec::with_capacity(failures.len());
    for failure in failures {
        let object = failure.as_object()?;
        let queue_revision = object.get("queueRevision")?;
        if Some(queue_revision) != revision
            || !(queue_revision.as_u64().is_some()
                || queue_revision
                    .as_str()
                    .is_some_and(|value| value.len() <= 128))
        {
            return None;
        }
        let generation = object.get("generation")?.as_u64()?;
        let entry_id = safe_failure_identity(object.get("entryId")?.as_str()?)?;
        let outcome = object.get("outcome")?.as_str()?;
        if !["skipped", "queue_exhausted"].contains(&outcome) {
            return None;
        }
        let reason = object.get("reason")?.as_str()?;
        if reason.len() > 2048 {
            return None;
        }
        let mut record = json!({"queueRevision":queue_revision,"generation":generation,"entryId":entry_id,"outcome":outcome,"reason":safe_failure_text(reason,250),"category":track_failure_category(reason)});
        for key in ["trackId", "provider", "providerId", "operationId"] {
            record[key] = json!(object
                .get(key)
                .and_then(Value::as_str)
                .and_then(safe_failure_identity));
        }
        for (key, maximum) in [("title", 160), ("artist", 160), ("version", 120)] {
            record[key] = match object.get(key) {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(value)) if value.len() <= 2048 => {
                    json!(safe_failure_text(value, maximum))
                }
                _ => return None,
            };
        }
        safe.push(record);
    }
    Some(json!(safe))
}

/// A transition belongs to the accepted queue and its current occurrence.
/// Rebuild the small DTO so frontend metadata cannot leak through it.
fn sanitize_playback_transition(
    raw: &Value,
    entry_id: Option<&str>,
    ids: &[Value],
) -> Option<Value> {
    let object = raw.as_object()?;
    let from = object.get("fromEntryId")?.as_str()?;
    let to = object.get("toEntryId")?.as_str()?;
    let safe = |id: &str| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control);
    if !safe(from)
        || !safe(to)
        || from == to
        || !matches!(entry_id, Some(id) if id == from || id == to)
    {
        return None;
    }
    if ids.iter().filter(|id| id.as_str() == Some(from)).count() != 1
        || ids.iter().filter(|id| id.as_str() == Some(to)).count() != 1
    {
        return None;
    }
    let progress = object.get("progress")?.as_f64()?;
    if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
        return None;
    }
    Some(json!({"fromEntryId":from,"toEntryId":to,"progress":progress}))
}

fn replace_playback_fields(state: &mut WebViewPlaybackState, incoming: &mut Value) {
    // Capture the protocol's queue owner before removing transport fields.
    let failures = incoming
        .get("diagnostics")
        .and_then(|value| value.get("recentTrackFailures"))
        .and_then(|raw| sanitize_recent_track_failures(raw, incoming.get("queueRevision")));
    replace_playback_fields_with_history(state, incoming, failures);
}

fn replace_playback_fields_with_history(
    state: &mut WebViewPlaybackState,
    incoming: &mut Value,
    failures: Option<Value>,
) {
    if let Some(object) = incoming.as_object_mut() {
        let entry_id = object.get("entryId").and_then(Value::as_str);
        let index_matches = object
            .get("currentIndex")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| state.queue_entry_ids.get(i))
            .and_then(Value::as_str)
            == entry_id
            && entry_id.is_some()
            && state.queue_entry_ids.len() == state.queue.len();
        let transition = if index_matches {
            object
                .get("transition")
                .and_then(|raw| sanitize_playback_transition(raw, entry_id, &state.queue_entry_ids))
        } else {
            None
        };
        object.insert("transition".into(), transition.unwrap_or(Value::Null));
        if !object.get("diagnostics").is_some_and(Value::is_object) && failures.is_some() {
            object.insert("diagnostics".into(), json!({}));
        }
        if let Some(diagnostics) = object.get_mut("diagnostics").and_then(Value::as_object_mut) {
            diagnostics.remove("recentTrackFailures");
            if let Some(failures) = failures {
                diagnostics.insert("recentTrackFailures".into(), failures);
            }
        }
        object.remove("queue");
        object.remove("queueEntryIds");
        for key in [
            "protocolVersion",
            "clientId",
            "stateSequence",
            "queueRevision",
            "queueUpdate",
            "failureHistoryRevision",
            "failureHistoryUpdate",
        ] {
            object.remove(key);
        }
        object.insert("queueTotal".into(), json!(state.queue.len()));
        state.fields = Value::Object(std::mem::take(object));
    } else {
        state.fields = json!({"status":"idle","queueTotal":state.queue.len()});
    }
}

fn replace_playback_queue(
    state: &mut WebViewPlaybackState,
    incoming: &mut Value,
    same_revision: bool,
) -> bool {
    let Some(object) = incoming.as_object_mut() else {
        return false;
    };
    let Some(Value::Array(queue)) = object.remove("queue") else {
        return false;
    };
    let entry_ids = match object.remove("queueEntryIds") {
        Some(Value::Array(values)) => values,
        _ => Vec::new(),
    };
    if !same_revision {
        state.queue = Arc::new(queue);
        state.queue_entry_ids = Arc::new(entry_ids);
    }
    true
}

/// Mutates only compact control fields on unchanged queue pulses; queue pages remain Arc-backed.
fn accept_playback_update(
    protocol: &mut PlaybackPublisherProtocol,
    current: &mut WebViewPlaybackState,
    mut incoming: Value,
) -> (bool, bool) {
    let Some(object) = incoming.as_object() else {
        return (false, true);
    };
    if object.get("protocolVersion").and_then(Value::as_u64) != Some(PLAYBACK_PUBLISHER_PROTOCOL) {
        if protocol.active_client.is_some() {
            return (false, false);
        }
        if let Some(Value::Array(queue)) = incoming.get_mut("queue").and_then(|value| {
            if value.is_array() {
                Some(std::mem::replace(value, Value::Null))
            } else {
                None
            }
        }) {
            current.queue = Arc::new(queue);
            if let Some(Value::Array(ids)) = incoming.get_mut("queueEntryIds").and_then(|value| {
                if value.is_array() {
                    Some(std::mem::replace(value, Value::Null))
                } else {
                    None
                }
            }) {
                current.queue_entry_ids = Arc::new(ids);
            }
        }
        replace_playback_fields(current, &mut incoming);
        return (true, false);
    }
    let Some(client) = object
        .get("clientId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .map(str::to_owned)
    else {
        return (false, true);
    };
    let Some(sequence) = object.get("stateSequence").and_then(Value::as_u64) else {
        return (false, true);
    };
    let Some(revision) = object
        .get("queueRevision")
        .and_then(Value::as_str)
        .filter(|value| value.len() <= 128)
        .map(str::to_owned)
    else {
        return (false, true);
    };
    let Some(queue_update) = object.get("queueUpdate") else {
        return (false, true);
    };
    let kind = queue_update
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let update_revision = queue_update
        .get("queueRevision")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let new_client = protocol.active_client.as_deref() != Some(client.as_str());
    if new_client {
        if protocol
            .retired_clients
            .iter()
            .any(|retired| retired == &client)
            || kind.as_deref() != Some("full")
        {
            return (false, true);
        }
    } else if sequence <= protocol.last_sequence {
        return (false, false);
    }
    match kind.as_deref() {
        Some("full") => {
            if object.get("queue").and_then(Value::as_array).is_none() {
                return (false, true);
            }
        }
        Some("unchanged") => {
            if new_client
                || protocol.queue_revision.as_deref() != Some(revision.as_str())
                || update_revision.as_deref() != Some(revision.as_str())
            {
                return (false, true);
            }
        }
        _ => return (false, true),
    }
    // Validate the history owner and revision before mutating queue, fields, or protocol state.
    // Old publishers may omit the optional extension; they retain full-snapshot behavior.
    let failure_history = match (
        object.get("failureHistoryRevision"),
        object.get("failureHistoryUpdate"),
    ) {
        (None, None) => None,
        (Some(history_revision), Some(update)) => {
            let Some(history_revision) = history_revision.as_str().filter(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_:".contains(&byte))
            }) else {
                return (false, true);
            };
            let raw = object
                .get("diagnostics")
                .and_then(|value| value.get("recentTrackFailures"));
            match update.get("kind").and_then(Value::as_str) {
                Some("full") => {
                    let Some(failures) = raw.and_then(|raw| {
                        sanitize_recent_track_failures(raw, object.get("queueRevision"))
                    }) else {
                        return (false, true);
                    };
                    Some((history_revision.to_owned(), Some(failures)))
                }
                Some("unchanged") => {
                    if new_client
                        || kind.as_deref() == Some("full")
                        || protocol.queue_revision.as_deref() != Some(revision.as_str())
                        || protocol.failure_history_revision.as_deref() != Some(history_revision)
                        || update.get("failureHistoryRevision").and_then(Value::as_str)
                            != Some(history_revision)
                        || raw.is_some()
                        || !current.fields["diagnostics"]["recentTrackFailures"].is_array()
                    {
                        return (false, true);
                    }
                    Some((history_revision.to_owned(), None))
                }
                _ => return (false, true),
            }
        }
        _ => return (false, true),
    };
    if kind.as_deref() == Some("full") {
        let same_revision =
            !new_client && protocol.queue_revision.as_deref() == Some(revision.as_str());
        if !replace_playback_queue(current, &mut incoming, same_revision) {
            return (false, true);
        }
    }
    if new_client {
        if let Some(previous) = protocol.active_client.replace(client) {
            protocol.retired_clients.push_back(previous);
            while protocol.retired_clients.len() > MAX_RETIRED_PLAYBACK_CLIENTS {
                protocol.retired_clients.pop_front();
            }
        }
    }
    protocol.last_sequence = sequence;
    protocol.queue_revision = Some(revision);
    if let Some((history_revision, failures)) = failure_history {
        // Move the retained Value on unchanged pulses; no history allocation, clone, or scan.
        let failures = failures.or_else(|| {
            current
                .fields
                .get_mut("diagnostics")
                .and_then(|value| value.get_mut("recentTrackFailures"))
                .map(Value::take)
        });
        protocol.failure_history_revision = Some(history_revision);
        replace_playback_fields_with_history(current, &mut incoming, failures);
    } else {
        protocol.failure_history_revision = None;
        replace_playback_fields(current, &mut incoming);
    }
    (true, false)
}

const AUTOMATION_AUDIT_CAPACITY: usize = 1_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutomationAuditEntry {
    tool: String,
    token_scope: &'static str,
    at: chrono::DateTime<chrono::Utc>,
    outcome_code: &'static str,
}

#[derive(Default)]
struct AutomationAudit(Mutex<VecDeque<AutomationAuditEntry>>);

struct PendingAutomationAudit<'a> {
    audit: &'a AutomationAudit,
    entry: Option<AutomationAuditEntry>,
}

impl AutomationAudit {
    fn begin(&self, tool: &str, scope: AutomationCredentialScope) -> PendingAutomationAudit<'_> {
        let entry =
            matches!(tool_scope(tool), Some("control" | "manage")).then(|| AutomationAuditEntry {
                tool: tool.to_owned(),
                token_scope: if scope == AutomationCredentialScope::Full {
                    "full"
                } else {
                    "read"
                },
                at: chrono::Utc::now(),
                outcome_code: "INCOMPLETE",
            });
        PendingAutomationAudit { audit: self, entry }
    }

    fn latest(&self, limit: usize) -> Result<Vec<AutomationAuditEntry>, ToolError> {
        let entries = self
            .0
            .lock()
            .map_err(|_| ToolError::failed("Automation audit is unavailable"))?;
        Ok(entries
            .iter()
            .rev()
            .take(limit.min(AUTOMATION_AUDIT_CAPACITY))
            .cloned()
            .collect())
    }
}

impl PendingAutomationAudit<'_> {
    fn finish(&mut self, outcome_code: &'static str) {
        if let Some(entry) = &mut self.entry {
            entry.outcome_code = outcome_code;
        }
    }
}

impl Drop for PendingAutomationAudit<'_> {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        if let Ok(mut entries) = self.audit.0.lock() {
            if entries.len() == AUTOMATION_AUDIT_CAPACITY {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
    }
}

pub struct AutomationService {
    app: tauri::AppHandle,
    events: Arc<dyn crate::app_context::EventSink>,
    store: Arc<Store>,
    acquisition: Arc<AcquisitionManager>,
    artists: Arc<ArtistService>,
    connections: Arc<ConnectionManager>,
    analysis: Arc<AnalysisManager>,
    history: Arc<PlaybackHistory>,
    data_dir: PathBuf,
    token: Mutex<String>,
    read_only_token: Mutex<String>,
    playback_state: Mutex<WebViewPlaybackState>,
    playback_publisher: Mutex<PlaybackPublisherProtocol>,
    playback_updates: tokio::sync::watch::Sender<Value>,
    playback: OnceLock<Arc<PlaybackService>>,
    queued_playback: Arc<Mutex<crate::queued_playback::Registry<Value>>>,
    queued_notify: Arc<tokio::sync::Notify>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    identify_pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    identify_active: Mutex<Option<String>>,
    search_ui_pending: Mutex<HashMap<String, PendingSearchUi>>,
    search_ui_active: Mutex<Option<String>>,
    search_control_pending: Mutex<HashMap<String, PendingSearchControl>>,
    search_control_active: Mutex<Option<String>>,
    player_panel_pending: Mutex<HashMap<String, PendingPlayerPanel>>,
    player_panel_active: Mutex<Option<String>>,
    queue_ui_active: Mutex<Option<String>>,
    ui_navigation_pending: Mutex<HashMap<String, PendingUiNavigation>>,
    ui_navigation_active: Mutex<Option<String>>,
    release_download_operations: Mutex<HashMap<String, Value>>,
    frontend_ready: AtomicBool,
    /// Compact, user-data-free frontend startup timings (step name -> ms).
    startup_timings: Mutex<Option<Value>>,
    created_epoch_ms: f64,
    autotag: Mutex<Option<Arc<crate::autotag::AutoTagger>>>,
    remote_playlists:
        std::sync::RwLock<Option<Arc<crate::remote_playlists::RemotePlaylistService>>>,
    audit: AutomationAudit,
    mutations: tokio::sync::Mutex<()>,
}

/// Accept only a flat map of short ASCII step names to bounded millisecond values.
fn sanitize_startup_timings(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let mut safe = serde_json::Map::new();
    for (key, value) in object.iter().take(64) {
        let valid_key = !key.is_empty()
            && key.len() <= 64
            && key.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':')
            });
        let Some(ms) = value.as_f64() else { continue };
        if valid_key && ms.is_finite() && (0.0..=3_600_000.0).contains(&ms) {
            safe.insert(key.clone(), json!(ms.round()));
        }
    }
    (!safe.is_empty()).then_some(Value::Object(safe))
}

impl AutomationService {
    /// Deliver a UI event through the service's `EventSink`.
    fn emit_event<T: serde::Serialize>(&self, event: &str, payload: T) -> Result<(), String> {
        crate::app_context::try_emit(self.events.as_ref(), event, payload)
    }

    pub fn new(
        app: tauri::AppHandle,
        events: Arc<dyn crate::app_context::EventSink>,
        store: Arc<Store>,
        acquisition: Arc<AcquisitionManager>,
        artists: Arc<ArtistService>,
        connections: Arc<ConnectionManager>,
        analysis: Arc<AnalysisManager>,
        history: Arc<PlaybackHistory>,
        data_dir: PathBuf,
    ) -> Arc<Self> {
        let service = Arc::new(Self {
            app,
            events,
            store,
            acquisition,
            artists,
            connections,
            analysis,
            history,
            data_dir,
            token: Mutex::new(Uuid::new_v4().to_string()),
            read_only_token: Mutex::new(Uuid::new_v4().to_string()),
            playback_state: Mutex::new(WebViewPlaybackState::default()),
            playback_publisher: Mutex::new(PlaybackPublisherProtocol::default()),
            playback_updates: tokio::sync::watch::channel(json!({"status":"idle","queueTotal":0}))
                .0,
            playback: OnceLock::new(),
            queued_playback: Arc::new(Mutex::new(crate::queued_playback::Registry::new(128))),
            queued_notify: Arc::new(tokio::sync::Notify::new()),
            pending: Mutex::new(HashMap::new()),
            identify_pending: Mutex::new(HashMap::new()),
            identify_active: Mutex::new(None),
            search_ui_pending: Mutex::new(HashMap::new()),
            search_ui_active: Mutex::new(None),
            search_control_pending: Mutex::new(HashMap::new()),
            search_control_active: Mutex::new(None),
            player_panel_pending: Mutex::new(HashMap::new()),
            player_panel_active: Mutex::new(None),
            queue_ui_active: Mutex::new(None),
            ui_navigation_pending: Mutex::new(HashMap::new()),
            ui_navigation_active: Mutex::new(None),
            release_download_operations: Mutex::new(HashMap::new()),
            frontend_ready: AtomicBool::new(false),
            startup_timings: Mutex::new(None),
            created_epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            autotag: Mutex::new(None),
            remote_playlists: std::sync::RwLock::new(None),
            audit: AutomationAudit::default(),
            mutations: tokio::sync::Mutex::new(()),
        });
        let _ = service.load_or_create_token();
        service
    }
    pub fn set_autotag_manager(&self, manager: Arc<crate::autotag::AutoTagger>) {
        if let Ok(mut slot) = self.autotag.lock() {
            *slot = Some(manager);
        }
    }
    pub fn set_remote_service(&self, service: Arc<crate::remote_playlists::RemotePlaylistService>) {
        if let Ok(mut slot) = self.remote_playlists.write() {
            *slot = Some(service);
        }
    }
    fn remote_service(
        &self,
    ) -> Result<Arc<crate::remote_playlists::RemotePlaylistService>, ToolError> {
        self.remote_playlists
            .read()
            .map_err(|_| ToolError::failed("Remote playlist service is unavailable"))?
            .clone()
            .ok_or_else(|| ToolError::failed("Remote playlist service is unavailable"))
    }
    pub fn set_playback_service(&self, playback: Arc<PlaybackService>) {
        let _ = self.playback.set(playback);
    }
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/automation/tools", get(list_tools))
            .route("/automation/call", post(call_tool))
            .with_state(self.clone())
            .layer(DefaultBodyLimit::max(AUTOMATION_REQUEST_BODY_LIMIT))
    }
    /// Call after the shared loopback listener is bound. The token is independent
    /// from the browser bridge token and the file is owner-readable only.
    pub fn set_base_url(&self, base_url: &str) -> Result<(), String> {
        let mut url = url::Url::parse(base_url).map_err(|_| "Invalid automation listener URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url
                .host_str()
                .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]" | "::1"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Automation URL must use loopback".into());
        }
        let path = url.path().trim_end_matches('/').to_owned();
        url.set_path(&format!("{path}/automation"));
        let token = self
            .token
            .lock()
            .map_err(|_| "Automation token lock unavailable")?
            .clone();
        write_automation_discovery(&self.data_dir, "automation.json", &url, token.clone())?;
        let read_only_token = self
            .read_only_token
            .lock()
            .map_err(|_| "Automation read-only token lock unavailable")?
            .clone();
        if read_only_token.is_empty() || read_only_token == token {
            return Err("Automation read-only token is invalid".into());
        }
        write_automation_discovery(
            &self.data_dir,
            "automation-read.json",
            &url,
            read_only_token,
        )
    }

    fn load_or_create_token(&self) -> Result<(), String> {
        let load = |name| {
            std::fs::read(self.data_dir.join(name))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<AutomationFile>(&bytes).ok())
                .map(|file| file.token)
                .filter(|token| !token.is_empty())
        };
        let mut full = self.token.lock().map_err(|_| "token lock unavailable")?;
        if let Some(token) = load("automation.json") {
            *full = token;
        }
        // Read-only credentials are rotated at process startup, including
        // after a factory reset. A stale discovery file cannot regrant access.
        Ok(())
    }

    fn credential_scope(&self, headers: &HeaderMap) -> Option<AutomationCredentialScope> {
        let full = self.token.lock().ok()?;
        let read_only = self.read_only_token.lock().ok()?;
        automation_credential_scope(headers, &full, &read_only)
    }

    pub fn permissions(&self) -> Result<AutomationPermissions, String> {
        let raw = self
            .store
            .get_json_preference(PERMISSIONS_KEY)
            .map_err(|e| e.to_string())?;
        raw.map(serde_json::from_value)
            .transpose()
            .map(|v| v.unwrap_or_default())
            .map_err(|e| e.to_string())
    }
    pub fn set_permissions(&self, p: AutomationPermissions) -> Result<(), String> {
        self.store
            .set_json_preference(
                PERMISSIONS_KEY,
                &serde_json::to_value(p).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
    }
    pub fn set_permission_values(&self, control: bool, manage: bool) -> Result<Value, String> {
        self.set_permissions(AutomationPermissions {
            read: true,
            control,
            manage,
        })?;
        Ok(self.status())
    }
    pub fn status(&self) -> Value {
        let p = self.permissions().unwrap_or_default();
        let state = self.playback_snapshot();
        let mut status = json!({"running":true,"permissions":{"read":p.read,"control":p.control,"manage":p.manage},"playback":state.clone()});
        if let Ok(settings) = self.store.settings() {
            insert_automation_matching_level(&mut status, &settings);
        }
        if let Some(timings) = self
            .startup_timings
            .lock()
            .ok()
            .and_then(|value| value.clone())
        {
            if let Some(object) = status.as_object_mut() {
                object.insert("startupTimings".into(), timings);
            }
        }
        if self.native_playback_enabled() {
            if let Some(object) = status.as_object_mut() {
                if let Some(engine) = state.get("engine") {
                    object.insert("playbackEngine".into(), engine.clone());
                }
                if let Some(quality) = state.get("quality") {
                    object.insert("playbackQuality".into(), quality.clone());
                }
            }
        }
        if let Some(app_state) = self.app.try_state::<crate::AppState>() {
            let managed = app_state.managed_provider_session.status();
            if let Some(object) = status.as_object_mut() {
                object.insert(
                    "managedProviderSession".into(),
                    managed_provider_qualification_status(&managed),
                );
                if let Some(metrics) = app_state.store.connection_wait_metrics() {
                    object.insert("diagnostics".into(), json!({"storeConnectionWait":metrics}));
                }
            }
        }
        status
    }
    fn status_summary(&self) -> Result<Value, ToolError> {
        let state = self.playback_tracking_snapshot();
        let accounts = self
            .app
            .try_state::<crate::AppState>()
            .map(|app| app.managed_provider_session.status());
        let (downloads, analyses) = self.store.with_backup_connection(|connection| {
            let downloads = connection.query_row(
                "SELECT COUNT(*) FROM download_jobs WHERE state NOT IN ('completed','failed','interrupted','cancelled')",
                [], |row| row.get::<_, u64>(0),
            ).map_err(|error| error.to_string())?;
            let analyses = connection.query_row(
                "SELECT COUNT(DISTINCT asset_id) FROM asset_analyses WHERE status IN ('queued','running')",
                [], |row| row.get::<_, u64>(0),
            ).map_err(|error| error.to_string())?;
            Ok((downloads, analyses))
        }).map_err(ToolError::failed)?;
        let mut summary = compact_app_status(
            &state,
            accounts
                .as_ref()
                .is_some_and(|status| status.spotify_account_id.is_some()),
            accounts
                .as_ref()
                .is_some_and(|status| status.youtube_account_id.is_some()),
            downloads,
            analyses,
        );
        if let Some(phases) = crate::startup_phases::snapshot() {
            summary["startupPhasesMs"] = json!(phases);
        }
        Ok(summary)
    }

    pub fn update_playback_state(&self, state: Value) -> Value {
        if self.native_playback_enabled() {
            return playback_update_ack(false, false, None);
        }
        let Ok(mut protocol) = self.playback_publisher.lock() else {
            return playback_update_ack(false, true, None);
        };
        let Ok(mut current) = self.playback_state.lock() else {
            return playback_update_ack(false, true, None);
        };
        let (accepted, need_full) = accept_playback_update(&mut protocol, &mut current, state);
        if accepted {
            self.playback_updates.send_replace(current.watch_snapshot());
        }
        playback_update_ack(
            accepted,
            need_full,
            protocol.failure_history_revision.as_deref(),
        )
    }
    pub fn playback_snapshot(&self) -> Value {
        self.playback_snapshot_page(0, 50)
    }
    /// Minimal metadata used to compare WebView source identity without paging queue entries.
    pub fn playback_tracking_snapshot(&self) -> Value {
        if let Some(playback) = self
            .playback
            .get()
            .filter(|playback| playback.native_enabled())
        {
            let mut snapshot = playback.snapshot_page(0, 1);
            strip_native_playback_fields(&mut snapshot);
            return snapshot;
        }
        self.playback_state
            .lock()
            .map(|state| state.watch_snapshot())
            .unwrap_or_else(|_| json!({"status":"idle"}))
    }
    pub fn playback_snapshot_page(&self, offset: usize, limit: usize) -> Value {
        if let Some(playback) = self.playback.get().filter(|p| p.native_enabled()) {
            let mut snapshot = playback.snapshot_page(offset, limit);
            strip_native_playback_fields(&mut snapshot);
            return snapshot;
        }
        self.playback_state
            .lock()
            .map(|state| state.page(offset,limit))
            .unwrap_or_else(|_| json!({"status":"idle","queue":[],"queueEntryIds":[],"queueTotal":0,"queueOffset":0,"queueLimit":limit.clamp(1,200),"queueHasMore":false}))
    }
    pub fn subscribe_playback_state(&self) -> tokio::sync::watch::Receiver<Value> {
        let Some(playback) = self.playback.get().cloned() else {
            return self.playback_updates.subscribe();
        };
        playback.subscribe()
    }

    fn native_playback_enabled(&self) -> bool {
        self.playback
            .get()
            .is_some_and(|playback| playback.native_enabled())
    }
    /// Same-session desktop media controls use the shared player, independently of AI permissions.
    pub async fn system_playback(
        &self,
        action: &str,
        position: Option<f64>,
        volume: Option<f64>,
        mode: Option<String>,
    ) -> Result<Value, String> {
        if !matches!(
            action,
            "resume"
                | "pause"
                | "next"
                | "previous"
                | "stop"
                | "seek"
                | "volume"
                | "shuffle"
                | "repeat"
                | "openUri"
        ) {
            return Err("Unsupported system playback action".into());
        }
        self.playback(action, vec![], mode, position, volume)
            .await
            .map_err(|e| e.message)
    }
    pub fn set_frontend_ready(&self, ready: bool) {
        self.frontend_ready.store(ready, Ordering::Release);
    }
    /// Keep only the first startup report of this process. `time_origin_ms` is the
    /// WebView's `performance.timeOrigin`, compared with this service's creation.
    pub fn record_startup_timings(&self, timings: Option<&Value>, time_origin_ms: Option<f64>) {
        let Some(mut timings) = timings.and_then(sanitize_startup_timings) else {
            return;
        };
        if let (Some(origin), Some(object)) = (time_origin_ms, timings.as_object_mut()) {
            if origin.is_finite() && self.created_epoch_ms > 0.0 {
                let offset = (origin - self.created_epoch_ms).round();
                if offset.abs() < 600_000.0 {
                    object.insert("webview.originAfterAutomationMs".into(), json!(offset));
                }
            }
        }
        if let Ok(mut current) = self.startup_timings.lock() {
            if current.is_none() {
                *current = Some(timings);
            }
        }
    }
    pub(crate) fn record_startup_library_page(&self, elapsed_ms: Option<f64>) {
        let Some(ms) = elapsed_ms.filter(|value| (0.0..=3_600_000.0).contains(value)) else {
            return;
        };
        if let Ok(mut timings) = self.startup_timings.lock() {
            if let Some(Value::Object(timings)) = timings.as_mut() {
                timings
                    .entry("library.firstPage")
                    .or_insert(json!(ms.round()));
            }
        }
    }

    async fn resize_app_window(&self, arguments: &Value) -> Result<Value, ToolError> {
        let request = parse_resize_window_request(arguments)?;
        let window = self
            .app
            .get_webview_window("main")
            .ok_or_else(|| ToolError::failed("Main application window is unavailable"))?;
        let before_maximized = window
            .is_maximized()
            .map_err(|error| ToolError::failed(error.to_string()))?;
        let before_size = logical_window_size(&window)?;
        let restore_maximized = request.restore_maximized.unwrap_or(before_maximized);

        if before_maximized {
            window
                .unmaximize()
                .map_err(|error| ToolError::failed(error.to_string()))?;
        }
        if let Err(error) = window.set_size(tauri::LogicalSize::new(
            request.width as f64,
            request.height as f64,
        )) {
            if restore_maximized {
                let _ = window.maximize();
            }
            return Err(ToolError::failed(error.to_string()));
        }
        if restore_maximized {
            window
                .maximize()
                .map_err(|error| ToolError::failed(error.to_string()))?;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let after_size = logical_window_size(&window)?;
        let after_maximized = window
            .is_maximized()
            .map_err(|error| ToolError::failed(error.to_string()))?;
        Ok(json!({
            "before": {"innerSize": before_size, "maximized": before_maximized},
            "after": {"innerSize": after_size, "maximized": after_maximized}
        }))
    }
    pub(crate) fn complete_layout_request(&self, id: &str, report: Value) {
        if let Some(operation_id) = id
            .strip_prefix("release-download:")
            .or_else(|| id.strip_prefix("local-playlist-download:"))
        {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(operation_id) {
                    if matches!(
                        operation["status"].as_str(),
                        Some("completed" | "cancelled" | "busy" | "empty" | "failed")
                    ) {
                        return;
                    }
                    let receipt = sanitize_release_download_receipt(&report).unwrap_or_else(|_| json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]}));
                    let status = receipt["status"].as_str().unwrap_or("failed").to_owned();
                    operation["receipt"] = receipt;
                    operation["status"] = json!(status);
                }
            }
            return;
        }
        let result = if id.starts_with("queue-ui:") {
            sanitize_queue_ui_result(report)
        } else if id.starts_with("webview-media:") {
            sanitize_webview_media_inspection(report)
        } else {
            sanitize_playback_layout(report).map(|mut report| {
            let snapshot = self.playback_snapshot_page(0, 1);
            let own_directory = self.app.path().app_data_dir().ok().map(|path| path.join("artwork"));
            let cached_path = snapshot["track"]["artworkFilePath"].as_str().map(std::path::Path::new);
            let in_own_directory = cached_path.zip(own_directory.as_ref()).is_some_and(|(path, directory)| path.parent() == Some(directory.as_path()));
            let scope = self.app.asset_protocol_scope();
            report["nativeArtwork"] = json!({
                "cachedPathPresent":cached_path.is_some(),
                "cachedPathInOwnDirectory":in_own_directory,
                "cachedFileExists":in_own_directory && cached_path.is_some_and(std::path::Path::is_file),
                "cachedFileGranted":in_own_directory && cached_path.is_some_and(|path|scope.is_allowed(path)),
                "cacheDirectoryGranted":own_directory.is_some_and(|path|scope.is_allowed(path.join("scope-check.jpg")))
            });
            report
            })
        }.map_err(|error| error.message);
        if let Ok(mut pending) = self.pending.lock() {
            if let Some(tx) = pending.remove(id) {
                let _ = tx.send(result);
            }
        }
    }

    pub(crate) fn complete_stereo_diagnostic_request(
        &self,
        id: &str,
        raw: Value,
    ) -> Result<(), String> {
        if !id.starts_with("webview-stereo-diagnostic:") {
            return Err("Invalid stereo diagnostic request identifier".into());
        }
        let track_id = raw
            .get("trackId")
            .and_then(Value::as_str)
            .filter(|value| value.starts_with("local:") && value.len() <= 128)
            .ok_or("Invalid stereo diagnostic track identity")?;
        let session_id = raw
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .ok_or("Invalid stereo diagnostic playback session")?;
        let source_generation = raw
            .get("sourceGeneration")
            .and_then(Value::as_u64)
            .ok_or("Invalid stereo diagnostic source generation")?;
        let seek_serial = raw
            .get("seekSerial")
            .and_then(Value::as_u64)
            .ok_or("Invalid stereo diagnostic seek serial")?;
        let current_index = raw
            .get("currentIndex")
            .and_then(Value::as_i64)
            .filter(|value| (0..500).contains(value))
            .ok_or("Invalid stereo diagnostic queue index")?;
        let queue_total = raw
            .get("queueTotal")
            .and_then(Value::as_u64)
            .filter(|value| (1..=500).contains(value))
            .ok_or("Invalid stereo diagnostic queue size")?;
        let entry_id = raw
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .ok_or("Invalid stereo diagnostic queue entry")?;
        let queue_track_id = raw
            .get("queueTrackId")
            .and_then(Value::as_str)
            .filter(|value| *value == track_id)
            .ok_or("Stereo diagnostic queue track did not match its active track")?;
        let capture = sanitize_webview_stereo_diagnostic(
            raw.get("capture")
                .ok_or("Missing stereo diagnostic capture")?,
        )?;
        let sanitized = json!({
            "trackId":track_id,"sessionId":session_id,"sourceGeneration":source_generation,
            "seekSerial":seek_serial,"currentIndex":current_index,"queueTotal":queue_total,
            "entryId":entry_id,"queueTrackId":queue_track_id,"capture":capture
        });
        let pending = self
            .pending
            .lock()
            .map_err(|_| "Stereo diagnostic response registry is unavailable")?
            .remove(id)
            .ok_or("Stereo diagnostic request is no longer pending")?;
        let _ = pending.send(Ok(sanitized));
        Ok(())
    }

    fn start_release_download(&self, arguments: &Value) -> Result<Value, ToolError> {
        let (id, request) = prepare_release_download_request(arguments)?;
        let mut operations = self
            .release_download_operations
            .lock()
            .map_err(|_| ToolError::failed("Download operation registry unavailable"))?;
        let (operation, is_new) =
            register_release_download_operation(&mut operations, &id, request)?;
        if !is_new {
            return Ok(operation);
        }
        drop(operations);
        let mut event = operation["request"].clone();
        event["operationId"] = json!(id);
        if self
            .emit_event("automation-release-download", event)
            .is_err()
        {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(&id) {
                    operation["status"] = json!("failed");
                    operation["receipt"] = json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]});
                }
            }
            return Err(ToolError::failed(
                "Could not deliver release download request",
            ));
        }
        Ok(operation)
    }
    fn start_local_playlist_download(&self, arguments: &Value) -> Result<Value, ToolError> {
        let (id, request) = prepare_local_playlist_download_request(arguments)?;
        let mut operations = self
            .release_download_operations
            .lock()
            .map_err(|_| ToolError::failed("Download operation registry unavailable"))?;
        let (operation, is_new) =
            register_release_download_operation(&mut operations, &id, request)?;
        if !is_new {
            return Ok(operation);
        }
        drop(operations);
        let mut event = operation["request"].clone();
        event["operationId"] = json!(id);
        if self
            .emit_event("automation-local-playlist-download", event)
            .is_err()
        {
            if let Ok(mut operations) = self.release_download_operations.lock() {
                if let Some(operation) = operations.get_mut(&id) {
                    operation["status"] = json!("failed");
                    operation["receipt"] = json!({"status":"failed","requestedCount":0,"completedCount":0,"queuedJobs":[],"skipped":[],"failed":[]});
                }
            }
            return Err(ToolError::failed(
                "Could not deliver local playlist download request",
            ));
        }
        Ok(operation)
    }
    async fn inspect_playback_layout(&self) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let snapshot = self.playback_snapshot_page(0, 1);
        let artwork_path = snapshot["track"]["artworkFilePath"]
            .as_str()
            .map(std::path::PathBuf::from);
        let artwork_observation =
            crate::artwork_resource_probe::start(&self.app, artwork_path).await;
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ToolError::failed("Player layout inspection is unavailable"))?
            .insert(id.clone(), tx);
        let _pending_guard = PendingPlaybackGuard::new(self, id.clone());
        if let Err(error) = self.emit_event(
            "automation-inspect-playback-layout",
            json!({"requestId":id}),
        ) {
            self.remove_pending_playback(&id);
            return Err(ToolError::failed(error.to_string()));
        }
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(mut layout))) => {
                artwork_observation.wait_until_finished().await;
                layout["artworkResource"] = artwork_observation.snapshot();
                Ok(layout)
            }
            Ok(Ok(Err(error))) => Err(ToolError::failed(error)),
            Ok(Err(_)) => Err(ToolError::failed("Player layout response channel closed")),
            Err(_) => {
                self.remove_pending_playback(&id);
                Err(ToolError {
                    code: "TIMEOUT",
                    message: "Player layout inspection timed out".into(),
                })
            }
        }
    }

    pub(crate) fn complete_player_panel_request(&self, id: &str, panel: &str, status: &str) {
        let pending = self
            .player_panel_pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_player_panel_completion(pending.panel, panel, status);
            let _ = pending.tx.send(result);
        }
        if let Ok(mut active) = self.player_panel_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
    }

    async fn interact_queue_ui(&self, arguments: &Value) -> Result<Value, ToolError> {
        let action = parse_queue_ui_action(arguments)?;
        let data = self
            .app
            .path()
            .app_data_dir()
            .map_err(|_| ToolError::failed("App data is unavailable"))?;
        if !queue_ui_profile_allowed(&data) {
            return Err(ToolError {
                code: "ISOLATED_PROFILE_REQUIRED",
                message: "Queue UI verification requires a marked isolated profile".into(),
            });
        }
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "Player UI is not ready".into(),
            });
        }
        let playback = self
            .playback
            .get()
            .filter(|p| p.native_enabled())
            .ok_or_else(|| ToolError::bad("Native paused queue required"))?;
        let before = playback.snapshot_page(0, 200);
        if !queue_ui_snapshot_valid(&before) {
            return Err(ToolError::bad(
                "Distinct paused native queue occurrences required",
            ));
        }
        let id = format!("queue-ui:{}", Uuid::new_v4());
        {
            let mut active = self
                .queue_ui_active
                .lock()
                .map_err(|_| ToolError::failed("Queue UI control unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "Queue UI interaction already pending".into(),
                });
            }
            *active = Some(id.clone());
        }
        let _guard = PendingQueueUiGuard {
            service: self,
            id: id.clone(),
        };
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ToolError::failed("Queue UI response unavailable"))?
            .insert(id.clone(), tx);
        self.emit_event("automation-queue-ui",json!({"requestId":id,"action":action,"context":{"generation":before["generation"],"queueRevision":before["queueRevision"],"entryId":before["entryId"],"trackId":before["trackId"],"rowCount":before["queueTotal"]}})).map_err(|_|ToolError::failed("Queue UI dispatch unavailable"))?;
        let result = match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => result,
            Ok(Ok(Err(_))) => return Err(ToolError::failed("Queue UI completion invalid")),
            Ok(Err(_)) => return Err(ToolError::failed("Queue UI response closed")),
            Err(_) => {
                return Err(ToolError {
                    code: "TIMEOUT",
                    message: "Queue UI interaction timed out; state must be inspected before retry"
                        .into(),
                });
            }
        };
        if result["action"] != arguments["action"] || result["rowCount"] != before["queueTotal"] {
            return Err(ToolError::bad("Queue UI completion mismatched"));
        }
        let after = playback.snapshot_page(0, 200);
        let mut expected = before["queueEntryIds"].as_array().unwrap().clone();
        let moves = result["acknowledgedMoves"].as_array().unwrap();
        for movement in moves {
            let entry = expected.remove(movement["from"].as_u64().unwrap() as usize);
            expected.insert(movement["to"].as_u64().unwrap() as usize, entry);
        }
        if !queue_ui_snapshot_valid(&after)
            || after["generation"] != before["generation"]
            || after["entryId"] != before["entryId"]
            || after["position"] != before["position"]
            || after["volume"] != before["volume"]
            || after["queueEntryIds"].as_array() != Some(&expected)
            || after["queueRevision"].as_u64()
                != before["queueRevision"]
                    .as_u64()
                    .and_then(|r| r.checked_add(moves.len() as u64))
        {
            return Err(ToolError {
                code: "STALE_QUEUE_UI",
                message: "Queue changed during interaction; partial mutation is possible, inspect before retry".into(),
            });
        }
        Ok(result)
    }

    async fn set_player_panel(&self, panel: PlayerPanel) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .player_panel_active
                .lock()
                .map_err(|_| ToolError::failed("Player panel control is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A player panel request is already running".into(),
                });
            }
            self.player_panel_pending
                .lock()
                .map_err(|_| ToolError::failed("Player panel control is unavailable"))?
                .insert(id.clone(), PendingPlayerPanel { tx, panel });
            *active = Some(id.clone());
        }
        let _guard = PendingPlayerPanelGuard {
            pending: &self.player_panel_pending,
            active: &self.player_panel_active,
            id: id.clone(),
        };
        self.emit_event(
            "automation-player-panel",
            json!({"requestId":id,"panel":panel.as_str()}),
        )
        .map_err(|error| ToolError::failed(error.to_string()))?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(_))) => Err(ToolError::failed("Player panel response was invalid")),
            Ok(Err(_)) => Err(ToolError::failed("Player panel response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Player panel request timed out".into(),
            }),
        }
    }

    pub(crate) fn complete_ui_navigation_request(
        &self,
        id: &str,
        destination: &str,
        status: &str,
        release_revision: Option<&str>,
        track_count: Option<usize>,
        collection_revision: Option<&str>,
        classical_page: Option<&Value>,
        navigation_timings: Option<&Value>,
    ) {
        let pending = self
            .ui_navigation_pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_ui_navigation_completion(&pending.target, destination, status)
                .and_then(|mut result| {
                    if matches!(pending.target, UiNavigationTarget::CatalogRelease(_, _))
                        && status == "complete"
                    {
                        let revision = release_revision
                            .filter(|value| !value.is_empty() && value.len() <= 128)
                            .ok_or_else(|| {
                                "Catalog release completion omitted its loaded revision".to_string()
                            })?;
                        let count = track_count
                            .filter(|value| *value > 0 && *value <= 500)
                            .ok_or_else(|| {
                                "Catalog release completion omitted a valid track count".to_string()
                            })?;
                        result["releaseRevision"] = json!(revision);
                        result["trackCount"] = json!(count);
                    }
                    if matches!(pending.target, UiNavigationTarget::LocalPlaylist(_))
                        && status == "complete"
                    {
                        let count = track_count
                            .filter(|value| *value <= MAX_LOCAL_PLAYLIST_NAVIGATION_ROWS)
                            .ok_or_else(|| {
                                "Local playlist completion omitted a valid track count".to_string()
                            })?;
                        let revision = collection_revision
                            .filter(|value| {
                                validate_playlist_navigation_revision(value, count).is_ok()
                            })
                            .ok_or_else(|| {
                                "Local playlist completion omitted its matching collection revision"
                                    .to_string()
                            })?;
                        result["collectionRevision"] = json!(revision);
                        result["trackCount"] = json!(count);
                    }
                    if matches!(
                        pending.target,
                        UiNavigationTarget::LibraryComposer(_) | UiNavigationTarget::LibraryWork(_)
                    ) && status == "complete"
                    {
                        result["classicalPage"] = classical_page
                            .and_then(sanitize_classical_page)
                            .ok_or_else(|| {
                                "Composer page completion omitted the opened composer".to_string()
                            })?;
                    }
                    if status == "complete" {
                        if let Some(timings) =
                            navigation_timings.and_then(sanitize_navigation_timings)
                        {
                            result["navigationTimings"] = timings;
                        }
                    }
                    Ok(result)
                });
            if let Ok(mut active) = self.ui_navigation_active.lock() {
                if active.as_deref() == Some(id) {
                    *active = None;
                }
            }
            let _ = pending.tx.send(result);
        }
    }
    async fn navigate_ui(&self, target: UiNavigationTarget) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        if let UiNavigationTarget::LocalPlaylist(collection_id) = &target {
            let exists = self
                .store
                .list_collections()
                .map_err(|_| ToolError::failed("Could not validate local playlist"))?
                .iter()
                .any(|collection| collection.id == *collection_id);
            if !exists {
                return Err(ToolError::bad("Saved local playlist was not found"));
            }
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .ui_navigation_active
                .lock()
                .map_err(|_| ToolError::failed("UI navigation is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A UI navigation request is already running".into(),
                });
            }
            self.ui_navigation_pending
                .lock()
                .map_err(|_| ToolError::failed("UI navigation is unavailable"))?
                .insert(
                    id.clone(),
                    PendingUiNavigation {
                        tx,
                        target: target.clone(),
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingUiNavigationGuard {
            events: self.events.as_ref(),
            pending: &self.ui_navigation_pending,
            active: &self.ui_navigation_active,
            id: id.clone(),
            resolved: false,
        };
        self.emit_event(
            "automation-ui-navigation",
            json!({"requestId":id,"target":target.payload()}),
        )
        .map_err(|_| ToolError::failed("Could not deliver UI navigation request"))?;
        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(Ok(result))) => {
                guard.disarm();
                Ok(result)
            }
            Ok(Ok(Err(_))) => {
                guard.disarm();
                Err(ToolError::failed("UI navigation response was invalid"))
            }
            Ok(Err(_)) => {
                guard.disarm();
                Err(ToolError::failed("UI navigation response channel closed"))
            }
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "UI navigation timed out".into(),
            }),
        }
    }
    pub(crate) fn complete_search_ui_request(
        &self,
        id: &str,
        status: &str,
        source_id: &str,
        kind: &str,
        result_counts: &Value,
        source_coverage: Option<&Value>,
        error_code: Option<&str>,
    ) {
        let pending = self
            .search_ui_pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(id));
        if let Some(pending) = pending {
            let result = sanitize_search_ui_completion_with_coverage(
                &pending.source_id,
                &pending.kind,
                status,
                source_id,
                kind,
                result_counts,
                error_code,
                source_coverage,
            );
            let _ = pending.tx.send(result);
        }
    }
    pub(crate) fn complete_search_control_request(&self, id: &str, result: &Value) {
        let pending = self
            .search_control_pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(id));
        if let Some(pending) = pending {
            let response = if search_control_completion_expired(
                &pending.action,
                result,
                pending.expires_at_ms,
                search_control_now_ms(),
            ) {
                Ok(json!({"status":"expired"}))
            } else {
                sanitize_search_control_result(&pending.action, result)
            };
            let _ = pending.tx.send(response);
        }
        if let Ok(mut active) = self.search_control_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
    }

    async fn search_control(&self, action: &str, arguments: &Value) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let mut payload = parse_search_control_arguments(action, arguments)?;
        let id = Uuid::new_v4().to_string();
        let expires_at_ms = search_control_now_ms().saturating_add(4_500);
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .search_control_active
                .lock()
                .map_err(|_| ToolError::failed("Search UI controls unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A search UI control is already pending".into(),
                });
            }
            self.search_control_pending
                .lock()
                .map_err(|_| ToolError::failed("Search UI controls unavailable"))?
                .insert(
                    id.clone(),
                    PendingSearchControl {
                        tx,
                        action: action.into(),
                        expires_at_ms,
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingSearchControlGuard {
            events: self.events.as_ref(),
            pending: &self.search_control_pending,
            active: &self.search_control_active,
            id: id.clone(),
            resolved: false,
        };
        payload["requestId"] = json!(id);
        payload["expiresAtMs"] = json!(expires_at_ms);
        self.emit_event("automation-search-controls", payload)
            .map_err(|_| ToolError::failed("Could not deliver search UI control"))?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(result))) => {
                guard.resolved = true;
                Ok(result)
            }
            Ok(Ok(Err(_))) => Err(ToolError::failed("Search UI response was invalid")),
            Ok(Err(_)) => Err(ToolError::failed("Search UI response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Search UI control timed out; inspect state before retry".into(),
            }),
        }
    }
    async fn search_ui(&self, request: SearchUiRequest) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .search_ui_active
                .lock()
                .map_err(|_| ToolError::failed("Search UI control is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "A UI search request is already running".into(),
                });
            }
            self.search_ui_pending
                .lock()
                .map_err(|_| ToolError::failed("Search UI control is unavailable"))?
                .insert(
                    id.clone(),
                    PendingSearchUi {
                        tx,
                        source_id: request.source_id.clone(),
                        kind: request.kind.clone(),
                    },
                );
            *active = Some(id.clone());
        }
        let mut guard = PendingSearchUiGuard {
            events: Some(self.events.as_ref()),
            pending: &self.search_ui_pending,
            active: &self.search_ui_active,
            id: id.clone(),
            resolved: false,
        };
        if self.emit_event(
            "automation-search-ui",
            json!({"requestId":id,"query":request.query,"sourceId":request.source_id,"kind":request.kind}),
            )
            .is_err()
        {
            return Err(ToolError::failed("Could not deliver the search request to the UI"));
        }
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(Ok(mut result))) => {
                result["requestId"] = json!(id);
                guard.disarm();
                Ok(result)
            }
            Ok(Ok(Err(_))) => {
                guard.disarm();
                Err(ToolError {
                    code: "INVALID_RESPONSE",
                    message: "Search UI returned an invalid response".into(),
                })
            }
            Ok(Err(_)) => Err(ToolError::failed("Search UI response channel closed")),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Search UI request timed out".into(),
            }),
        }
    }
    pub(crate) fn complete_identify_request(&self, id: &str, result: Value, error: Option<String>) {
        if id.is_empty() || id.len() > 64 {
            return;
        }
        complete_identify_pending(&self.identify_pending, id, result, error);
        if let Ok(mut active) = self.identify_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
    }

    fn cancel_identify_request(&self, id: &str) -> bool {
        let active = self
            .identify_active
            .lock()
            .ok()
            .is_some_and(|active| active.as_deref() == Some(id));
        if !active {
            return false;
        }
        let _ = self.emit_event("automation-identify-cancelled", json!({"captureId":id}));
        let completed = complete_identify_pending(
            &self.identify_pending,
            id,
            json!({}),
            Some("Audio identification was cancelled".into()),
        );
        if let Ok(mut active) = self.identify_active.lock() {
            if active.as_deref() == Some(id) {
                *active = None;
            }
        }
        completed
    }

    async fn identify_playing_track_via_ui(
        &self,
        capture_id: Option<String>,
    ) -> Result<Value, ToolError> {
        if !self.frontend_ready.load(Ordering::Acquire) {
            return Err(ToolError {
                code: "FRONTEND_NOT_READY",
                message: "The player UI is not ready".into(),
            });
        }
        let id = capture_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let (tx, rx) = oneshot::channel();
        {
            let mut active = self
                .identify_active
                .lock()
                .map_err(|_| ToolError::failed("Audio identification is unavailable"))?;
            if active.is_some() {
                return Err(ToolError {
                    code: "BUSY",
                    message: "An audio identification request is already running".into(),
                });
            }
            self.identify_pending
                .lock()
                .map_err(|_| ToolError::failed("Audio identification is unavailable"))?
                .insert(id.clone(), tx);
            *active = Some(id.clone());
        }
        let mut guard = PendingIdentifyGuard {
            events: self.events.as_ref(),
            pending: &self.identify_pending,
            active: &self.identify_active,
            id: id.clone(),
            resolved: false,
        };
        let snapshot = self.playback_tracking_snapshot();
        validate_playing_identification_snapshot(
            &snapshot,
            self.playback
                .get()
                .is_some_and(|playback| playback.native_enabled()),
        )
        .map_err(ToolError::failed)?;
        let track_id = snapshot
            .get("trackId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 512)
            .ok_or_else(|| ToolError::failed("There is no current playback track"))?;
        let session_id = snapshot
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .ok_or_else(|| ToolError::failed("Current playback session is unavailable"))?;
        let generation = snapshot
            .get("sourceGeneration")
            .and_then(Value::as_u64)
            .ok_or_else(|| ToolError::failed("Current WebView playback source is unavailable"))?;
        let seek_serial = snapshot
            .get("seekSerial")
            .and_then(Value::as_u64)
            .ok_or_else(|| ToolError::failed("Current playback seek state is unavailable"))?;
        let chapter_id = snapshot.get("chapterId").and_then(Value::as_str);
        self.emit_event("automation-identify-playing-audio", json!({"captureId":id,"trackId":track_id,"sessionId":session_id,"generation":generation,"seekSerial":seek_serial,"chapterId":chapter_id})).map_err(|_| ToolError::failed("Could not deliver audio identification request to the player UI"))?;
        match tokio::time::timeout(Duration::from_secs(60), rx).await {
            Ok(Ok(Ok(result))) => {
                let current = self.playback_tracking_snapshot();
                let checked = validate_playing_identification_result(
                    &snapshot,
                    &current,
                    self.playback
                        .get()
                        .is_some_and(|playback| playback.native_enabled()),
                    result,
                )
                .map_err(ToolError::failed)?;
                guard.disarm();
                Ok(checked)
            }
            Ok(Ok(Err(error))) => {
                guard.disarm();
                Err(ToolError::failed(error))
            }
            Ok(Err(_)) => Err(ToolError::failed(
                "Audio identification response channel closed",
            )),
            Err(_) => Err(ToolError {
                code: "TIMEOUT",
                message: "Audio identification timed out".into(),
            }),
        }
    }

    pub fn complete_playback_request(&self, id: &str, state: Value, error: Option<String>) {
        if let Ok(mut pending) = self.pending.lock() {
            if let Some(tx) = pending.remove(id) {
                let _ = tx.send(error.map_or(Ok(state), Err));
            }
        }
    }
    fn remove_pending_playback(&self, id: &str) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(id);
        }
    }
    fn queued_operation_id(a: &Value) -> Result<String, ToolError> {
        let raw = a
            .get("operationId")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::bad("operationId UUID is required"))?;
        if raw.len() != 36 {
            return Err(ToolError::bad("operationId must be a UUID"));
        }
        Uuid::parse_str(raw)
            .map(|id| id.to_string())
            .map_err(|_| ToolError::bad("operationId must be a UUID"))
    }
    pub fn queued_playback_status(&self, id: &str) -> Value {
        self.queued_playback.lock().ok().and_then(|r|r.get(id)).map(|r|json!({"operationId":r.id,"status":r.status.as_str(),"receipt":r.receipt,"detail":r.detail})).unwrap_or_else(||json!({"operationId":id,"status":"unknown_or_expired"}))
    }
    pub fn accept_queued_playback(
        &self,
        id: &str,
        transport: &str,
        receipt: Value,
        playback: Value,
    ) -> Value {
        let result = self
            .queued_playback
            .lock()
            .map(|mut registry| {
                // Operation ownership and publication acceptance share this lock.
                // The publisher itself only acquires its protocol/state locks.
                accept_queued_projection(
                    &mut registry,
                    id,
                    transport,
                    receipt,
                    playback,
                    |packet| self.update_playback_state(packet),
                )
            })
            .unwrap_or_else(|_| json!({"accepted":false}));
        self.queued_notify.notify_waiters();
        result
    }
    pub fn update_queued_playback(
        &self,
        id: &str,
        transport: &str,
        status: &str,
        detail: Value,
    ) -> Value {
        use crate::queued_playback::Status;
        let status = match status {
            "playing" => Status::Playing,
            "paused" => Status::Paused,
            "failed" => Status::Failed,
            "exhausted" => Status::Exhausted,
            "cancelled" => Status::Cancelled,
            "superseded" => Status::Superseded,
            _ => return json!({"accepted":false}),
        };
        let safe = json!({"currentGeneration":detail["currentGeneration"].as_u64(),"entryId":detail["entryId"].as_str().and_then(crate::playback::safe_failure_identity),"reason":detail["reason"].as_str().map(|s|crate::playback::safe_failure_text(s,250))});
        let accepted = self
            .queued_playback
            .lock()
            .map(|mut r| {
                let Some(row) = r.get(id) else { return false };
                if !crate::queued_playback::generation_is_current(
                    safe["currentGeneration"].as_u64(),
                    row.receipt
                        .as_ref()
                        .and_then(|v| v["acceptedGeneration"].as_u64()),
                    row.detail
                        .as_ref()
                        .and_then(|v| v["currentGeneration"].as_u64()),
                ) {
                    return false;
                }
                r.update(id, transport, status, safe)
            })
            .unwrap_or(false);
        self.queued_notify.notify_waiters();
        json!({"accepted":accepted})
    }
    async fn cancel_queued_playback(&self, id: &str) -> Result<Value, ToolError> {
        let changed = self
            .queued_playback
            .lock()
            .map_err(|_| ToolError::failed("Playback operations unavailable"))?
            .cancel(id)
            .map_err(ToolError::failed)?;
        if changed {
            let _ = self.emit_event(
                "automation-queued-playback-cancelled",
                json!({"operationId":id}),
            );
            if let Some(p) = self.playback.get().filter(|p| p.native_enabled()).cloned() {
                let operation = id.to_string();
                // Cancellation delivery belongs to the operation, not this RPC.
                tokio::spawn(async move {
                    let _ = p
                        .execute(json!({"action":"stop","expectedQueuedOperationId":operation}))
                        .await;
                });
            }
        }
        self.queued_notify.notify_waiters();
        Ok(self.queued_playback_status(id))
    }
    /// Saved tracks come from the store. An exact `spotify:<22 chars>` ID that
    /// is not saved is read from the Spotify catalog (honouring the shared
    /// rate-limit gate) and played unsaved, like Spotify artist and album
    /// pages in the UI do.
    async fn playback_tracks(&self, ids: &[String]) -> Result<Vec<Track>, ToolError> {
        if ids.len() > 500 {
            return Err(ToolError::bad("At most 500 tracks can be requested"));
        }
        let mut tracks = Vec::with_capacity(ids.len());
        let mut remote_lookups = 0usize;
        for id in ids {
            if let Some(track) = self.store.get_track(id).map_err(ToolError::failed)? {
                tracks.push(track);
                continue;
            }
            let Some(spotify_id) = id
                .strip_prefix("spotify:")
                .filter(|value| crate::spotify_catalog_identity::valid_spotify_id(value))
            else {
                return Err(ToolError::failed(crate::playback::missing_track_error(id)));
            };
            remote_lookups += 1;
            if remote_lookups > MAX_UNSAVED_REMOTE_PLAYBACK_TRACKS {
                return Err(ToolError::bad(format!(
                    "At most {MAX_UNSAVED_REMOTE_PLAYBACK_TRACKS} unsaved Spotify tracks can be played per request"
                )));
            }
            let track = self
                .remote_service()?
                .get_remote_track("spotify", spotify_id)
                .await
                .map_err(|error| remote_track_lookup_error(id, &error))?;
            if track.id != *id {
                return Err(ToolError::failed(format!(
                    "Spotify returned a different track for {id}"
                )));
            }
            tracks.push(track);
        }
        Ok(tracks)
    }

    async fn queued_play_tracks(&self, id: String, ids: Vec<String>) -> Result<Value, ToolError> {
        if ids.is_empty() {
            return Err(ToolError::bad("trackIds must not be empty"));
        }
        let native_epoch = self
            .playback
            .get()
            .filter(|p| p.native_enabled())
            .map(|p| p.queued_playback_epoch());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        let transport = Uuid::new_v4().to_string();
        let (fresh, superseded) = {
            let mut registry = self
                .queued_playback
                .lock()
                .map_err(|_| ToolError::failed("Playback operations unavailable"))?;
            let superseded = registry.preparing();
            let fresh = registry
                .begin(id.clone(), transport.clone(), ids.clone())
                .map_err(ToolError::bad)?;
            (fresh, superseded)
        };
        if !fresh {
            return Ok(self.queued_playback_status(&id));
        }
        // A new preparation retires older preparing rows; wake their bounded waiters.
        self.queued_notify.notify_waiters();
        for (operation, request) in superseded {
            let _ = self.emit_event(
                "automation-queued-playback-cancelled",
                json!({"operationId":operation,"requestId":request}),
            );
        }
        let _guard = QueuedPlaybackPrepareGuard {
            service: self,
            operation_id: id.clone(),
            transport: transport.clone(),
        };
        if let Some(playback) = self.playback.get().filter(|p| p.native_enabled()).cloned() {
            use crate::queued_playback::Status;
            let tracks = match tokio::time::timeout_at(deadline, self.playback_tracks(&ids)).await {
                Ok(Ok(tracks)) => tracks,
                Ok(Err(e)) => {
                    self.update_queued_playback(
                        &id,
                        &transport,
                        "failed",
                        json!({"reason":e.message}),
                    );
                    return Err(e);
                }
                Err(_) => {
                    let e = ToolError {
                        code: "TIMEOUT",
                        message: "Remote track lookup did not finish in time".into(),
                    };
                    self.update_queued_playback(
                        &id,
                        &transport,
                        "failed",
                        json!({"reason":e.message}),
                    );
                    return Err(e);
                }
            };
            let gate = self.queued_playback.clone();
            let operation = id.clone();
            let request = transport.clone();
            // Check preparation under the native command lock, after any wait for
            // older commands. Cancelling an operation cannot leave a queued start
            // that later replaces a newer playback command.
            let commit_registry = self.queued_playback.clone();
            let commit_operation = id.clone();
            let commit_transport = transport.clone();
            let expected_tracks = ids.clone();
            let result = tokio::time::timeout_at(
                deadline,
                playback.execute_guarded_committed(
                    json!({"action":"play","tracks":tracks,"index":0,"operationId":id,"queuedOperationId":id}),
                    native_epoch.unwrap_or(0),
                    move || {
                        gate.lock().ok().and_then(|r| r.get(&operation)).is_some_and(|r| {
                            r.transport == request && r.status == Status::Preparing
                        })
                    },
                    move |full| {
                        let owned = full["queuedOperationId"].as_str() == Some(commit_operation.as_str())
                            && full["trackIds"] == json!(expected_tracks);
                        let receipt = json!({
                            "operationId":commit_operation,"status":"accepted","engine":"native",
                            "trackIds":expected_tracks,"queueRevision":full["queueRevision"],
                            "queueEntryIds":full["queueEntryIds"],
                            "acceptedGeneration":full["generation"],"requestedCount":expected_tracks.len()
                        });
                        if owned && commit_registry.lock().map(|mut registry| {
                            registry.accept(&commit_operation, &commit_transport, receipt)
                        }).unwrap_or(false) {
                            Ok(())
                        } else {
                            Err("Queued playback operation was cancelled or superseded".into())
                        }
                    },
                ),
            ).await.map_err(|_| ToolError {
                code: "TIMEOUT", message: "Player did not accept the queue in time".into()
            })?;
            if let Err(error) = result {
                self.update_queued_playback(&id, &transport, "failed", json!({"reason":error}));
                // A failed commit may follow dispatch. Stop only this root; a
                // competing replacement remains protected by the command lock.
                let cleanup = playback.clone();
                let operation = id.clone();
                tokio::spawn(async move {
                    let _ = cleanup
                        .execute(json!({
                            "action":"stop","expectedQueuedOperationId":operation
                        }))
                        .await;
                });
                return Err(ToolError::failed(error));
            }
            // The only detached native task observes an already accepted owner.
            // Command dispatch itself is cancellable while awaiting its lock.
            let registry = self.queued_playback.clone();
            let notify = self.queued_notify.clone();
            let operation = id.clone();
            let request = transport.clone();
            tokio::spawn(async move {
                let mut updates = playback.subscribe();
                loop {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    let snapshot = updates.borrow().clone();
                    let status =
                        if snapshot["queuedOperationId"].as_str() != Some(operation.as_str()) {
                            Some(
                                if matches!(snapshot["status"].as_str(), Some("idle" | "paused")) {
                                    Status::Cancelled
                                } else {
                                    Status::Superseded
                                },
                            )
                        } else {
                            match snapshot["status"].as_str() {
                                Some("playing") => Some(Status::Playing),
                                Some("failed") => {
                                    let full = playback.snapshot_page(0, 1);
                                    let exhausted = full["diagnostics"]["recentTrackFailures"]
                                        .as_array()
                                        .and_then(|a| a.last())
                                        .is_some_and(|f| {
                                            f["operationId"].as_str() == Some(operation.as_str())
                                                && f["outcome"] == "queue_exhausted"
                                        });
                                    Some(crate::queued_playback::native_failure_status(exhausted))
                                }
                                Some("paused") => Some(Status::Paused),
                                Some("idle") => Some(Status::Cancelled),
                                Some("ended") => Some(Status::Exhausted),
                                _ => None,
                            }
                        };
                    if let Some(status) = status {
                        let terminal = status.terminal();
                        if let Ok(mut r) = registry.lock() {
                            r.update(&operation,&request,status,json!({"currentGeneration":snapshot["generation"],"entryId":snapshot["entryId"],"reason":snapshot["playerMessage"].as_str().map(|s|crate::playback::safe_failure_text(s,250))}));
                        }
                        if terminal {
                            return;
                        }
                    }
                    if registry
                        .lock()
                        .ok()
                        .and_then(|r| r.get(&operation))
                        .is_none_or(|r| r.status.terminal())
                    {
                        return;
                    }
                    tokio::select! { result=updates.changed()=>{if result.is_err(){return}}, _=notified=>{} }
                }
            });
        } else if let Err(e) = self.emit_event(
            "automation-queued-playback",
            json!({"operationId":id,"requestId":transport,"trackIds":ids}),
        ) {
            return Err(ToolError::failed(e.to_string()));
        }
        loop {
            let notified = self.queued_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let row = self
                .queued_playback
                .lock()
                .map_err(|_| ToolError::failed("Playback operations unavailable"))?
                .get(&id)
                .ok_or_else(|| ToolError::failed("Playback operation expired"))?;
            if row.receipt.is_some() || row.status.terminal() {
                return Ok(self.queued_playback_status(&id));
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                // Guard and accept share registry lock: never cancel an already accepted owner.
                let expired = self
                    .queued_playback
                    .lock()
                    .map(|mut r| r.expire(&id, &transport))
                    .unwrap_or(false);
                if expired {
                    let _ = self.emit_event(
                        "automation-queued-playback-cancelled",
                        json!({"operationId":id,"requestId":transport}),
                    );
                }
                return Ok(self.queued_playback_status(&id));
            }
        }
    }
    async fn queue_tracks(
        &self,
        track_ids: Vec<String>,
        mode: Option<String>,
        origin: &'static str,
    ) -> Result<Value, ToolError> {
        let Some(playback) = self.playback.get().filter(|p| p.native_enabled()) else {
            return self.playback("queue", track_ids, mode, None, None).await;
        };
        if track_ids.is_empty() {
            return Err(ToolError::bad("trackIds must name at least one track"));
        }
        let tracks = self.playback_tracks(&track_ids).await?;
        let mut value = playback
            .queue_tracks(tracks, mode.as_deref().unwrap_or("append"), origin)
            .await
            .map_err(ToolError::failed)?;
        strip_native_playback_fields(&mut value);
        Ok(value)
    }
    async fn restore_queue(&self, token: String) -> Result<Value, ToolError> {
        let playback = self
            .playback
            .get()
            .filter(|p| p.native_enabled())
            .ok_or_else(|| ToolError::failed("Native playback is unavailable"))?;
        let mut value = playback
            .restore_queue(&token)
            .await
            .map_err(ToolError::failed)?;
        strip_native_playback_fields(&mut value);
        Ok(value)
    }
    async fn snapshot_queue(&self) -> Result<Value, ToolError> {
        let playback = self
            .playback
            .get()
            .filter(|p| p.native_enabled())
            .ok_or_else(|| ToolError::failed("Native playback is unavailable"))?;
        playback.snapshot_queue().map_err(ToolError::failed)
    }
    async fn restore_queue_snapshot(
        &self,
        snapshot_id: String,
        resume: Option<bool>,
    ) -> Result<Value, ToolError> {
        let playback = self
            .playback
            .get()
            .filter(|p| p.native_enabled())
            .ok_or_else(|| ToolError::failed("Native playback is unavailable"))?;
        let mut value = playback
            .restore_queue_snapshot(&snapshot_id, resume)
            .await
            .map_err(ToolError::failed)?;
        strip_native_playback_fields(&mut value);
        Ok(value)
    }
    async fn playback(
        &self,
        action: &str,
        track_ids: Vec<String>,
        mode: Option<String>,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> Result<Value, ToolError> {
        if let Some(playback) = self.playback.get().filter(|p| p.native_enabled()) {
            let tracks = if matches!(action, "play" | "queue") && !track_ids.is_empty() {
                Some(self.playback_tracks(&track_ids).await?)
            } else {
                None
            };
            let mut result = playback
                .execute_resolved(action, tracks, mode, position, volume)
                .await
                .map_err(ToolError::failed);
            if let Ok(value) = &mut result {
                strip_native_playback_fields(value);
            }
            return result;
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| ToolError::failed("Playback queue unavailable"))?
            .insert(id.clone(), tx);
        let _pending_guard = PendingPlaybackGuard::new(self, id.clone());
        if let Err(error) = self.emit_event(
            "automation-playback",
            json!({"requestId":id,"action":action,"trackIds":track_ids,"mode":mode,"position":position,"volume":volume}),
        ) {
            self.remove_pending_playback(&id);
            let _ = self.emit_event("automation-playback-cancelled", json!({"requestId":id}));
            return Err(ToolError::failed(error.to_string()));
        }
        match tokio::time::timeout(Duration::from_secs(45), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(ToolError::failed(e)),
            Ok(Err(_)) => {
                self.remove_pending_playback(&id);
                Err(ToolError::failed("Playback response channel closed"))
            }
            Err(_) => {
                self.remove_pending_playback(&id);
                let _ = self.emit_event("automation-playback-cancelled", json!({"requestId":id}));
                Err(ToolError {
                    code: "TIMEOUT",
                    message: "Player did not respond in time".into(),
                })
            }
        }
    }
    fn observe_wait_condition(
        &self,
        condition: &WaitCondition,
    ) -> Result<(Value, bool), ToolError> {
        match condition {
            WaitCondition::PlaybackState { state } => {
                let snapshot = self.playback_tracking_snapshot();
                let observed = observed_wait_playback_state(&snapshot);
                Ok((json!({"status": observed}), observed == state.as_str()))
            }
            WaitCondition::OperationTerminal { operation_id } => {
                let id = operation_id.to_string();
                let queued = self
                    .queued_playback
                    .lock()
                    .map_err(|_| ToolError::failed("Playback operation registry unavailable"))?;
                if let Some(operation) = queued.get(&id) {
                    return Ok((
                        json!({"operationId":id,"status":operation.status.as_str()}),
                        operation.status.terminal(),
                    ));
                }
                drop(queued);
                let operations = self
                    .release_download_operations
                    .lock()
                    .map_err(|_| ToolError::failed("Release operation registry unavailable"))?;
                let status = operations
                    .get(&id)
                    .and_then(|row| row["status"].as_str())
                    .unwrap_or("unknown_or_expired");
                Ok((
                    json!({"operationId":id,"status":status}),
                    matches!(
                        status,
                        "completed" | "failed" | "cancelled" | "busy" | "empty"
                    ),
                ))
            }
            WaitCondition::DownloadJob { job_id } => {
                let id = job_id.to_string();
                let job = self
                    .store
                    .get_job_if_exists(&id)
                    .map_err(ToolError::failed)?;
                let status = job
                    .as_ref()
                    .map(|job| job.state.as_str())
                    .unwrap_or("unknown_or_expired");
                Ok((
                    json!({"jobId":id,"status":status}),
                    job.is_some() && !crate::storage::download_move_job_is_active(status),
                ))
            }
            WaitCondition::AnalysisIdle {} => {
                let active = self.store.with_backup_connection(|connection| connection.query_row(
                    "SELECT COUNT(DISTINCT asset_id) FROM asset_analyses WHERE status IN ('queued','running')",
                    [], |row| row.get::<_, u64>(0),
                ).map_err(|error| error.to_string())).map_err(ToolError::failed)?;
                Ok((json!({"activeJobs":active,"idle":active == 0}), active == 0))
            }
        }
    }

    async fn capabilities(&self) -> Result<Value, ToolError> {
        let managed = self
            .app
            .try_state::<crate::AppState>()
            .is_some_and(|app| app.managed_provider_session.status().enabled);
        let soulseek = self
            .connections
            .settings()
            .map_err(ToolError::failed)?
            .slskd
            .enabled;
        let youtube_support = match crate::youtube_support::global() {
            Some(manager) => manager.status().await.active_version.filter(|version| {
                !version.is_empty()
                    && version.len() <= 64
                    && version.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
                    })
            }),
            None => None,
        };
        let tools = tool_definitions()
            .iter()
            .map(|tool| json!({"name":tool["name"],"scope":tool["scope"]}))
            .collect::<Vec<_>>();
        Ok(
            json!({"contractVersion":1,"schemaVersion":1,"playbackPublisherProtocol":PLAYBACK_PUBLISHER_PROTOCOL,
            "tools":tools, "features":{"managedSessions":managed,"soulseekConfigured":soulseek,"youtubeSupportVersion":youtube_support}}),
        )
    }

    async fn execute(&self, name: &str, a: Value) -> Result<Value, ToolError> {
        let permissions = self.permissions().map_err(ToolError::failed)?;
        let scope = tool_scope(name).ok_or_else(|| ToolError {
            code: "UNKNOWN_TOOL",
            message: format!("Unknown tool: {name}"),
        })?;
        if !match scope {
            "read" => permissions.read,
            "control" => permissions.control,
            _ => permissions.manage,
        } {
            return Err(ToolError {
                code: "PERMISSION_DENIED",
                message: format!("{scope} permission is disabled"),
            });
        }
        let result = match name {
            "list_browser_imports" => serde_json::to_value(
                self.store
                    .list_browser_imports()
                    .map_err(ToolError::failed)?,
            )
            .map_err(|e| ToolError::failed(e.to_string()))?,
            "request_browser_import" => {
                let url = str_arg(&a, "url", 4096)?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Browser companion unavailable"))?;
                json!({"requestId":state.browser.request_import(&url).map_err(ToolError::failed)?,"status":"queued","browserStatus":state.browser.status()})
            }
            "preview_collection_import" => {
                let url = str_arg(&a, "url", 4096)?;
                let snapshot = if let Some(values) = a.get("albumUrls") {
                    let urls: Vec<String> =
                        serde_json::from_value(values.clone()).map_err(|_| {
                            ToolError::bad(
                                "albumUrls must be public album-page URLs captured from Discover",
                            )
                        })?;
                    crate::collection_sources::import_bandcamp_album_collection(
                        &url,
                        "Bandcamp Discover",
                        urls,
                    )
                    .await
                    .map_err(ToolError::failed)?
                } else {
                    crate::read_collection_snapshot(&url, &self.connections)
                        .await
                        .map_err(ToolError::failed)?
                };
                crate::collection_imports::preview(&self.store, snapshot)
                    .map_err(ToolError::failed)?
            }
            "preview_browser_snapshot" => {
                let raw = a
                    .get("snapshot")
                    .ok_or_else(|| ToolError::bad("snapshot is required"))?;
                if raw.to_string().len() > 1024 * 1024 {
                    return Err(ToolError::bad("Snapshot exceeds 1 MB"));
                }
                let snapshot = serde_json::from_value(raw.clone())
                    .map_err(|e| ToolError::bad(e.to_string()))?;
                crate::collection_imports::preview(&self.store, snapshot)
                    .map_err(ToolError::failed)?
            }
            "apply_collection_import" => {
                let id = str_arg(&a, "previewId", 36)?;
                let result = crate::collection_imports::apply(&self.store, &id)
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("browser-imported", &result);
                serde_json::to_value(result).map_err(|e| ToolError::failed(e.to_string()))?
            }
            "retry_import_failures" => {
                let id = str_arg(&a, "importId", 36)?;
                crate::collection_imports::retry(&self.store, &id)
                    .await
                    .map_err(ToolError::failed)?
            }
            "enrich_import_track" => {
                let id = str_arg(&a, "trackId", 256)?;
                let result = crate::collection_imports::enrich(&self.store, &id)
                    .await
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("automation-library-changed", json!({"trackId":id}));
                result
            }
            "set_import_playback_mode" => {
                let id = str_arg(&a, "trackId", 256)?;
                let mode = str_arg(&a, "mode", 16)?;
                if !matches!(mode.as_str(), "source" | "lookup") {
                    return Err(ToolError::bad("mode must be source or lookup"));
                }
                let mut track = required_track(&self.store, &id)?;
                if track.playback_range.is_some() || track.provider == "radio" {
                    return Err(ToolError::bad(
                        "Chapters and radio sources keep their exact source",
                    ));
                }
                if !track.provenance.is_object() {
                    track.provenance = json!({});
                }
                track.provenance["playbackMode"] = json!(mode);
                if !track.provenance["manualFields"].is_object() {
                    track.provenance["manualFields"] = json!({});
                }
                track.provenance["manualFields"]["playbackMode"] = json!(true);
                self.store.cache_track(&track).map_err(ToolError::failed)?;
                json!({"trackId":id,"mode":mode})
            }

            "preview_verification_playlist_intent" => {
                let request = parse_verification_intent_approval(&a, false)?;
                self.app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Provider session unavailable"))?
                    .managed_provider_session
                    .preview_verification_playlist_intent(&request.provider)
                    .map_err(ToolError::failed)?
            }
            "apply_verification_playlist_intent" => {
                let request = parse_verification_intent_approval(&a, true)?;
                self.app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Provider session unavailable"))?
                    .managed_provider_session
                    .apply_verification_playlist_intent(
                        &request.provider,
                        request.intent_id.as_deref().unwrap(),
                        request.review_token.as_deref().unwrap(),
                        request.contract_hash.as_deref().unwrap(),
                    )
                    .await
                    .map_err(ToolError::failed)?
            }
            "create_verification_playlist" => {
                let provider = a
                    .get("provider")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ToolError::failed("Choose Spotify or YouTube"))?;
                let app_state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Provider session is unavailable"))?;
                app_state
                    .managed_provider_session
                    .create_verification_playlist(provider)
                    .await
                    .map_err(ToolError::failed)?
            }

            "get_managed_provider_session_status"
            | "start_managed_provider_login"
            | "confirm_managed_provider_account"
            | "return_youtube_login_to_music"
            | "start_managed_provider_background"
            | "stop_managed_provider_session" => {
                let app_state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Provider session is unavailable"))?;
                let session = &app_state.managed_provider_session;
                let status = match name {
                    "get_managed_provider_session_status" => session.status(),
                    "start_managed_provider_background" => {
                        session.start_background().map_err(ToolError::failed)?
                    }
                    "stop_managed_provider_session" => session.stop().map_err(ToolError::failed)?,
                    "return_youtube_login_to_music" => session
                        .return_youtube_login_to_music()
                        .await
                        .map_err(ToolError::failed)?,
                    _ => {
                        let provider = str_arg(&a, "provider", 32)?;
                        if !matches!(provider.as_str(), "spotify" | "youtube") {
                            return Err(ToolError::bad("provider must be spotify or youtube"));
                        }
                        if name == "start_managed_provider_login" {
                            session.start_login(&provider).map_err(ToolError::failed)?
                        } else {
                            session
                                .confirm_account(&provider)
                                .await
                                .map_err(ToolError::failed)?
                        }
                    }
                };
                managed_provider_qualification_status(&status)
            }
            "discover_music" => {
                let query = str_arg(&a, "query", 500)?;
                let source_ids = if a.get("sourceIds").is_some() {
                    string_array(&a, "sourceIds", 20)?
                } else {
                    vec![]
                };
                let kinds = if a.get("kinds").is_some() {
                    string_array(&a, "kinds", 10)?
                } else {
                    vec![]
                };
                validate_discovery_sources(&source_ids)?;
                if kinds.iter().any(|kind| {
                    ![
                        "artist", "album", "track", "video", "set", "file", "playlist", "profile",
                        "channel",
                    ]
                    .contains(&kind.as_str())
                }) {
                    return Err(ToolError::bad("kinds contains an unsupported result kind"));
                }
                let request = DiscoveryRequest {
                    query,
                    source_ids,
                    kinds,
                    cursor: discovery_cursor_arg(&a)?,
                    limit: usize_arg(&a, "limit", 100)?.or(Some(25)),
                    isrc: a.get("isrc").and_then(Value::as_str).map(str::to_owned),
                    exact_video_url: false,
                };
                let discovery = DiscoveryService::new(
                    self.artists.clone(),
                    self.acquisition.clone(),
                    self.store.clone(),
                    self.connections.clone(),
                );
                if let Ok(remote) = self.remote_playlists.read() {
                    if let Some(remote) = remote.clone() {
                        discovery.set_remote_service(remote);
                    }
                }
                let pages = discovery.async_shared_search(request).await;
                for page in &pages {
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            self.store.cache_track(track).map_err(ToolError::failed)?;
                        }
                    }
                }
                json!({"pages":pages,"partial":pages.iter().any(|page|!page.complete),"hasWarnings":pages.iter().any(|page|!page.warnings.is_empty())})
            }
            "list_remote_playlists" => {
                let service = self.remote_service()?;
                let provider = str_arg(&a, "provider", 32)?;
                let owner = optional_str_arg(&a, "ownerId", 256)?;
                let cursor = optional_str_arg(&a, "cursor", 512)?;
                serde_json::to_value(
                    service
                        .list_playlists(&provider, owner.as_deref(), cursor.as_deref())
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "repair_spotify_durations_public" => {
                require_no_arguments(&a, name)?;
                let result = self
                    .remote_service()?
                    .repair_spotify_durations_public()
                    .await
                    .map_err(|error| public_duration_repair_error(&error))?;
                json!({"changed":result.changed,"processed":result.processed,"complete":result.complete})
            }
            "cancel_public_spotify_duration_repair" => {
                require_no_arguments(&a, name)?;
                json!({"cancelled":self.remote_service()?.cancel_public_spotify_duration_repair().map_err(ToolError::failed)?})
            }
            "public_spotify_duration_repair_running" => {
                require_no_arguments(&a, name)?;
                json!({"running":self.remote_service()?.public_spotify_duration_repair_running()})
            }
            "get_remote_track" => {
                let service = self.remote_service()?;
                let provider = str_arg(&a, "provider", 16)?;
                let track_id = str_arg(&a, "trackId", 22)?;
                let track = service
                    .get_remote_track(&provider, &track_id)
                    .await
                    .map_err(ToolError::failed)?;
                json!({"track":safe_track(track)})
            }
            "prepare_bandcamp_playback_source" => {
                let track_id = parse_catalog_identity_request(&a)?;
                let track = required_track(&self.store, &track_id)?;
                let settings = self.store.settings().map_err(ToolError::failed)?;
                if !crate::bandcamp_fallback::eligible(&track, &settings, false, 2) {
                    return Err(ToolError::bad(
                        "This saved recording is not eligible for Bandcamp fallback",
                    ));
                }
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Provider read registry is unavailable"))?;
                let guard = state
                    .provider_reads
                    .begin(Uuid::new_v4().to_string())
                    .map_err(|_| ToolError::failed("Recording verification is unavailable"))?;
                let started = std::time::Instant::now();
                let deadline =
                    crate::playback_sources::PlaybackDeadline::after(Duration::from_secs(45));
                let prepared = tokio::time::timeout_at(
                    deadline.instant(),
                    crate::bandcamp_fallback::resolve(
                        &self.store,
                        &self.acquisition,
                        &track,
                        &settings,
                        guard.cancellation(),
                        crate::playback_sources::SourceTrace::new(None, None, None),
                        deadline,
                        &[],
                        true,
                    ),
                )
                .await
                .map_err(|_| ToolError::failed("Bandcamp verification timed out"))?
                .map_err(ToolError::failed)?;
                drop(guard);
                json!({"prepared":true,"provider":"bandcamp","durationSeconds":prepared.duration,"elapsedMs":started.elapsed().as_millis()})
            }
            "prepare_playback_catalog_identity" => {
                let track_id = parse_catalog_identity_request(&a)?;
                // Read an existing saved track only. The acquisition method may
                // cache proof, but this diagnostic never writes tags or playback state.
                let track = required_track(&self.store, &track_id)?;
                let app_state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let guard = app_state
                    .provider_reads
                    .begin(Uuid::new_v4().to_string())
                    .map_err(|_| ToolError::failed("Catalog identity read is unavailable"))?;
                let started = std::time::Instant::now();
                let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
                let result = tokio::time::timeout_at(
                    deadline,
                    self.acquisition.prepare_catalog_duration_track(
                        &track,
                        crate::discogs_duration_orchestration::CatalogDurationPolicy {
                            matching_level: crate::recording_match::MatchLevel::Balanced,
                            flexible_options:
                                crate::recording_match::FlexibleMatchingOptions::default(),
                        },
                        guard.cancellation(),
                        deadline,
                    ),
                )
                .await;
                // Dropping the bounded registry guard closes its cancellation
                // sender on every return/drop path; no detached diagnostic job.
                drop(guard);
                match result {
                    Ok(Ok(prepared)) => catalog_identity_summary(
                        prepared.as_ref().map(|value| &value.track),
                        started.elapsed().as_millis(),
                    ),
                    _ => {
                        return Err(ToolError {
                            code: if tokio::time::Instant::now() >= deadline {
                                "TIMEOUT"
                            } else {
                                "OPERATION_FAILED"
                            },
                            message: "Catalog identity preparation did not complete".into(),
                        });
                    }
                }
            }
            "prepare_spotify_recording_crosswalk" => {
                let track_id = spotify_id_arg(&a, "trackId")?;
                let album_id_hint = optional_str_arg(&a, "albumIdHint", 22)?;
                let musicbrainz_recording_id_hint =
                    optional_str_arg(&a, "musicBrainzRecordingIdHint", 36)?;
                if album_id_hint.as_deref().is_some_and(|id| {
                    !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) || id.len() != 22
                }) {
                    return Err(ToolError::bad("albumIdHint must be a Spotify album ID"));
                }
                if album_id_hint.is_some() && musicbrainz_recording_id_hint.is_some() {
                    return Err(ToolError::bad(
                        "Choose either albumIdHint or musicBrainzRecordingIdHint",
                    ));
                }
                if musicbrainz_recording_id_hint.as_deref().is_some_and(|id| {
                    !crate::artist_credit_aliases::valid_musicbrainz_recording_id(id)
                }) {
                    return Err(ToolError::bad(
                        "musicBrainzRecordingIdHint must be a MusicBrainz recording ID",
                    ));
                }
                let request_id = str_arg(&a, "requestId", 36)?;
                if Uuid::parse_str(&request_id).is_err() {
                    return Err(ToolError::bad("requestId must be a UUID"));
                }
                let app_state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let remote = self.remote_service()?;
                let artists = self.artists.clone();
                let guard = app_state
                    .provider_reads
                    .begin(request_id)
                    .map_err(ToolError::failed)?;
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
                if let Some(recording_id) = musicbrainz_recording_id_hint.as_deref() {
                    let status = remote
                        .prepare_spotify_artist_credit_crosswalk(
                            &artists,
                            &track_id,
                            recording_id,
                            deadline,
                            guard.cancellation(),
                        )
                        .await
                        .map_err(ToolError::failed)?;
                    drop(guard);
                    return serde_json::to_value(status).map_err(|_| {
                        ToolError::failed("Recording credit crosswalk serialization failed")
                    });
                }
                let result = remote
                    .prepare_spotify_recording_crosswalk(
                        &artists,
                        &track_id,
                        album_id_hint.as_deref(),
                        deadline,
                        guard.cancellation(),
                    )
                    .await
                    .map_err(ToolError::failed)?;
                drop(guard);
                serde_json::to_value(result)
                    .map_err(|_| ToolError::failed("Recording crosswalk serialization failed"))?
            }
            "get_remote_artist" => {
                let service = self.remote_service()?;
                let artist_id = spotify_id_arg(&a, "artistId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                serde_json::to_value(
                    service
                        .browse_artist(&artist_id, cursor.as_deref())
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "browse_remote_artist_tracks" => {
                let service = self.remote_service()?;
                let artist_id = spotify_id_arg(&a, "artistId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let page = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        service
                            .browse_artist_tracks(&artist_id, cursor.as_deref())
                            .await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                self.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(page)
                    .map_err(|_| ToolError::failed("Artist tracks serialization failed"))?
            }
            "browse_youtube_channel_videos" => {
                let owner_id = a
                    .get("ownerId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty() && value.len() <= 2048)
                    .ok_or_else(|| ToolError::bad("ownerId must be a YouTube channel ID or URL"))?
                    .to_owned();
                let cursor = match a.get("cursor") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) if value.len() <= 1024 => Some(value.clone()),
                    _ => return Err(ToolError::bad("cursor must be a string or null")),
                };
                let limit = match a.get("limit") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .and_then(|value| usize::try_from(value).ok())
                            .ok_or_else(|| {
                                ToolError::bad("limit must be an integer from 1 to 50")
                            })?,
                    ),
                };
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let page = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        let settings = state.store.settings()?;
                        crate::youtube_channel::browse_youtube_channel_videos(
                            &owner_id,
                            cursor.as_deref(),
                            limit,
                            &settings,
                        )
                        .await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                self.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(page)
                    .map_err(|_| ToolError::failed("YouTube channel page serialization failed"))?
            }
            "get_remote_album_tracks" => {
                let service = self.remote_service()?;
                let album_id = spotify_id_arg(&a, "albumId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                let page = service
                    .browse_album_tracks(&album_id, cursor.as_deref())
                    .await
                    .map_err(ToolError::failed)?;
                // Like browsed YouTube channel and remote playlist pages: register
                // the listed tracks (not in the Library) so their IDs can be played.
                self.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(page).map_err(|e| ToolError::failed(e.to_string()))?
            }
            "inspect_spotify_profile_page" => {
                let request: crate::remote_playlists::SpotifyProfileInspectionRequest =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        ToolError::bad("Spotify profile inspection request is invalid")
                    })?;
                request.normalized_owner_id().map_err(ToolError::bad)?;
                if request.summary_mode() {
                    request.summary_limit().map_err(ToolError::bad)?;
                } else {
                    request.page_bounds().map_err(ToolError::bad)?;
                }
                let service = self.remote_service()?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        service.inspect_spotify_profile_page(&request).await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    ToolError::failed("Spotify profile inspection serialization failed")
                })?
            }
            "inspect_spotify_artist_page" => {
                let request: crate::remote_playlists::SpotifyArtistInspectionRequest =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        ToolError::bad("Spotify artist inspection request is invalid")
                    })?;
                request.validate().map_err(ToolError::bad)?;
                let service = self.remote_service()?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        service.inspect_spotify_artist_page(&request).await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    ToolError::failed("Spotify artist inspection serialization failed")
                })?
            }
            "inspect_youtube_library_page" => {
                if !a.as_object().is_some_and(|object| object.is_empty()) {
                    return Err(ToolError::bad(
                        "YouTube library inspection accepts no arguments",
                    ));
                }
                let service = self.remote_service()?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        service.inspect_youtube_library_page().await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    ToolError::failed("YouTube library inspection serialization failed")
                })?
            }
            "inspect_youtube_playlist_page" => {
                let request: crate::remote_playlists::YouTubePlaylistInspectionRequest =
                    serde_json::from_value(a.clone())
                        .map_err(|_| ToolError::bad("YouTube inspection request is invalid"))?;
                request.validate().map_err(ToolError::bad)?;
                let service = self.remote_service()?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Remote read registry is unavailable"))?;
                // A distinct guard prevents this diagnostic read from sharing cancellation
                // state with UI navigation or any other provider read.
                let result = state
                    .provider_reads
                    .run(Some(Uuid::new_v4().to_string()), || async {
                        service
                            .inspect_youtube_playlist_page(
                                &request.playlist_id,
                                request.cursor.as_deref(),
                            )
                            .await
                    })
                    .await
                    .map_err(ToolError::failed)?;
                serde_json::to_value(result)
                    .map_err(|_| ToolError::failed("YouTube inspection serialization failed"))?
            }
            "get_remote_playlist" => {
                let service = self.remote_service()?;
                let provider = str_arg(&a, "provider", 32)?;
                let playlist_id = str_arg(&a, "playlistId", 2048)?;
                let cursor = optional_str_arg(&a, "cursor", 2048)?;
                serde_json::to_value(
                    service
                        .browse_playlist(&provider, &playlist_id, cursor.as_deref())
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "list_track_files" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let files = self
                    .store
                    .list_track_files(&track_id)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(files).map_err(|e| ToolError::failed(e.to_string()))?
            }
            "choose_play_anyway_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let candidate_id = str_arg(&a, "candidateId", 120)?;
                let offer = crate::playback_sources::choose_play_anyway_source(
                    &self.store,
                    &track_id,
                    &candidate_id,
                )
                .map_err(ToolError::failed)?;
                json!({"chosen":true,"trackId":track_id,"offer":offer})
            }
            "get_playlist_enrichment_status" => {
                let store = self.store.clone();
                json!(
                    tokio::task::spawn_blocking(move || crate::playlist_enrichment::status(&store))
                        .await
                        .map_err(|e| ToolError::failed(e.to_string()))?
                )
            }
            "set_playlist_enrichment_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| ToolError::bad("enabled must be a boolean"))?;
                let store = self.store.clone();
                json!(tokio::task::spawn_blocking(move || {
                    crate::playlist_enrichment::set_enabled(&store, enabled)
                        .map(|()| crate::playlist_enrichment::status(&store))
                })
                .await
                .map_err(|e| ToolError::failed(e.to_string()))?
                .map_err(ToolError::failed)?)
            }
            "clear_user_chosen_playback_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let had = self
                    .store
                    .user_chosen_playback_source(&track_id)
                    .map_err(ToolError::failed)?
                    .is_some();
                self.store
                    .clear_user_chosen_playback_source(&track_id)
                    .map_err(ToolError::failed)?;
                json!({"cleared":had,"trackId":track_id})
            }
            "set_preferred_track_file" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let asset_id = str_arg(&a, "assetId", 300)?;
                let track = self
                    .store
                    .set_preferred_track_file(&track_id, &asset_id)
                    .map_err(ToolError::failed)?;
                self.notify_library();
                serde_json::to_value(track).map_err(|e| ToolError::failed(e.to_string()))?
            }
            "import_remote_playlists" => {
                let service = self.remote_service()?;
                let provider = str_arg(&a, "provider", 32)?;
                let playlist_ids = string_array(&a, "playlistIds", 500)?;
                if playlist_ids.is_empty() {
                    return Err(ToolError::bad("playlistIds must contain at least one ID"));
                }
                serde_json::to_value(
                    service
                        .import_playlists(&provider, playlist_ids)
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "refresh_remote_playlist" => {
                let service = self.remote_service()?;
                let binding_id = str_arg(&a, "bindingId", 256)?;
                serde_json::to_value(
                    service
                        .refresh(&binding_id)
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "search_remote_playlist_writeback_candidates" => {
                let request = parse_writeback_candidates(&a)?;
                let service = self.remote_service()?;
                serde_json::to_value(
                    service
                        .search_remote_playlist_writeback_candidates(
                            &request.binding_id,
                            &request.local_track_id,
                        )
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|_| ToolError::failed("Playlist candidates serialization failed"))?
            }
            "get_playlist_sync_preview" => {
                let request = parse_writeback_preview(&a)?;
                let service = self.remote_service()?;
                let reviewed = request.reviewed_matches.map(|matches| {
                    matches
                        .into_iter()
                        .map(|entry| crate::remote_playlists::ReviewedRemoteTrackMatch {
                            local_track_id: entry.local_track_id,
                            candidate_token: entry.candidate_token,
                        })
                        .collect()
                });
                serde_json::to_value(
                    service
                        .get_sync_preview(&request.binding_id, reviewed)
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "apply_playlist_sync_preview" => {
                let service = self.remote_service()?;
                let preview_id = str_arg(&a, "previewId", 256)?;
                let changes =
                    a.get("changes")
                        .cloned()
                        .map(
                            serde_json::from_value::<
                                crate::remote_playlists::RemotePlaylistSyncChanges,
                            >,
                        )
                        .transpose()
                        .map_err(|e| ToolError::bad(e.to_string()))?;
                serde_json::to_value(
                    service
                        .apply_sync_preview(&preview_id, changes)
                        .await
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "get_remote_playlist_import_job" => {
                let service = self.remote_service()?;
                let job_id = str_arg(&a, "jobId", 256)?;
                serde_json::to_value(
                    service
                        .import_job_status(&job_id)
                        .map_err(ToolError::failed)?,
                )
                .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "cancel_remote_playlist_import" => {
                let service = self.remote_service()?;
                let job_id = str_arg(&a, "jobId", 256)?;
                serde_json::to_value(service.cancel_import(&job_id).map_err(ToolError::failed)?)
                    .map_err(|e| ToolError::failed(e.to_string()))?
            }
            "poll_music_search" => {
                let discovery = DiscoveryService::new(
                    self.artists.clone(),
                    self.acquisition.clone(),
                    self.store.clone(),
                    self.connections.clone(),
                );
                let page = discovery
                    .poll_slskd(&str_arg(&a, "searchId", 300)?)
                    .await
                    .map_err(ToolError::failed)?;
                json!({"page":page,"partial":!page.complete})
            }
            "inspect_source_chapters" => {
                let parent = required_track(&self.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        ToolError::bad("An explicit source candidate is required")
                    })?)
                    .map_err(|e| ToolError::bad(e.to_string()))?;
                validate_public_candidate(&candidate)?;
                let chapters = crate::acquisition::inspect_chapters(
                    &parent,
                    &candidate,
                    &self.store.settings().map_err(ToolError::failed)?,
                )
                .await
                .map_err(ToolError::failed)?;
                let mut registered = Vec::new();
                let mut tracks = Vec::new();
                for chapter in chapters {
                    if !valid_chapter(&chapter, candidate.duration_seconds) {
                        continue;
                    }
                    let inferred = chapter.suggested_track.as_deref();
                    let (label_artist, label_title) = chapter
                        .title
                        .split_once(" - ")
                        .map(|(artist, title)| (artist.trim(), title.trim()))
                        .filter(|(artist, title)| !artist.is_empty() && !title.is_empty())
                        .unwrap_or(("", chapter.title.as_str()));
                    let inferred_artist = inferred
                        .map(|track| track.artist.as_str())
                        .filter(|artist| !artist.trim().is_empty() && *artist != "Unknown artist")
                        .unwrap_or(label_artist);
                    let chapter_track_id = registered_chapter_id(&parent.id, &chapter.id);
                    let track = Track {
                        id: chapter_track_id.clone(),
                        provider: "chapter".into(),
                        provider_id: format!("{}:{}", parent.id, chapter.id),
                        source_url: candidate.url.clone(),
                        artist: inferred_artist.to_owned(),
                        title: inferred
                            .map(|track| track.title.clone())
                            .filter(|title| !title.trim().is_empty())
                            .unwrap_or_else(|| label_title.to_owned()),
                        duration_seconds: Some(chapter.end_seconds - chapter.start_seconds),
                        artwork_url: candidate.artwork_url.clone().or(parent.artwork_url.clone()),
                        isrc: None,
                        catalog_number: None,
                        playback_range: Some(PlaybackRange {
                            parent_track_id: parent.id.clone(),
                            chapter_id: chapter.id.clone(),
                            source_url: candidate.url.clone(),
                            start_time: chapter.start_seconds,
                            end_time: chapter.end_seconds,
                            parent_title: candidate.title.clone(),
                            parent_duration_seconds: candidate.duration_seconds,
                        }),
                        provenance: json!({"sourceKind":"chapter","parentTrackId":parent.id,"parentTrack":parent,"chapterId":chapter.id,"audioCandidate":candidate,"inferredArtist":(!inferred_artist.is_empty()).then_some(inferred_artist)}),
                        ..Track::default()
                    };
                    let saved = self.store.cache_track(&track).map_err(ToolError::failed)?;
                    registered.push(json!({"chapter":chapter,"trackId":chapter_track_id}));
                    tracks.push(safe_track(saved));
                }
                json!({"parentTrackId":parent.id,"candidate":candidate,"chapters":registered,"tracks":tracks})
            }
            "get_autotag_status" => {
                let manager = self.autotag_manager()?;
                let all = manager.records().map_err(ToolError::failed)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "retry_autotag" => {
                json!({"queued":self.autotag_manager()?.retry(&str_arg(&a,"assetId",300)?).map_err(ToolError::failed)?})
            }
            "repair_download_source_tags" => {
                let result = self
                    .autotag_manager()?
                    .repair_download_source_tags(&str_arg(&a, "assetId", 300)?)
                    .await
                    .map_err(ToolError::failed)?;
                json!({
                    "assetId": result.asset_id,
                    "changed": result.changed,
                    "fields": result.fields,
                    "identityStatus": result.identity_status,
                })
            }
            "review_autotag_candidate" => {
                json!({"job":self.autotag_manager()?.review(&str_arg(&a,"assetId",300)?,&str_arg(&a,"providerId",300)?).map_err(ToolError::failed)?})
            }
            "apply_autotag_review" => {
                let fields = string_array(&a, "fieldKeys", 3)?;
                let asset = self
                    .autotag_manager()?
                    .apply_review(&str_arg(&a, "assetId", 300)?, &fields)
                    .await
                    .map_err(ToolError::failed)?;
                let mut value = serde_json::to_value(asset).unwrap_or_else(|_| json!({}));
                if let Some(obj) = value.as_object_mut() {
                    obj.remove("path");
                    if let Some(track) = obj.get_mut("track").and_then(Value::as_object_mut) {
                        track.remove("localPath");
                        strip_file_fields(&mut track["provenance"]);
                    }
                }
                value
            }
            "play_chapter" => {
                let id = str_arg(&a, "trackId", 300)?;
                let track = required_track(&self.store, &id)?;
                if track.playback_range.is_none() {
                    return Err(ToolError::bad("trackId must identify a registered chapter"));
                }
                self.playback("play", vec![id], None, None, None).await?
            }
            "list_radio_stations" => {
                let stations = crate::radio::get_radio_stations_saved(&self.store)
                    .map_err(ToolError::failed)?;
                json!({"stations":stations})
            }
            "search_radio_stations" => {
                let query = optional_str_arg(&a, "query", 120)?;
                let country = optional_str_arg(&a, "country", 80)?;
                let tag = optional_str_arg(&a, "tag", 80)?;
                if [query.as_deref(), country.as_deref(), tag.as_deref()]
                    .into_iter()
                    .all(|value| value.map_or(true, |value| value.trim().is_empty()))
                {
                    return Err(ToolError::bad("Provide a query, country, or tag"));
                }
                let limit = usize_arg(&a, "limit", 50)?.unwrap_or(20).clamp(1, 50);
                let stations = crate::radio::search_radio_stations(
                    query.unwrap_or_default(),
                    country,
                    tag,
                    Some(limit),
                )
                .await
                .map_err(ToolError::failed)?;
                json!({"stations":stations,"count":stations.len()})
            }
            "get_station_details" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let details = crate::radio::get_station_details(station_id, &self.store)
                    .await
                    .map_err(ToolError::failed)?;
                serde_json::to_value(details).map_err(|e| ToolError::failed(e.to_string()))?
            }
            "get_radio_playlist_option" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                serde_json::to_value(
                    crate::radio::get_radio_playlist_option(&self.store, &station_id)
                        .map_err(ToolError::failed)?,
                )
                .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "list_radio_playlist_targets" => serde_json::to_value(
                crate::radio::list_radio_playlist_targets(&self.store)
                    .map_err(ToolError::failed)?,
            )
            .map_err(|error| ToolError::failed(error.to_string()))?,
            "set_radio_playlist_option" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| ToolError::bad("enabled must be a boolean"))?;
                let collection_id = a
                    .get("collectionId")
                    .map(|value| {
                        value
                            .as_str()
                            .filter(|id| id.chars().count() <= 120)
                            .ok_or_else(|| {
                                ToolError::bad(
                                    "collectionId must be text of at most 120 characters",
                                )
                            })
                    })
                    .transpose()?;
                let _guard = self.mutations.lock().await;
                let option = crate::radio::set_radio_playlist_option(
                    &self.store,
                    &station_id,
                    enabled,
                    collection_id,
                )
                .map_err(ToolError::failed)?;
                self.notify_library();
                serde_json::to_value(option)
                    .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "add_radio_station" => {
                let station: crate::radio::RadioStation = serde_json::from_value(
                    a.get("station")
                        .cloned()
                        .ok_or_else(|| ToolError::bad("station is required"))?,
                )
                .map_err(|e| ToolError::bad(format!("Invalid station: {e}")))?;
                let _guard = self.mutations.lock().await;
                let stations = crate::radio::add_radio_station(station, &self.store)
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "add_custom_radio_station" => {
                let name = str_arg(&a, "name", 160)?;
                let url = str_arg(&a, "url", 2048)?;
                let _guard = self.mutations.lock().await;
                let stations = crate::radio::add_custom_radio_station(name, url, &self.store)
                    .await
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "edit_radio_station_url" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let url = str_arg(&a, "url", 2048)?;
                let _guard = self.mutations.lock().await;
                let stations = crate::radio::edit_radio_station_url(station_id, url, &self.store)
                    .await
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "remove_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let _guard = self.mutations.lock().await;
                let stations = crate::radio::remove_radio_station(station_id, &self.store)
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "rename_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let name = str_arg(&a, "name", 160)?;
                let _guard = self.mutations.lock().await;
                let stations = crate::radio::rename_radio_station(station_id, name, &self.store)
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "play_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let station = crate::radio::get_radio_stations_saved(&self.store)
                    .map_err(ToolError::failed)?
                    .into_iter()
                    .find(|station| station.id == station_id)
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Radio station was not found".into(),
                    })?;
                let saved = self
                    .store
                    .cache_track(&radio_station_track(&station))
                    .map_err(ToolError::failed)?;
                self.playback("play", vec![saved.id], None, None, None)
                    .await?
            }
            "get_automation_audit" => {
                let limit = usize_arg(&a, "limit", AUTOMATION_AUDIT_CAPACITY)?.unwrap_or(100);
                if limit == 0 {
                    return Err(ToolError::bad("limit must be at least 1"));
                }
                json!({"items":self.audit.latest(limit)?})
            }
            "get_changes" => {
                let since = a
                    .get("sinceRevision")
                    .and_then(Value::as_u64)
                    .filter(|revision| *revision <= 9_007_199_254_740_991)
                    .ok_or_else(|| {
                        ToolError::bad("sinceRevision must be a nonnegative safe integer")
                    })?;
                let limit = usize_arg(&a, "limit", crate::change_feed::MAX_PAGE)?.unwrap_or(100);
                if limit == 0 {
                    return Err(ToolError::bad("limit must be at least 1"));
                }
                json!(self
                    .store
                    .automation_changes(since, limit)
                    .map_err(ToolError::failed)?)
            }
            "search_library" => {
                let q = str_arg(&a, "query", 500)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let (rows, total) = self
                    .store
                    .search_library_tracks(&[q], limit, offset)
                    .map_err(ToolError::failed)?;
                json!({"items":rows.into_iter().map(safe_track).collect::<Vec<_>>(),"total":total,"offset":offset,"limit":limit,"hasMore":offset.saturating_add(limit)<total})
            }
            "list_tracks_page" | "query_tracks" => {
                let projected = name == "query_tracks";
                let view = if projected {
                    optional_str_arg(&a, "view", 20)?.unwrap_or_else(|| "library".into())
                } else {
                    str_arg(&a, "view", 20)?
                };
                let store_view = match view.as_str() {
                    "library" | "favorites" | "shortlist" => view.as_str(),
                    "collection" | "collections" => "collection",
                    _ => {
                        return Err(ToolError::bad(
                            "view must be library, favorites, shortlist, or collections",
                        ));
                    }
                };
                let collection_id = optional_str_arg(&a, "collectionId", 256)?;
                if store_view == "collection" && collection_id.is_none() {
                    return Err(ToolError::bad(
                        "collectionId is required for the collections view",
                    ));
                }
                if store_view != "collection" && collection_id.is_some() {
                    return Err(ToolError::bad(
                        "collectionId is only valid for the collections view",
                    ));
                }
                let query = optional_str_arg(&a, "query", 500)?;
                let sort_field = optional_str_arg(&a, "sortField", 32)?;
                let sort_field = sort_field
                    .map(|field| match field.as_str() {
                        "rank" => Ok("sourceOrder".to_owned()),
                        "durationSeconds" => Ok("duration".to_owned()),
                        _ if matches!(
                            field.as_str(),
                            "sourceOrder"
                                | "title"
                                | "artist"
                                | "album"
                                | "duration"
                                | "releaseDate"
                                | "dateAdded"
                                | "bpm"
                                | "key"
                                | "plays"
                                | "views"
                        ) =>
                        {
                            Ok(field)
                        }
                        _ => Err(ToolError::bad("Unsupported sortField")),
                    })
                    .transpose()?;
                let direction = optional_str_arg(&a, "direction", 4)?;
                if direction
                    .as_deref()
                    .is_some_and(|value| !matches!(value, "asc" | "desc"))
                {
                    return Err(ToolError::bad("direction must be asc or desc"));
                }
                let min_duration = optional_u32_arg(&a, "minDurationSeconds")?;
                let max_duration = optional_u32_arg(&a, "maxDurationSeconds")?;
                if min_duration
                    .zip(max_duration)
                    .is_some_and(|(min, max)| min > max)
                {
                    return Err(ToolError::bad(
                        "minDurationSeconds cannot exceed maxDurationSeconds",
                    ));
                }
                let availability = optional_str_arg(&a, "availability", 16)?;
                if availability.as_deref().is_some_and(|value| {
                    !matches!(value, "all" | "local" | "not-local" | "missing")
                }) {
                    return Err(ToolError::bad(
                        "availability must be all, local, not-local, or missing",
                    ));
                }
                let provider = optional_str_arg(&a, "provider", 80)?;
                let offset = usize_arg(&a, "offset", 1_000_000)?;
                let cursor = if projected {
                    usize_arg(&a, "cursor", 1_000_000)?
                } else {
                    None
                };
                if cursor.is_some() && offset.is_some() {
                    return Err(ToolError::bad("Use cursor or offset, not both"));
                }
                let offset = cursor.or(offset).unwrap_or(0);
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let fields = projected.then(|| query_track_fields(&a)).transpose()?;
                let owned = if projected {
                    match a.get("owned") {
                        None => None,
                        Some(value) => Some(
                            value
                                .as_bool()
                                .ok_or_else(|| ToolError::bad("owned must be a boolean"))?,
                        ),
                    }
                } else {
                    None
                };
                let (availability, no_matches) =
                    query_track_availability(availability.as_deref(), owned);
                let (rows, total) = if no_matches {
                    (Vec::new(), 0)
                } else {
                    self.store
                        .list_tracks_page_exact_cached(
                            store_view,
                            collection_id.as_deref(),
                            limit,
                            offset,
                            query.as_deref(),
                            sort_field.as_deref(),
                            direction.as_deref(),
                            min_duration,
                            max_duration,
                            availability,
                            provider.as_deref(),
                        )
                        .map_err(ToolError::failed)?
                };
                if let Some(fields) = fields {
                    bounded_query_track_page(rows, &fields, total, offset, limit)?
                } else {
                    json!({"items":rows.into_iter().map(safe_track).collect::<Vec<_>>(),"total":total,"offset":offset,"limit":limit,"hasMore":offset.saturating_add(limit)<total})
                }
            }
            name if playback_history_tool(name) == Some(PlaybackHistoryTool::Search) => {
                let options = playback_history_search_options(&a)?;
                let page = self
                    .history
                    .search(&self.store, options)
                    .map_err(ToolError::failed)?;
                safe_playback_history_page(page)
            }
            name if playback_history_tool(name) == Some(PlaybackHistoryTool::Entry) => {
                let session_id = playback_history_session_id(&a)?;
                let entry = self
                    .history
                    .get_enriched(&self.store, &session_id)
                    .map_err(ToolError::failed)?
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Playback history entry was not found".into(),
                    })?;
                safe_playback_history_entry(entry)
            }
            "resolve_any" => {
                let object = a
                    .as_object()
                    .filter(|object| object.len() == 1)
                    .ok_or_else(|| ToolError::bad("Supply exactly one of text or url"))?;
                let key = if object.contains_key("url") {
                    "url"
                } else {
                    "text"
                };
                let input = str_arg(&a, key, 2048)?;
                if key == "url" && !input.contains("://") {
                    return Err(ToolError::bad("url must contain a supported provider URL"));
                }
                let entity = crate::automation_resolve::resolve(&input)
                    .await
                    .map_err(|error| match error {
                        crate::automation_resolve::ResolveError::Unsupported => ToolError::bad(
                            "Use a supported provider URL or an unambiguous provider:kind:id reference",
                        ),
                        crate::automation_resolve::ResolveError::LookupFailed => ToolError::failed(
                            "The public Bandcamp page did not resolve to the requested entity",
                        ),
                    })?;
                json!({"entity":entity})
            }
            "get_track" => {
                let id = str_arg(&a, "trackId", 300)?;
                let track = required_track(&self.store, &id)?;
                json!({"track":safe_track(track)})
            }
            "get_song_radio" => {
                let track = required_track(&self.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate = serde_json::from_value(
                    a.get("candidate")
                        .cloned()
                        .ok_or_else(|| ToolError::bad("A YouTube seed candidate is required"))?,
                )
                .map_err(|e| ToolError::bad(e.to_string()))?;
                let mut result = crate::radio::start_song_radio(
                    &track,
                    &candidate,
                    &self.store.settings().map_err(ToolError::failed)?,
                    usize_arg(&a, "limit", 50)?.unwrap_or(25),
                )
                .await
                .map_err(ToolError::failed)?;
                result.tracks = result
                    .tracks
                    .iter()
                    .map(|item| self.store.cache_track(item).map_err(ToolError::failed))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                json!(result)
            }
            "wait_for" => {
                let request = parse_wait_request(a)?;
                wait_for_observation(request.timeout_ms, || {
                    self.observe_wait_condition(&request.condition)
                })
                .await?
            }
            "get_capabilities" => {
                require_no_arguments(&a, name)?;
                self.capabilities().await?
            }
            "get_app_status" => {
                if app_status_summary_requested(&a)? {
                    self.status_summary()?
                } else {
                    self.status()
                }
            }
            "resize_app_window" => self.resize_app_window(&a).await?,
            "library_stats" => {
                let (tracks, assets, playlists) =
                    self.store.library_counts().map_err(ToolError::failed)?;
                json!({"tracks":tracks,"assets":assets,"playlists":playlists})
            }
            "list_playlists" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let collections = self.store.list_collections().map_err(ToolError::failed)?;
                let imports = self
                    .store
                    .list_browser_imports()
                    .map_err(ToolError::failed)?;
                let total = collections.len();
                let page = collections
                    .into_iter()
                    .skip(offset)
                    .take(limit)
                    .collect::<Vec<_>>();
                let mut v = Vec::new();
                for c in page {
                    let snaps = imports
                        .iter()
                        .filter(|s| s.collection_id == c.id)
                        .collect::<Vec<_>>();
                    v.push(json!({"playlist":c,"browserSource":self.store.is_browser_source_collection(&c.id).unwrap_or(false),"latestFetchedAt":snaps.first().map(|s|s.fetched_at.clone()),"sourceProvider":snaps.first().map(|s|s.provider.clone()),"sourceUrl":snaps.first().map(|s|s.source_url.clone()),"latestSnapshotId":snaps.first().map(|s|s.id.clone()),"entryCount":snaps.first().map(|s|s.captured_count),"versions":snaps.len()}));
                }
                json!({"items":v,"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "get_playlist" => {
                let id = str_arg(&a, "playlistId", 300)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let collection = self
                    .store
                    .list_collections()
                    .map_err(ToolError::failed)?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Playlist was not found".into(),
                    })?;
                if self
                    .store
                    .is_browser_source_collection(&id)
                    .map_err(ToolError::failed)?
                {
                    let imports = self
                        .store
                        .list_browser_imports()
                        .map_err(ToolError::failed)?
                        .into_iter()
                        .filter(|s| s.collection_id == id)
                        .collect::<Vec<_>>();
                    let snapshot_id = a
                        .get("snapshotId")
                        .map(|v| {
                            v.as_str()
                                .ok_or_else(|| ToolError::bad("snapshotId must be a string"))
                        })
                        .transpose()?;
                    let info = if let Some(snapshot_id) = snapshot_id {
                        imports.iter().find(|s| s.id == snapshot_id)
                    } else {
                        imports.first()
                    }
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Browser playlist snapshot was not found".into(),
                    })?;
                    let chart = self
                        .store
                        .load_browser_import(&info.id)
                        .map_err(ToolError::failed)?;
                    let total = chart.tracks.len();
                    let tracks = chart
                        .tracks
                        .into_iter()
                        .skip(offset)
                        .take(limit)
                        .collect::<Vec<_>>();
                    let versions=imports.iter().map(|v|json!({"snapshotId":v.id,"fetchedAt":v.fetched_at,"title":v.title,"complete":v.complete})).collect::<Vec<_>>();
                    json!({"playlist":collection,"snapshot":{"snapshotId":info.id,"fetchedAt":info.fetched_at,"title":info.title,"sourceUrl":info.source_url,"complete":info.complete},"versions":versions,"tracks":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
                } else {
                    let all = self
                        .store
                        .list_tracks("collection", Some(&id))
                        .map_err(ToolError::failed)?;
                    let total = all.len();
                    let tracks = all.into_iter().skip(offset).take(limit).collect::<Vec<_>>();
                    json!({"playlist":collection,"tracks":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
                }
            }
            "search_tracks" => {
                let query = str_arg(&a, "query", 300)?;
                let ids = if a.get("providers").is_some() {
                    string_array(&a, "providers", 20)?
                } else {
                    vec![]
                };
                if ids.iter().any(|id| {
                    ![
                        "library",
                        "musicbrainz",
                        "youtube",
                        "soundcloud",
                        "bandcamp",
                        "soulseek",
                        "monochrome",
                    ]
                    .contains(&id.as_str())
                }) {
                    return Err(ToolError::bad(
                        "Choose a searchable track source or library",
                    ));
                }
                let discovery = DiscoveryService::new(
                    self.artists.clone(),
                    self.acquisition.clone(),
                    self.store.clone(),
                    self.connections.clone(),
                );
                let pages = discovery
                    .async_shared_search(DiscoveryRequest {
                        query,
                        source_ids: ids,
                        kinds: vec!["track".into()],
                        cursor: None,
                        limit: Some(50),
                        isrc: None,
                        exact_video_url: false,
                    })
                    .await;
                let mut found = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut warnings = Vec::new();
                for page in &pages {
                    warnings.extend(page.warnings.clone());
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            if seen.insert(track.id.clone()) && found.len() < 100 {
                                found.push(
                                    self.store.cache_track(track).map_err(ToolError::failed)?,
                                );
                            }
                        }
                    }
                }
                json!({"items":found.into_iter().map(safe_track).collect::<Vec<_>>(),"warnings":warnings,"pages":pages,"partial":pages.iter().any(|page|!page.complete)})
            }
            "search_artists" => {
                search_artist_payload(&self.artists, self.connections.clone(), &a).await?
            }
            "get_artist_discography" => {
                let artist = artist_arg(&a)?;
                let cursor = cursor_arg(&a)?;
                let found = self
                    .artists
                    .get_artist_discography(&artist, cursor, &self.artist_credentials().await?)
                    .await
                    .map_err(ToolError::failed)?;
                json!(found)
            }
            "get_release_editions" => {
                let artist = artist_arg(&a)?;
                let release = release_arg(&a)?;
                let cursor = cursor_arg(&a)?;
                let found = self
                    .artists
                    .get_release_editions(
                        &release,
                        &artist,
                        cursor,
                        &self.artist_credentials().await?,
                    )
                    .await
                    .map_err(ToolError::failed)?;
                json!(found)
            }
            "get_release_tracks" => {
                let artist = artist_arg(&a)?;
                let release = release_arg(&a)?;
                let tracks = if release.release.provider == "bandcamp" {
                    crate::collection_sources::get_bandcamp_release_tracks(
                        &release.source_url,
                        &release.release.id,
                    )
                    .await
                } else {
                    self.artists
                        .get_release_tracks(&release, &artist, &self.artist_credentials().await?)
                        .await
                }
                .map_err(ToolError::failed)?;
                let mut saved = Vec::with_capacity(tracks.len());
                for track in tracks {
                    let track = self.store.cache_track(&track).map_err(ToolError::failed)?;
                    saved.push(safe_track(track));
                }
                let total = saved.len();
                json!({"tracks":saved,"total":total})
            }
            "get_artist_tracks" => {
                let artist = artist_arg(&a)?;
                let mut page = self
                    .artists
                    .get_artist_tracks(&artist, cursor_arg(&a)?, &self.artist_credentials().await?)
                    .await
                    .map_err(ToolError::failed)?;
                let mut saved = Vec::new();
                for mut track in page.items.drain(..) {
                    match self.store.cache_track(&track) {
                        Ok(value) => {
                            track = value;
                            saved.push(safe_track(track));
                        }
                        Err(e) => page
                            .warnings
                            .push(format!("A recording could not be saved: {e}")),
                    }
                }
                json!({"artist":page.artist,"items":saved,"nextCursor":page.next_cursor,"source":page.source,"warnings":page.warnings})
            }
            "get_artist_collaborations" => {
                let artist = artist_arg(&a)?;
                let page = self
                    .artists
                    .get_artist_collaborations(
                        &artist,
                        cursor_arg(&a)?,
                        &self.artist_credentials().await?,
                    )
                    .await
                    .map_err(ToolError::failed)?;
                json!(page)
            }
            "preview_artist_links" => {
                let artist = serde_json::from_value::<ArtistRef>(a["artist"].clone())
                    .map_err(|error| ToolError::bad(error.to_string()))?;
                let settings = a
                    .get("settings")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|error| ToolError::bad(error.to_string()))?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Artist link preview is unavailable"))?;
                serde_json::to_value(
                    crate::catalog_artist_navigation::preview_artist_links(
                        &state, artist, settings,
                    )
                    .await
                    .map_err(ToolError::failed)?,
                )
                .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "get_artist_profile" => {
                let artist = artist_arg(&a)?;
                let mut profile = self
                    .artists
                    .get_artist_profile(&artist, &self.artist_credentials().await?)
                    .await
                    .map_err(ToolError::failed)?;
                let mut saved = Vec::new();
                for mut track in profile.top_tracks.drain(..) {
                    match self.store.cache_track(&track) {
                        Ok(value) => {
                            track = value;
                            saved.push(safe_track(track));
                        }
                        Err(e) => profile
                            .warnings
                            .push(format!("A top track could not be saved: {e}")),
                    }
                }
                profile.top_tracks = Vec::new();
                let mut value =
                    serde_json::to_value(profile).map_err(|e| ToolError::failed(e.to_string()))?;
                value["topTracks"] = json!(saved);
                value
            }
            "create_playlist" => {
                let _guard = self.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                let name = str_arg(&a, "name", 120)?;
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let signature = json!({"name":name});
                let mut idempotency = None;
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(ToolError::bad("idempotencyKey too long"));
                    }
                    let mut db = self
                        .store
                        .get_json_preference(IDEMPOTENCY_KEY)
                        .map_err(ToolError::failed)?
                        .unwrap_or_else(|| json!({}));
                    if !db.is_object() {
                        db = json!({});
                    }
                    if let Some(id) = idempotent_id(&db, key, "create_playlist", &signature)? {
                        return Ok(if dry_run {
                            planned_change(
                                "create_playlist",
                                json!({"name":name,"playlistId":id,"reused":true}),
                            )
                        } else {
                            json!({"playlistId":id,"reused":true})
                        });
                    }
                    idempotency = Some(db);
                }
                if dry_run {
                    return Ok(planned_change(
                        "create_playlist",
                        json!({"name":name,"reused":false}),
                    ));
                }
                let playlist = self
                    .store
                    .create_collection(&name)
                    .map_err(ToolError::failed)?;
                if let Some(mut db) = idempotency {
                    db[key] = json!({"operation":"create_playlist","signature":signature,"id":playlist.id});
                    self.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(ToolError::failed)?;
                }
                self.notify_library();
                json!({"playlistId":playlist.id,"reused":false})
            }
            "add_tracks_to_playlist" => {
                let _guard = self.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                let id = str_arg(&a, "playlistId", 300)?;
                let mut ids = string_array(&a, "trackIds", 500)?;
                let mut seen = std::collections::HashSet::new();
                ids.retain(|v| seen.insert(v.clone()));
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let signature = json!({"playlistId":id,"trackIds":ids});
                let mut db = self
                    .store
                    .get_json_preference(IDEMPOTENCY_KEY)
                    .map_err(ToolError::failed)?
                    .unwrap_or_else(|| json!({}));
                if !db.is_object() {
                    db = json!({});
                }
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(ToolError::bad("idempotencyKey too long"));
                    }
                    if let Some(playlist_id) =
                        idempotent_id(&db, key, "add_tracks_to_playlist", &signature)?
                    {
                        return Ok(if dry_run {
                            planned_change(
                                "add_tracks_to_playlist",
                                json!({"playlistId":playlist_id,"reused":true,"trackIdsToAdd":[]}),
                            )
                        } else {
                            json!({"playlistId":playlist_id,"reused":true})
                        });
                    }
                }
                let original = self
                    .store
                    .list_collections()
                    .map_err(ToolError::failed)?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Playlist was not found".into(),
                    })?;
                let mut ts = Vec::new();
                for tid in ids {
                    ts.push(
                        self.store
                            .get_track(&tid)
                            .map_err(ToolError::failed)?
                            .ok_or_else(|| ToolError {
                                code: "NOT_FOUND",
                                message: format!("Track was not found: {tid}"),
                            })?,
                    );
                }
                let browser_snapshot = if self
                    .store
                    .is_browser_source_collection(&id)
                    .map_err(ToolError::failed)?
                {
                    let copy_name = format!("{} (Copy)", original.name);
                    if copy_name.chars().count() > 120 {
                        return Err(ToolError::failed(
                            "Collection name must contain 1–120 characters",
                        ));
                    }
                    let snapshot = self
                        .store
                        .list_browser_imports()
                        .map_err(ToolError::failed)?
                        .into_iter()
                        .find(|import| import.collection_id == id)
                        .ok_or_else(|| ToolError {
                            code: "NOT_FOUND",
                            message: "No saved browser playlist snapshot was found".into(),
                        })?;
                    let existing = self
                        .store
                        .load_browser_import(&snapshot.id)
                        .map_err(ToolError::failed)?
                        .tracks;
                    Some((copy_name, existing))
                } else {
                    None
                };
                if dry_run {
                    let copy_name = browser_snapshot.as_ref().map(|(name, _)| name);
                    let snapshot = browser_snapshot
                        .as_ref()
                        .map(|(_, tracks)| tracks.as_slice());
                    let additions = playlist_dry_run_additions(&self.store, &id, &ts, snapshot)
                        .map_err(ToolError::failed)?;
                    return Ok(planned_change(
                        "add_tracks_to_playlist",
                        json!({
                            "playlistId":id, "copyName":copy_name, "trackIdsToAdd":additions, "reused":false
                        }),
                    ));
                }
                let target_id = if let Some((copy_name, existing)) = browser_snapshot {
                    let copied = self
                        .store
                        .create_collection(&copy_name)
                        .map_err(ToolError::failed)?;
                    self.store
                        .replace_playlist_entries(&copied.id, &existing)
                        .map_err(ToolError::failed)?;
                    copied.id
                } else {
                    id.clone()
                };
                let before = self
                    .store
                    .list_tracks("collection", Some(&target_id))
                    .map_err(ToolError::failed)?
                    .len();
                self.store
                    .add_to_collection(&target_id, &ts)
                    .map_err(ToolError::failed)?;
                crate::playlist_preferences::resync_favorite_flags_after_collection_change(
                    &self.store,
                    &target_id,
                )
                .map_err(ToolError::failed)?;
                let added = self
                    .store
                    .list_tracks("collection", Some(&target_id))
                    .map_err(ToolError::failed)?
                    .len()
                    .saturating_sub(before);
                if !key.is_empty() {
                    db[key] = json!({"operation":"add_tracks_to_playlist","signature":signature,"id":target_id});
                    self.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(ToolError::failed)?;
                }
                self.notify_library();
                json!({"added":added,"playlistId":target_id,"copied":target_id!=id,"reused":false})
            }
            "identify_playing_track" => {
                let capture_id = parse_identification_capture_id(&a, false)?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Playback identification is unavailable"))?;
                if state.playback.native_enabled() {
                    serde_json::to_value(
                        crate::identify_playing_track(state, capture_id)
                            .await
                            .map_err(ToolError::failed)?,
                    )
                    .map_err(|error| ToolError::failed(error.to_string()))?
                } else {
                    self.identify_playing_track_via_ui(capture_id).await?
                }
            }
            "cancel_playing_track_identification" => {
                let capture_id = parse_identification_capture_id(&a, true)?
                    .ok_or_else(|| ToolError::bad("captureId is required"))?;
                let state = self
                    .app
                    .try_state::<crate::AppState>()
                    .ok_or_else(|| ToolError::failed("Playback identification is unavailable"))?;
                // These are explicit ID-scoped calls to the native and
                // WebView registries plus the owned WebView UI request. Calling
                // both registries records a bounded pre-cancel tombstone if
                // identify has not reached its backend yet. No arbitrary
                // command name or invoke payload is accepted.
                let backend_cancelled = cancel_identification_registries(
                    &capture_id,
                    |id| state.playback.cancel_playing_track_identification(id),
                    |id| state.webview_identification.cancel_pcm_capture(id),
                );
                let ui_cancelled = self.cancel_identify_request(&capture_id);
                json!({"cancelled":backend_cancelled || ui_cancelled})
            }
            "capture_main_ui" => {
                require_no_arguments(&a, name)?;
                crate::main_ui_capture::capture(&self.app)
                    .await
                    .map_err(ToolError::failed)?
            }
            "inspect_playback_layout" => self.inspect_playback_layout().await?,
            "inspect_native_output" => {
                require_no_arguments(&a, name)?;
                self.playback
                    .get()
                    .ok_or_else(|| ToolError::failed("Native playback unavailable"))?
                    .inspect_native_output()
                    .await
                    .map_err(ToolError::failed)?
            }
            "get_live_bpm" => {
                require_no_arguments(&a, name)?;
                match self.playback.get() {
                    Some(playback) => {
                        json!(playback.live_bpm().await.map_err(ToolError::failed)?)
                    }
                    None => Value::Null,
                }
            }
            "interact_queue_ui" => self.interact_queue_ui(&a).await?,
            "set_player_panel" => {
                self.set_player_panel(parse_player_panel_request(&a)?)
                    .await?
            }
            "search_ui" => self.search_ui(parse_search_ui_request(&a)?).await?,
            "inspect_search_ui" => self.search_control("inspect", &a).await?,
            "inspect_search_cards" => self.search_control("inspect_cards", &a).await?,
            "open_search_card" => self.search_control("open_card", &a).await?,
            "set_search_continuation" => self.search_control("set_continue", &a).await?,
            "play_search_result" => self.search_control("play", &a).await?,
            "navigate_ui" => self.navigate_ui(parse_ui_navigation_request(&a)?).await?,
            "download_loaded_catalog_release_album" => self.start_release_download(&a)?,
            "download_loaded_local_playlist" => self.start_local_playlist_download(&a)?,
            "get_catalog_release_download_status" => {
                let id = parse_release_download_operation_id(&a)?;
                self.release_download_operations
                    .lock()
                    .map_err(|_| ToolError::failed("Download operation registry unavailable"))?
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| ToolError::bad("Download operation was not found"))?
            }
            "get_local_playlist_download_status" => {
                let id = parse_release_download_operation_id(&a)?;
                self.release_download_operations
                    .lock()
                    .map_err(|_| ToolError::failed("Download operation registry unavailable"))?
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| ToolError::bad("Download operation was not found"))?
            }
            "playback_state" => {
                let offset = a.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                self.playback_snapshot_page(offset, limit)
            }
            "play_tracks_queued" => {
                self.queued_play_tracks(
                    Self::queued_operation_id(&a)?,
                    string_array(&a, "trackIds", 500)?,
                )
                .await?
            }
            "get_playback_operation" => {
                self.queued_playback_status(&Self::queued_operation_id(&a)?)
            }
            "cancel_playback_operation" => {
                self.cancel_queued_playback(&Self::queued_operation_id(&a)?)
                    .await?
            }
            "play_tracks" => {
                let ids = string_array(&a, "trackIds", 500)?;
                self.playback(
                    "play",
                    ids,
                    a.get("mode").and_then(Value::as_str).map(str::to_owned),
                    None,
                    None,
                )
                .await?
            }
            "pause_playback" | "resume_playback" => {
                let full = playback_detail_full(&a)?;
                let action = if name == "pause_playback" {
                    "pause"
                } else {
                    "resume"
                };
                let state = self.playback(action, vec![], None, None, None).await?;
                if full {
                    state
                } else {
                    compact_playback_summary(&state)
                }
            }
            "list_recent_failures" => {
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(25);
                crate::failure_log::list(limit)
            }
            "queue_tracks" => {
                self.queue_tracks(
                    string_array(&a, "trackIds", 500)?,
                    queue_mode(&a)?,
                    queue_origin(&a)?,
                )
                .await?
            }
            "restore_queue" => self.restore_queue(queue_undo_token(&a)?).await?,
            "snapshot_queue" => self.snapshot_queue().await?,
            "restore_queue_snapshot" => {
                let resume = match a.get("resume") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(resume)) => Some(*resume),
                    Some(_) => return Err(ToolError::bad("resume must be a boolean")),
                };
                self.restore_queue_snapshot(queue_snapshot_id(&a)?, resume)
                    .await?
            }
            "seek_playback" => {
                let n = a
                    .get("position")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.)
                    .ok_or_else(|| ToolError::bad("position must be nonnegative seconds"))?;
                self.playback("seek", vec![], None, Some(n), None).await?
            }
            "set_volume" => {
                let n = a
                    .get("volume")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && (0. ..=1.).contains(v))
                    .ok_or_else(|| ToolError::bad("volume must be from 0 to 1"))?;
                self.playback("volume", vec![], None, None, Some(n)).await?
            }
            "search_audio_sources" => {
                let providers = string_array(&a, "providers", 10)?;
                if let Some(track_id) = a.get("trackId").and_then(Value::as_str) {
                    let track = required_track(&self.store, track_id)?;
                    let candidates = crate::acquisition::find_candidates(
                        &track,
                        &providers,
                        &self.store.settings().map_err(ToolError::failed)?,
                    )
                    .await
                    .map_err(ToolError::failed)?;
                    json!({"items":candidates})
                } else {
                    let mut tracks = self
                        .acquisition
                        .search_audio_tracks(
                            &str_arg(&a, "query", 500)?,
                            &providers,
                            &self.store.settings().map_err(ToolError::failed)?,
                        )
                        .await
                        .map_err(ToolError::failed)?;
                    let mut warnings = Vec::new();
                    for track in &mut tracks {
                        match self.store.cache_track(track) {
                            Ok(saved) => *track = saved,
                            Err(e) => warnings.push(e),
                        }
                    }
                    tracks.truncate(100);
                    json!({"items":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"warnings":warnings})
                }
            }
            "inspect_audio_source" => {
                let track = required_track(&self.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate = serde_json::from_value(
                    a.get("candidate")
                        .cloned()
                        .ok_or_else(|| ToolError::bad("An explicit candidate is required"))?,
                )
                .map_err(|e| ToolError::bad(e.to_string()))?;
                let inspected = self
                    .acquisition
                    .inspect_formats(
                        &track,
                        &candidate,
                        &self.store.settings().map_err(ToolError::failed)?,
                    )
                    .await
                    .map_err(ToolError::failed)?;
                json!({"candidate":inspected})
            }
            "assess_download_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let candidate: Candidate = serde_json::from_value(
                    a.get("candidate")
                        .cloned()
                        .ok_or_else(|| ToolError::bad("An explicit candidate is required"))?,
                )
                .map_err(|e| ToolError::bad(e.to_string()))?;
                json!(assess_download_source_with_saved_settings(
                    &self.store,
                    &track_id,
                    &candidate,
                )?)
            }
            "browse_soulseek_directory" => {
                let (_cancel, receiver) = tokio::sync::watch::channel(false);
                let browse = self
                    .acquisition
                    .browse_soulseek_directory(
                        &str_arg(&a, "username", 128)?,
                        &str_arg(&a, "directory", 2048)?,
                        receiver,
                    )
                    .await
                    .map_err(ToolError::failed)?;
                // Browsed peer rows remain catalog cache entries, not Library
                // membership. This makes returned IDs usable by the explicit
                // download tool without silently adding them to the Library.
                for track in &browse.tracks {
                    self.store.cache_track(track).map_err(ToolError::failed)?;
                }
                json!(browse)
            }
            "get_playback_diagnostics_status" => json!(crate::playback_diagnostics::status()),
            "get_playback_diagnostics_report" => {
                playback_diagnostics_report(&a, crate::playback_diagnostics::export)?
            }
            "explain_playback_failure" => {
                let selector = playback_failure_selector(&a)?;
                let snapshot = self.playback_snapshot_page(0, 1);
                explain_playback_failure(selector, &snapshot, crate::playback_diagnostics::export())
            }
            "clear_playback_diagnostics" => json!(crate::playback_diagnostics::clear()),
            "get_youtube_support_status" => {
                require_no_arguments(&a, name)?;
                let manager = crate::youtube_support::global()
                    .ok_or_else(|| ToolError::failed("YouTube support is not initialized"))?;
                serde_json::to_value(manager.status().await)
                    .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "check_youtube_support_update" => {
                let manager = crate::youtube_support::global()
                    .ok_or_else(|| ToolError::failed("YouTube support is not initialized"))?;
                let check = match a
                    .get("channel")
                    .and_then(Value::as_str)
                    .unwrap_or("recommended")
                {
                    "recommended" => manager.check_recommended_update().await,
                    "stable" => manager
                        .check_stable_update()
                        .await
                        .map_err(ToolError::failed)?,
                    "nightly" => manager
                        .check_advanced_update()
                        .await
                        .map_err(ToolError::failed)?,
                    _ => {
                        return Err(ToolError::bad(
                            "channel must be recommended, stable or nightly",
                        ))
                    }
                };
                serde_json::to_value(check).map_err(|error| ToolError::failed(error.to_string()))?
            }
            "update_youtube_support" => {
                // Same guards as the Settings → Troubleshooting update button.
                let manager = crate::youtube_support::global()
                    .ok_or_else(|| ToolError::failed("YouTube support is not initialized"))?;
                if self
                    .store
                    .list_jobs()
                    .map_err(ToolError::failed)?
                    .iter()
                    .any(|job| !matches!(job.state.as_str(), "completed" | "failed" | "cancelled"))
                {
                    return Err(ToolError::failed(
                        "Finish or cancel active downloads before changing YouTube support",
                    ));
                }
                let channel = a
                    .get("channel")
                    .and_then(Value::as_str)
                    .unwrap_or("recommended");
                let managed = crate::acquisition::uses_managed_ytdlp(
                    &self
                        .store
                        .settings()
                        .map_err(ToolError::failed)?
                        .yt_dlp_path,
                );
                let status = match channel {
                    "recommended" => manager.update_recommended().await,
                    "stable" | "nightly" if !managed => {
                        Err("Burrata uses an externally managed yt-dlp executable".into())
                    }
                    "stable" => manager.update_stable(|_| {}).await,
                    "nightly" => manager.update_advanced(|_| {}).await,
                    _ => {
                        return Err(ToolError::bad(
                            "channel must be recommended, stable or nightly",
                        ))
                    }
                }
                .map_err(ToolError::failed)?;
                let _ = self.emit_event("youtube-support-changed", ());
                serde_json::to_value(status)
                    .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "create_track_bookmark" => {
                // Same keying as the seek-bar context menu, for automated checks.
                let track_id = a
                    .get("trackId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ToolError::bad("trackId is required"))?;
                let position = a
                    .get("positionSeconds")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| ToolError::bad("positionSeconds is required"))?;
                let name = a.get("name").and_then(Value::as_str);
                let track = self
                    .store
                    .get_track(track_id)
                    .map_err(ToolError::failed)?
                    .ok_or_else(|| ToolError::bad("Track not found"))?;
                let key = crate::track_bookmark_source_key(&self.store, &track)
                    .map_err(ToolError::failed)?;
                let bookmark = self
                    .store
                    .create_track_bookmark(&key, Some(track.id.as_str()), &track, position, name)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(bookmark)
                    .map_err(|error| ToolError::failed(error.to_string()))?
            }
            "list_library_entities" => {
                let kind = a.get("kind").and_then(Value::as_str).unwrap_or("artist");
                let query = a.get("query").and_then(Value::as_str).unwrap_or("");
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let page = self
                    .store
                    .list_library_entities(kind, None, query, limit, offset)
                    .map_err(ToolError::failed)?;
                serde_json::to_value(page).map_err(|error| ToolError::failed(error.to_string()))?
            }
            "get_acquisition_preferences" => {
                require_no_arguments(&a, name)?;
                let settings = self.store.settings().map_err(ToolError::failed)?;
                acquisition_preferences(&settings)
            }
            "set_live_bpm_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| ToolError::bad("enabled must be a boolean"))?;
                let preferences = update_acquisition_preferences(&self.store, Some(enabled), None)
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("acquisition-preferences-changed", preferences.clone());
                preferences
            }
            "set_download_layout" => {
                let layout = match str_arg(&a, "layout", 32)?.as_str() {
                    "flat" => DownloadLayout::Flat,
                    "playlist" => DownloadLayout::Playlist,
                    "artistAlbum" | "lidarrJellyfin" => DownloadLayout::LidarrJellyfin,
                    _ => {
                        return Err(ToolError::bad(
                            "layout must be flat, artistAlbum, playlist, or lidarrJellyfin",
                        ))
                    }
                };
                if dry_run_requested(&a)? {
                    let settings = self.store.settings().map_err(ToolError::failed)?;
                    return Ok(planned_change(
                        "set_download_layout",
                        json!({
                            "previousLayout":settings.download_layout,
                            "downloadLayout":layout,
                            "changed":settings.download_layout != layout
                        }),
                    ));
                }
                let preferences = update_acquisition_preferences(&self.store, None, Some(layout))
                    .map_err(ToolError::failed)?;
                let _ = self.emit_event("acquisition-preferences-changed", preferences.clone());
                preferences
            }
            "set_playback_diagnostics_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| ToolError::bad("enabled is required"))?;
                let mut settings = self.store.settings().map_err(ToolError::failed)?;
                settings.playback_diagnostics_enabled = enabled;
                self.store
                    .save_settings(&settings)
                    .map_err(ToolError::failed)?;
                crate::playback_diagnostics::set_enabled(enabled);
                json!(crate::playback_diagnostics::status())
            }
            "start_slskd_search" => {
                json!({"searchId":self.acquisition.start_slskd_search(&str_arg(&a,"query",500)?).await.map_err(ToolError::failed)?})
            }
            "get_slskd_search" => json!(self
                .acquisition
                .poll_slskd_search(&str_arg(&a, "searchId", 300)?)
                .await
                .map_err(ToolError::failed)?),
            "cancel_slskd_search" => {
                self.acquisition
                    .cancel_slskd_search(&str_arg(&a, "searchId", 300)?)
                    .await
                    .map_err(ToolError::failed)?;
                json!({"cancelled":true})
            }
            "download_candidate" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let track = self
                    .store
                    .get_track(&track_id)
                    .map_err(ToolError::failed)?
                    .ok_or_else(|| ToolError {
                        code: "NOT_FOUND",
                        message: "Track was not found; add it to the library first".into(),
                    })?;
                let candidate: Candidate = serde_json::from_value(
                    a.get("candidate")
                        .cloned()
                        .ok_or_else(|| ToolError::bad("An explicit candidate is required"))?,
                )
                .map_err(|e| ToolError::bad(e.to_string()))?;
                let playlist_context = download_playlist_context(&a)?;
                let _guard = self.mutations.lock().await;
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let mut db = self
                    .store
                    .get_json_preference(IDEMPOTENCY_KEY)
                    .map_err(ToolError::failed)?
                    .unwrap_or_else(|| json!({}));
                if !db.is_object() {
                    db = json!({});
                }
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(ToolError::bad("idempotencyKey too long"));
                    }
                    let signature = json!({"trackId":track.id,"candidateId":candidate.id,"formatId":a.get("formatId"),"outputProfile":a.get("outputProfile"),"chapterIds":a.get("chapterIds"),"disposition":a.get("disposition"),"playlistContext":playlist_context.clone()});
                    if let Some(job_id) = idempotent_id(&db, key, "download_candidate", &signature)?
                    {
                        let job = self.store.get_job(&job_id).map_err(ToolError::failed)?;
                        return Ok(json!({"job":safe_job(job),"reused":true}));
                    }
                }
                let format_id = a
                    .get("formatId")
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| ToolError::bad("formatId must be a string"))
                    })
                    .transpose()?;
                let chapter_ids = a
                    .get("chapterIds")
                    .map(|_| string_array(&a, "chapterIds", 500))
                    .transpose()?;
                let req = DownloadRequest {
                    disposition: serde_json::from_value(
                        a.get("disposition")
                            .cloned()
                            .unwrap_or_else(|| json!({"mode":"keep"})),
                    )
                    .map_err(|e| ToolError::bad(format!("Invalid file disposition: {e}")))?,
                    track,
                    candidate,
                    format_id,
                    output_profile: a
                        .get("outputProfile")
                        .and_then(Value::as_str)
                        .unwrap_or("source")
                        .into(),
                    chapter_ids,
                    playlist_context: playlist_context.clone(),
                };
                let job = self
                    .acquisition
                    .enqueue(req, self.store.settings().map_err(ToolError::failed)?)
                    .await
                    .map_err(ToolError::failed)?;
                if !key.is_empty() {
                    db[key] = json!({"operation":"download_candidate","signature":{"trackId":job.track.id,"candidateId":job.candidate.id,"formatId":job.format_id,"outputProfile":job.output_profile,"chapterIds":job.chapter_ids,"disposition":a.get("disposition"),"playlistContext":job.playlist_context},"id":job.id});
                    self.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(ToolError::failed)?;
                }
                json!({"job":safe_job(job),"reused":false})
            }
            "download_jobs" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let all = self.store.list_jobs().map_err(ToolError::failed)?;
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).map(safe_job).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "retry_download" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                if dry_run_requested(&a)? {
                    let job = self.store.get_job(&job_id).map_err(ToolError::failed)?;
                    if !matches!(job.state.as_str(), "failed" | "cancelled" | "interrupted") {
                        return Err(ToolError::failed(
                            "Only failed, cancelled or interrupted jobs can be retried",
                        ));
                    }
                    return Ok(planned_change(
                        "retry_download",
                        json!({
                            "jobId":job.id, "previousState":job.state, "state":"queued", "progress":0,
                            "providerValidationOnApply":true
                        }),
                    ));
                }
                let job = self
                    .acquisition
                    .retry(&job_id, self.store.settings().map_err(ToolError::failed)?)
                    .await
                    .map_err(ToolError::failed)?;
                json!({"job":safe_job(job)})
            }
            "cancel_download" => {
                self.acquisition
                    .cancel(&str_arg(&a, "jobId", 300)?)
                    .await
                    .map_err(ToolError::failed)?;
                json!({"cancelled":true})
            }
            "analyze_library" => {
                let ids = a
                    .get("assetIds")
                    .map(|_| string_array(&a, "assetIds", 1000))
                    .transpose()?;
                let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
                json!({"queued":self.analysis.queue(ids,force).map_err(ToolError::failed)?})
            }
            "analysis_status" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let all = self.analysis.status().map_err(ToolError::failed)?;
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "export_mixxx_playlist" => {
                let collection_id = str_arg(&a, "playlistId", 300)?;
                let result = crate::playlist_sync::export_mixxx_playlist(
                    &self.store,
                    &self.store.settings().map_err(ToolError::failed)?,
                    &collection_id,
                )
                .map_err(ToolError::failed)?;
                json!({"path":result.path,"exported":result.exported,"missing":result.missing,"total":result.total})
            }
            _ => {
                return Err(ToolError {
                    code: "UNKNOWN_TOOL",
                    message: format!("Unknown tool: {name}"),
                });
            }
        };
        Ok(result)
    }
    async fn artist_credentials(&self) -> Result<ArtistCredentials, ToolError> {
        crate::artist_credentials(self.connections.clone())
            .await
            .map_err(ToolError::failed)
    }
    fn notify_library(&self) {
        let _ = self.emit_event(
            "automation-library-changed",
            json!({"at":chrono::Utc::now().to_rfc3339()}),
        );
    }
    fn autotag_manager(&self) -> Result<Arc<crate::autotag::AutoTagger>, ToolError> {
        self.autotag
            .lock()
            .map_err(|_| ToolError::failed("Autotag manager unavailable"))?
            .clone()
            .ok_or_else(|| ToolError::failed("Autotag manager is not configured"))
    }
}

async fn forward_authoritative_playback_updates(
    mut webview: tokio::sync::watch::Receiver<Value>,
    mut native: tokio::sync::watch::Receiver<Value>,
    updates: tokio::sync::watch::Sender<Value>,
    native_enabled: impl Fn() -> bool + Send + 'static,
) {
    loop {
        tokio::select! {
            _ = updates.closed() => return,
            changed = webview.changed() => if changed.is_err() { return; },
            changed = native.changed() => if changed.is_err() { return; },
        }
        let value = if native_enabled() {
            native.borrow().clone()
        } else {
            webview.borrow().clone()
        };
        if updates.send(value).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod playback_subscription_tests {
    use super::forward_authoritative_playback_updates;
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use tokio::sync::watch;

    #[tokio::test]
    async fn aggregate_subscription_switches_owner_and_ignores_stale_engine_updates() {
        let (webview_tx, webview_rx) = watch::channel(json!({"engine":"webview","revision":1}));
        let (native_tx, native_rx) = watch::channel(json!({"engine":"native","revision":1}));
        let enabled = Arc::new(AtomicBool::new(false));
        let enabled_for_task = enabled.clone();
        let (updates_tx, mut updates_rx) = watch::channel(json!({"engine":"webview","revision":1}));
        let task = tokio::spawn(forward_authoritative_playback_updates(
            webview_rx,
            native_rx,
            updates_tx,
            move || enabled_for_task.load(Ordering::Acquire),
        ));

        native_tx
            .send(json!({"engine":"native","revision":2}))
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), updates_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updates_rx.borrow()["engine"], "webview");
        assert_eq!(updates_rx.borrow()["revision"], 1);

        enabled.store(true, Ordering::Release);
        native_tx
            .send(json!({"engine":"native","revision":3}))
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), updates_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updates_rx.borrow()["engine"], "native");
        assert_eq!(updates_rx.borrow()["revision"], 3);

        webview_tx
            .send(json!({"engine":"webview","revision":99}))
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), updates_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updates_rx.borrow()["engine"], "native");
        assert_eq!(updates_rx.borrow()["revision"], 3);

        drop(updates_rx);
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("forwarder should exit when its consumer closes")
            .unwrap();
    }
}

pub fn registered_chapter_id(parent_track_id: &str, chapter_id: &str) -> String {
    format!("chapter:{parent_track_id}:{chapter_id}")
}

fn valid_chapter(chapter: &Chapter, duration: Option<f64>) -> bool {
    chapter.start_seconds.is_finite()
        && chapter.end_seconds.is_finite()
        && chapter.start_seconds >= 0.0
        && chapter.end_seconds > chapter.start_seconds
        && duration.map_or(true, |length| {
            !length.is_finite() || chapter.end_seconds <= length
        })
}

fn validate_public_candidate(candidate: &Candidate) -> Result<(), ToolError> {
    if !matches!(candidate.provider.as_str(), "youtube" | "soundcloud") {
        return Err(ToolError::bad(
            "Chapter inspection supports YouTube and SoundCloud candidates",
        ));
    }
    let url =
        url::Url::parse(&candidate.url).map_err(|_| ToolError::bad("Candidate URL is invalid"))?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = if candidate.provider == "youtube" {
        [
            "youtube.com",
            "www.youtube.com",
            "m.youtube.com",
            "youtu.be",
            "music.youtube.com",
        ]
        .contains(&host.as_str())
    } else {
        [
            "soundcloud.com",
            "www.soundcloud.com",
            "m.soundcloud.com",
            "on.soundcloud.com",
            "api.soundcloud.com",
        ]
        .contains(&host.as_str())
    };
    if url.scheme() != "https" || !allowed || !url.username().is_empty() || url.password().is_some()
    {
        return Err(ToolError::bad(
            "Candidate URL must be a public HTTPS URL for its selected provider",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaybackHistoryTool {
    Search,
    Entry,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlaybackDiagnosticsPage {
    operation_id: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    #[serde(default)]
    include_details: bool,
}

fn playback_diagnostics_report(
    arguments: &Value,
    load: impl FnOnce() -> crate::playback_diagnostics::PlaybackDiagnosticsExport,
) -> Result<Value, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Playback diagnostics arguments must be an object"))?;
    if object.is_empty() {
        return Ok(json!(load()));
    }
    let page: PlaybackDiagnosticsPage = serde_json::from_value(arguments.clone())
        .map_err(|_| ToolError::bad("Invalid playback diagnostics arguments"))?;
    let limit = page.limit.unwrap_or(25);
    let offset = page.offset.unwrap_or(0);
    let operation = page.operation_id.as_deref();
    if !(1..=100).contains(&limit)
        || offset > crate::playback_diagnostics::MAX_EVENTS
        || operation.is_some_and(|id| {
            id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    {
        return Err(ToolError::bad(
            "Playback diagnostics filters are out of bounds",
        ));
    }

    let mut report = load();
    if let Some(id) = operation {
        report.events.retain(|event| {
            event.native_operation_id.as_deref() == Some(id)
                || event.native_seek_operation_id.as_deref() == Some(id)
                || event.resolution_id == id
        });
        report.native_playback.retain(|event| {
            ["operationId", "seekOperationId"]
                .iter()
                .any(|field| event.playback[*field].as_str() == Some(id))
        });
    }
    let event_total = report.events.len();
    let native_total = report.native_playback.len();
    // Offsets are counted from the newest event. Rows within a page remain
    // chronological, as in the full report.
    let range = |total: usize| {
        let end = total.saturating_sub(offset);
        end.saturating_sub(limit)..end
    };
    let mut events: Vec<_> = report.events.drain(range(event_total)).collect();
    if !page.include_details {
        for event in &mut events {
            event.details.clear();
        }
    }
    let native_playback: Vec<_> = report.native_playback.drain(range(native_total)).collect();
    let next = offset + limit;
    Ok(json!({
        "schemaVersion":report.schema_version, "status":report.status,
        "events":events, "nativePlayback":native_playback, "nativeCoverage":report.native_coverage,
        "page":{"eventTotal":event_total,"nativeTotal":native_total,"limit":limit,"offset":offset,
            "nextOffset":(next < event_total.max(native_total)).then_some(next)}
    }))
}

/// `detail` for playback control tools: omitted or `summary` is compact.
fn playback_detail_full(arguments: &Value) -> Result<bool, ToolError> {
    if arguments.is_null() {
        return Ok(false);
    }
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Playback arguments must be an object"))?;
    match (object.len(), object.get("detail").and_then(Value::as_str)) {
        (0, None) | (1, Some("summary")) => Ok(false),
        (1, Some("full")) => Ok(true),
        _ => Err(ToolError::bad("detail must be summary or full")),
    }
}

/// Small acknowledgement for pause/resume instead of the whole queue.
fn compact_playback_summary(state: &Value) -> Value {
    json!({
        "status": state["status"],
        "position": state["position"],
        "trackId": state["trackId"],
        "title": state["track"]["title"],
        "currentIndex": state["currentIndex"],
        "queueTotal": state["queueTotal"].as_u64().or_else(|| state["queue"].as_array().map(|queue| queue.len() as u64)),
        "queueUndo": state["queueUndo"],
        "detail": "summary",
    })
}

fn app_status_summary_requested(arguments: &Value) -> Result<bool, ToolError> {
    if arguments.is_null() {
        return Ok(false);
    }
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Status arguments must be an object"))?;
    match (object.len(), object.get("detail").and_then(Value::as_str)) {
        (0, None) | (1, Some("full")) => Ok(false),
        (1, Some("summary")) => Ok(true),
        _ => Err(ToolError::bad("detail must be summary or full")),
    }
}

fn compact_app_status(
    state: &Value,
    spotify: bool,
    youtube: bool,
    downloads: u64,
    analyses: u64,
) -> Value {
    let track = state["trackId"].as_str()
        .or_else(|| state["track"]["id"].as_str())
        .map(|id| json!({
            "id": crate::playback::safe_failure_identity(id),
            "title": state["track"]["title"].as_str().map(|text| crate::playback::safe_failure_text(text, 96)),
            "artist": state["track"]["artist"].as_str().map(|text| crate::playback::safe_failure_text(text, 96)),
            "position": state["position"].as_f64(),
            "duration": state["duration"].as_f64(),
        }));
    let status = state["status"]
        .as_str()
        .filter(|status| {
            matches!(
                *status,
                "idle"
                    | "resolving"
                    | "playing"
                    | "paused"
                    | "buffering"
                    | "ended"
                    | "failed"
                    | "stopped"
            )
        })
        .unwrap_or("unknown");
    json!({
        "running": true, "status":status, "currentTrack":track,
        "queueLength":state["queueTotal"].as_u64().unwrap_or(0),
        "revision":state["revision"].as_u64().map(|revision| json!(revision))
            .or_else(|| state["queueRevision"].as_u64().map(|revision| json!(revision)))
            .or_else(|| state["queueRevision"].as_str().and_then(crate::playback::safe_failure_identity).map(|revision| json!(revision))),
        "providerSignedIn":{"spotify":spotify,"youtube":youtube},
        "activeJobs":{"downloads":downloads,"analysis":analyses},
    })
}

enum PlaybackFailureSelector<'a> {
    Operation(&'a str),
    HistoryEntry(&'a str),
}

fn playback_failure_selector(arguments: &Value) -> Result<PlaybackFailureSelector<'_>, ToolError> {
    let object = arguments
        .as_object()
        .filter(|object| object.len() == 1)
        .ok_or_else(|| ToolError::bad("Provide exactly one operationId or historyEntryId"))?;
    let (key, value) = object.iter().next().unwrap();
    // Operation IDs may be `preparation:<kind>:<uuid>`; history entry IDs never contain ':'.
    let allow_colon = key == "operationId";
    let id = value
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric()
                        || matches!(byte, b'-' | b'_')
                        || (allow_colon && byte == b':')
                })
        })
        .ok_or_else(|| ToolError::bad("Invalid playback failure identifier"))?;
    match key.as_str() {
        "operationId" => Ok(PlaybackFailureSelector::Operation(id)),
        "historyEntryId" => Ok(PlaybackFailureSelector::HistoryEntry(id)),
        _ => Err(ToolError::bad(
            "Provide exactly one operationId or historyEntryId",
        )),
    }
}

fn explain_playback_failure(
    selector: PlaybackFailureSelector<'_>,
    snapshot: &Value,
    report: crate::playback_diagnostics::PlaybackDiagnosticsExport,
) -> Value {
    let recent = snapshot["diagnostics"]["recentTrackFailures"]
        .as_array()
        .into_iter()
        .flatten();
    let (operation, history_id, historical) = match selector {
        PlaybackFailureSelector::Operation(id) => (
            Some(id),
            None,
            recent.rev().find(|event| event["operationId"] == id),
        ),
        PlaybackFailureSelector::HistoryEntry(id) => {
            // Queue failure history and native diagnostics carry exact occurrence
            // IDs. A saved successful play's session ID has no such mapping.
            let row = recent.rev().find(|row| row["entryId"] == id);
            let operation = row.and_then(|row| row["operationId"].as_str()).or_else(|| {
                report
                    .native_playback
                    .iter()
                    .rev()
                    .find(|event| {
                        event.playback["entryId"] == id && event.playback["status"] == "failed"
                    })
                    .and_then(|event| event.playback["operationId"].as_str())
            });
            (operation, Some(id), row)
        }
    };
    let Some(operation) = operation else {
        return json!({"historyEntryId":history_id,"status":"evidence_unavailable",
            "suggestedAction":"Use the exact operation ID from recorded playback diagnostics."});
    };
    let snapshot_owned = ["operationId", "seekOperationId"]
        .iter()
        .any(|key| snapshot["diagnostics"][key].as_str() == Some(operation));
    let native = report
        .native_playback
        .iter()
        .rev()
        .find(|event| {
            ["operationId", "seekOperationId"]
                .iter()
                .any(|key| event.playback[key].as_str() == Some(operation))
        })
        .map(|event| &event.playback);
    let events = report
        .events
        .iter()
        .filter(|event| {
            event.native_operation_id.as_deref() == Some(operation)
                || event.native_seek_operation_id.as_deref() == Some(operation)
                || event.resolution_id == operation
        })
        .collect::<Vec<_>>();
    let end = events
        .iter()
        .rev()
        .find(|event| event.phase == "resolution_end");
    let current_failure = (snapshot_owned && snapshot["status"] == "failed").then_some(snapshot);
    let retained_failure = native.filter(|value| value["status"] == "failed");
    let raw_message = current_failure
        .and_then(|state| {
            let failure = &state["diagnostics"]["lastSourceFailure"];
            failure["terminalMessage"]
                .as_str()
                .or_else(|| failure["reason"].as_str())
                .or_else(|| state["playerMessage"].as_str())
        })
        .or_else(|| historical.and_then(|row| row["reason"].as_str()));
    let terminal = current_failure
        .and_then(|state| state["failure"]["category"].as_str())
        .or_else(|| {
            retained_failure.and_then(|state| state["lastSourceFailure"]["category"].as_str())
        })
        .or_else(|| {
            end.filter(|event| event.details.get("ok").and_then(Value::as_bool) == Some(false))
                .and_then(|event| event.details.get("category"))
                .and_then(Value::as_str)
        });
    let category = terminal
        .and_then(|value| {
            serde_json::from_value::<crate::playback_failure::FailureCategory>(json!(value)).ok()
        })
        .or_else(|| raw_message.map(|reason| crate::playback_failure::classify(reason).category));
    let attempts = events.iter().flat_map(|event| {
        let rows = if event.phase == "candidate_gate_evidence_rows" {
            event.details.get("rows").and_then(Value::as_array).map(|rows| rows.iter().map(|row| {
                json!({"stage":"search_gate","provider":event.provider,"elapsedMs":event.elapsed_ms,
                    "sourcePageUrl":row["sourcePageUrl"],"accepted":row["accepted"],"gate":row["gate"],
                    "action":row["sharedAction"],"reasons":row["sharedReasons"]})
            }).collect::<Vec<_>>()).unwrap_or_default()
        } else if matches!(event.phase.as_str(), "extract_and_validate_start" | "extract_and_validate_end" | "full_identity_check" | "resolved_recording_assessment" | "provider_attempt") {
            vec![json!({"stage":event.phase,"provider":event.provider,"elapsedMs":event.elapsed_ms,
                "sourcePageUrl":event.details.get("sourcePageUrl"),"sourceFingerprint":event.details.get("sourceFingerprint"),
                "ok":event.details.get("ok"),"category":event.details.get("category"),
                "attemptPhase":event.details.get("attemptPhase"),"action":event.details.get("sharedAction"),
                "reasons":event.details.get("sharedReasons"),"reason":event.details.get("reason"),"proofKind":event.details.get("proofKind")})]
        } else { Vec::new() };
        rows
    }).collect::<Vec<_>>();
    let truncated = attempts.len() > 100;
    let budget = native
        .and_then(|value| value["startupBudgetMs"].as_u64())
        .or_else(|| {
            snapshot_owned
                .then(|| snapshot["diagnostics"]["startupTimeoutSeconds"].as_u64())
                .flatten()
                .and_then(|seconds| seconds.checked_mul(1000))
        });
    let elapsed = native
        .and_then(|value| value["requestElapsedMs"].as_u64())
        .or_else(|| end.map(|event| event.elapsed_ms))
        .or_else(|| events.last().map(|event| event.elapsed_ms));
    let (message, action) = playback_failure_guidance(category);
    json!({"operationId":operation,"historyEntryId":history_id,
        "status":if category.is_some() {"failed"} else if end.and_then(|event| event.details.get("ok")).and_then(Value::as_bool) == Some(true) {"resolved"} else {"evidence_unavailable"},
        "terminalReasonCode":category,"message":raw_message.map(|reason| crate::playback::safe_failure_text(reason, 250)).or(message.map(str::to_owned)),
        "elapsedMs":elapsed,"budgetMs":budget,"suggestedAction":action,
        "candidatesTried":attempts.into_iter().rev().take(100).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>(),
        "candidateEvidenceTruncated":truncated})
}

fn playback_failure_guidance(
    category: Option<crate::playback_failure::FailureCategory>,
) -> (Option<&'static str>, &'static str) {
    use crate::playback_failure::FailureCategory::*;
    let (message, action) = match category {
        Some(Timeout) => (
            "Playback exceeded its time budget.",
            "Retry or choose another source.",
        ),
        Some(RecordingIdentityMismatch | NoMatch) => (
            "No matching recording was verified.",
            "Choose a source for the requested recording and version.",
        ),
        Some(SourcePrivate | SourceAccess) => (
            "The source denied access.",
            "Check the provider sign-in or choose another source.",
        ),
        Some(SourceDeleted | SourceUnavailable | UnsupportedAudio) => (
            "The source could not supply playable audio.",
            "Choose another source.",
        ),
        Some(Network | RateLimited) => (
            "The provider request failed.",
            "Check the connection and retry.",
        ),
        Some(Storage) => (
            "A local storage operation failed.",
            "Check the file, free space and permissions.",
        ),
        Some(Output) => (
            "The audio output could not start or continue.",
            "Check the selected audio output and retry.",
        ),
        Some(Parser) => (
            "The audio helper could not read the source.",
            "Check the installed playback helper.",
        ),
        Some(Cancelled) => (
            "Playback was cancelled.",
            "Start playback again if intended.",
        ),
        Some(Unknown) => (
            "Playback failed without a classified reason.",
            "Inspect the recorded diagnostic details.",
        ),
        None => {
            return (
                None,
                "Use a recorded failed operation ID for a terminal explanation.",
            )
        }
    };
    (Some(message), action)
}

#[derive(Debug, serde::Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum WaitCondition {
    PlaybackState { state: WaitPlaybackState },
    OperationTerminal { operation_id: Uuid },
    DownloadJob { job_id: Uuid },
    AnalysisIdle {},
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum WaitPlaybackState {
    Playing,
    Paused,
    Stopped,
}

impl WaitPlaybackState {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WaitRequest {
    condition: WaitCondition,
    timeout_ms: u64,
}

fn observed_wait_playback_state(snapshot: &Value) -> &str {
    match snapshot["status"].as_str() {
        Some("idle")
            if snapshot["playerMessage"].as_str().is_some_and(|message| {
                message
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case("stopped")
            }) =>
        {
            "stopped"
        }
        Some(
            "idle" | "resolving" | "playing" | "paused" | "stopped" | "buffering" | "ended"
            | "failed",
        ) => snapshot["status"].as_str().unwrap(),
        _ => "unknown",
    }
}

fn parse_wait_request(arguments: Value) -> Result<WaitRequest, ToolError> {
    let request: WaitRequest = serde_json::from_value(arguments)
        .map_err(|_| ToolError::bad("Invalid wait condition or timeoutMs"))?;
    if request.timeout_ms > 60_000 {
        return Err(ToolError::bad("timeoutMs must be at most 60000"));
    }
    Ok(request)
}

async fn wait_for_observation(
    timeout_ms: u64,
    mut observe: impl FnMut() -> Result<(Value, bool), ToolError>,
) -> Result<Value, ToolError> {
    let started = tokio::time::Instant::now();
    let deadline = started + std::time::Duration::from_millis(timeout_ms);
    loop {
        let (state, matched) = observe()?;
        let now = tokio::time::Instant::now();
        if matched || now >= deadline {
            return Ok(json!({"matched":matched,"timedOut":!matched,"state":state,
                "elapsedMs":now.duration_since(started).as_millis() as u64}));
        }
        tokio::time::sleep_until(deadline.min(now + std::time::Duration::from_millis(250))).await;
    }
}

fn require_no_arguments(arguments: &Value, tool_name: &str) -> Result<(), ToolError> {
    if arguments
        .as_object()
        .is_some_and(|object| object.is_empty())
    {
        Ok(())
    } else {
        Err(ToolError::bad(format!("{tool_name} takes no arguments")))
    }
}

fn parse_identification_capture_id(
    arguments: &Value,
    required: bool,
) -> Result<Option<String>, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("Audio identification arguments must be an object"))?;
    if object.keys().any(|key| key != "captureId") {
        return Err(ToolError::bad(
            "Audio identification accepts only a captureId UUID",
        ));
    }
    let Some(value) = object.get("captureId") else {
        return if required {
            Err(ToolError::bad(
                "captureId is required to cancel audio identification",
            ))
        } else {
            Ok(None)
        };
    };
    let value = value
        .as_str()
        .filter(|value| value.len() == 36)
        .ok_or_else(|| ToolError::bad("captureId must be a canonical UUID"))?;
    let parsed =
        Uuid::parse_str(value).map_err(|_| ToolError::bad("captureId must be a canonical UUID"))?;
    if parsed.to_string() != value.to_ascii_lowercase() {
        return Err(ToolError::bad("captureId must be a canonical UUID"));
    }
    Ok(Some(parsed.to_string()))
}

fn cancel_identification_registries(
    capture_id: &str,
    cancel_native: impl FnOnce(&str) -> bool,
    cancel_webview: impl FnOnce(&str) -> bool,
) -> bool {
    // Evaluate both even when the native registry accepts a pre-cancel.
    let native_cancelled = cancel_native(capture_id);
    let webview_cancelled = cancel_webview(capture_id);
    native_cancelled || webview_cancelled
}

const MAX_UNSAVED_REMOTE_PLAYBACK_TRACKS: usize = 50;

/// Exact Spotify lookups for unsaved playback tracks keep the shared
/// `RATE_LIMITED` code so callers can back off instead of retrying.
fn remote_track_lookup_error(id: &str, error: &str) -> ToolError {
    match error.strip_prefix("RATE_LIMITED:") {
        Some(message) => ToolError {
            code: "RATE_LIMITED",
            message: format!("{}: {id}", message.trim()),
        },
        None => ToolError::failed(format!("Spotify track lookup failed for {id}: {error}")),
    }
}

fn public_duration_repair_error(error: &str) -> ToolError {
    if error.starts_with("RATE_LIMITED:") {
        ToolError {
            code: "RATE_LIMITED",
            message: "Spotify public duration repair is cooling down; retry later".into(),
        }
    } else if error.to_ascii_lowercase().contains("already running") {
        ToolError {
            code: "BUSY",
            message: "A Spotify duration repair is already running".into(),
        }
    } else if error.to_ascii_lowercase().contains("cancelled") {
        ToolError {
            code: "CANCELLED",
            message: "Spotify public duration repair was cancelled".into(),
        }
    } else {
        ToolError {
            code: "OPERATION_FAILED",
            message: "Public Spotify duration repair failed; check status before retrying".into(),
        }
    }
}

fn acquisition_preferences(settings: &Settings) -> Value {
    json!({
        "liveBpmEnabled": settings.live_bpm_enabled,
        "downloadLayout": settings.download_layout,
    })
}

fn dry_run_requested(arguments: &Value) -> Result<bool, ToolError> {
    arguments.get("dryRun").map_or(Ok(false), |value| {
        value
            .as_bool()
            .ok_or_else(|| ToolError::bad("dryRun must be a boolean"))
    })
}

fn planned_change(operation: &str, plan: Value) -> Value {
    json!({"dryRun":true,"operation":operation,"planned":plan})
}

fn playlist_dry_run_additions(
    store: &Store,
    playlist_id: &str,
    tracks: &[Track],
    copy_snapshot: Option<&[Track]>,
) -> Result<Vec<String>, String> {
    let requested: Vec<_> = tracks.iter().map(|track| track.id.as_str()).collect();
    let base: Vec<_> = copy_snapshot
        .unwrap_or_default()
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    let membership = copy_snapshot.is_none().then_some(playlist_id);
    store.with_backup_connection(|conn| {
        let mut statement = conn.prepare(
            "WITH snapshot(recording_id) AS MATERIALIZED (
                SELECT COALESCE(l.recording_id,json_each.value) FROM json_each(?3)
                LEFT JOIN catalog_listings l ON l.id=json_each.value
             )
             SELECT l.id,l.recording_id,
               EXISTS(SELECT 1 FROM collection_members m WHERE m.collection_id=?2 AND m.recording_id=l.recording_id)
               OR EXISTS(SELECT 1 FROM snapshot WHERE snapshot.recording_id=l.recording_id)
             FROM json_each(?1) requested JOIN catalog_listings l ON l.id=requested.value
             ORDER BY requested.key",
        ).map_err(|error| error.to_string())?;
        let rows = statement.query_map(
            rusqlite::params![json!(requested).to_string(), membership, json!(base).to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)),
        ).map_err(|error| error.to_string())?;
        let mut additions = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            let (listing, recording, already_present) = row.map_err(|error| error.to_string())?;
            if !already_present && seen.insert(recording) {
                additions.push(listing);
            }
        }
        Ok(additions)
    })
}

fn update_acquisition_preferences(
    store: &Store,
    live_bpm_enabled: Option<bool>,
    download_layout: Option<DownloadLayout>,
) -> Result<Value, String> {
    // Always load a fresh complete settings value before changing these narrow
    // fields so secrets, paths, and unrelated user preferences stay intact.
    let mut settings = store.settings().map_err(|error| error.to_string())?;
    if let Some(enabled) = live_bpm_enabled {
        settings.live_bpm_enabled = enabled;
    }
    if let Some(layout) = download_layout {
        settings.download_layout = layout;
    }
    store
        .save_settings(&settings)
        .map_err(|error| error.to_string())?;
    Ok(acquisition_preferences(&settings))
}

fn playback_history_tool(name: &str) -> Option<PlaybackHistoryTool> {
    match name {
        "search_playback_history" | "list_playback_history" => Some(PlaybackHistoryTool::Search),
        "get_playback_history_entry" => Some(PlaybackHistoryTool::Entry),
        _ => None,
    }
}

fn webview_stereo_diagnostic_environment_enabled() -> bool {
    std::env::var(WEBVIEW_STEREO_DIAGNOSTIC_ENV).is_ok_and(|value| value == "1")
        && std::env::var("PULSE_SERVER")
            .is_ok_and(|value| value == PRIVATE_QUALIFICATION_PULSE_SERVER)
        && std::env::var("PULSE_SINK").is_ok_and(|value| {
            matches!(
                value.as_str(),
                "burrata_album_runtime19" | "burrata_private_qualification"
            )
        })
}

#[cfg(test)]
#[test]
fn stereo_diagnostic_sanitizer_bounds_pcm_and_drops_incomplete_samples() {
    let complete = json!({
        "status":"complete","sampleRate":8000,"channels":2,"frames":2,
        "sourceGeneration":3,"firstFrame":4096,"firstContextTime":0.512,
        "mediaTimeAtStart":4.0,"mediaTimeAtEnd":4.00025,"gainLinear":0.62,
        "userVolumeLinear":0.36,"samplesFloat32LeBase64":"AAAAAAAAAAAAAAAAAAAAAA==",
        "sourceUrl":"https://private.example/token"
    });
    let safe = sanitize_webview_stereo_diagnostic(&complete).unwrap();
    assert_eq!(safe["sampleFormat"], "f32le-interleaved-lr");
    assert!(safe.get("sourceUrl").is_none());
    let mut oversized = complete.clone();
    oversized["frames"] = json!(16_001);
    assert!(sanitize_webview_stereo_diagnostic(&oversized).is_err());
    let mut non_finite = complete.clone();
    non_finite["samplesFloat32LeBase64"] = json!("AACAfwAAAAAAAAAAAAAAAA==");
    assert!(sanitize_webview_stereo_diagnostic(&non_finite).is_err());
    let incomplete = json!({"status":"unavailable","sampleRate":0,"channels":2,"frames":0,"sourceGeneration":3,"reason":"raw reason is not exposed"});
    let incomplete_safe = sanitize_webview_stereo_diagnostic(&incomplete).unwrap();
    assert_eq!(incomplete_safe["status"], "unavailable");
    assert!(incomplete_safe.get("reason").is_none());
    assert!(sanitize_webview_stereo_diagnostic(&json!({"status":"gap","sampleRate":0,"channels":2,"frames":1,"sourceGeneration":3,"samplesFloat32LeBase64":"AAAAAAAAAAA="})).is_err());
}

#[cfg(test)]
#[test]
fn retired_browser_audio_tools_are_not_exposed() {
    for name in ["inspect_webview_media", "capture_webview_stereo_diagnostic"] {
        assert!(tool_definitions().iter().all(|tool| tool["name"] != name));
        assert_eq!(tool_scope(name), None);
    }
}

fn webview_stereo_diagnostic_fixture_profile(data_dir: &std::path::Path) -> bool {
    let Some(profile) = data_dir.parent() else {
        return false;
    };
    if !matches!(std::fs::read(profile.join(".burrata-qualification-profile")), Ok(marker) if marker == b"synthetic fixture only\n")
    {
        return false;
    }
    let Ok(inventory_bytes) = std::fs::read(profile.join("qualification-inventory.json")) else {
        return false;
    };
    let Ok(inventory) = serde_json::from_slice::<Value>(&inventory_bytes) else {
        return false;
    };
    inventory["syntheticOnly"] == true
        && inventory["externalAudioUsed"] == false
        && inventory["settings"]["credentialsIncluded"] == false
        && inventory["audioFixtureGainsDb"] == json!([0.0, -12.0])
        && inventory["tracks"].as_array().is_some_and(|tracks| {
            tracks.len() == 2
                && tracks.iter().all(|track| {
                    track["title"]
                        .as_str()
                        .is_some_and(|title| title.starts_with("Synthetic "))
                        && track["id"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("local:") && id.len() <= 128)
                        && track["sha256"].as_str().is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                })
        })
}

#[cfg(test)]
#[test]
fn stereo_diagnostic_fixture_gate_matches_the_qualification_inventory_schema() {
    let root = std::env::temp_dir().join(format!("burrata-stereo-gate-{}", Uuid::new_v4()));
    let profile = root.join("profile");
    let data = profile.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        profile.join(".burrata-qualification-profile"),
        b"synthetic fixture only\n",
    )
    .unwrap();
    let inventory = json!({
        "syntheticOnly":true,"externalAudioUsed":false,
        "settings":{"credentialsIncluded":false},"audioFixtureGainsDb":[0.0,-12.0],
        "tracks":[
            {"id":"local:first","title":"Synthetic First","sha256":"a".repeat(64)},
            {"id":"local:second","title":"Synthetic Second","sha256":"b".repeat(64)}
        ]
    });
    std::fs::write(
        profile.join("qualification-inventory.json"),
        serde_json::to_vec(&inventory).unwrap(),
    )
    .unwrap();
    assert!(webview_stereo_diagnostic_fixture_profile(&data));
    assert!(webview_stereo_diagnostic_fixture_track(
        &data,
        "local:first"
    ));
    assert!(!webview_stereo_diagnostic_fixture_track(
        &data,
        "local:foreign"
    ));
    assert!(!webview_stereo_diagnostic_fixture_profile(
        &root.join("unrelated/data")
    ));

    let mut credentials = inventory.clone();
    credentials["settings"]["credentialsIncluded"] = json!(true);
    std::fs::write(
        profile.join("qualification-inventory.json"),
        serde_json::to_vec(&credentials).unwrap(),
    )
    .unwrap();
    assert!(!webview_stereo_diagnostic_fixture_profile(&data));
    credentials["settings"]
        .as_object_mut()
        .unwrap()
        .remove("credentialsIncluded");
    std::fs::write(
        profile.join("qualification-inventory.json"),
        serde_json::to_vec(&credentials).unwrap(),
    )
    .unwrap();
    assert!(!webview_stereo_diagnostic_fixture_profile(&data));
    std::fs::write(
        profile.join(".burrata-qualification-profile"),
        b"wrong marker\n",
    )
    .unwrap();
    std::fs::write(
        profile.join("qualification-inventory.json"),
        serde_json::to_vec(&inventory).unwrap(),
    )
    .unwrap();
    assert!(!webview_stereo_diagnostic_fixture_profile(&data));
    std::fs::remove_dir_all(root).unwrap();
}

fn webview_stereo_diagnostic_fixture_track(data_dir: &std::path::Path, track_id: &str) -> bool {
    let Some(profile) = data_dir.parent() else {
        return false;
    };
    let Ok(inventory_bytes) = std::fs::read(profile.join("qualification-inventory.json")) else {
        return false;
    };
    let Ok(inventory) = serde_json::from_slice::<Value>(&inventory_bytes) else {
        return false;
    };
    inventory["tracks"]
        .as_array()
        .is_some_and(|tracks| tracks.iter().any(|track| track["id"] == track_id))
}

fn diagnostic_finite_number(
    value: &Value,
    key: &str,
    minimum: f64,
    maximum: f64,
) -> Result<f64, String> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= minimum && *number <= maximum)
        .ok_or_else(|| format!("Invalid stereo diagnostic {key}"))
}

fn sanitize_webview_stereo_diagnostic(raw: &Value) -> Result<Value, String> {
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| matches!(*status, "complete" | "gap" | "cancelled" | "unavailable"))
        .ok_or("Invalid stereo diagnostic status")?;
    let sample_rate = raw
        .get("sampleRate")
        .and_then(Value::as_u64)
        .filter(|rate| (0..=192_000).contains(rate) && (*rate == 0 || *rate >= 8_000))
        .ok_or("Invalid stereo diagnostic sample rate")?;
    let channels = raw
        .get("channels")
        .and_then(Value::as_u64)
        .filter(|channels| *channels == 2)
        .ok_or("Invalid stereo diagnostic channel count")?;
    let source_generation = raw
        .get("sourceGeneration")
        .and_then(Value::as_u64)
        .ok_or("Invalid stereo diagnostic source generation")?;
    let frames = raw
        .get("frames")
        .and_then(Value::as_u64)
        .ok_or("Invalid stereo diagnostic frame count")?;
    let max_frames = sample_rate.saturating_mul(WEBVIEW_STEREO_DIAGNOSTIC_MAX_SECONDS);
    if status == "complete" {
        if sample_rate == 0 {
            return Err("Complete stereo capture has no sample rate".into());
        }
        let first_context_time =
            diagnostic_finite_number(raw, "firstContextTime", 0.0, 1_000_000_000.0)?;
        let media_time_start =
            diagnostic_finite_number(raw, "mediaTimeAtStart", 0.0, 1_000_000_000.0)?;
        let media_time_end =
            diagnostic_finite_number(raw, "mediaTimeAtEnd", media_time_start, 1_000_000_000.0)?;
        let gain_linear = diagnostic_finite_number(raw, "gainLinear", 0.0, 2.0)?;
        let user_volume_linear = diagnostic_finite_number(raw, "userVolumeLinear", 0.0, 1.0)?;
        let first_frame = raw
            .get("firstFrame")
            .and_then(Value::as_u64)
            .ok_or("Invalid stereo diagnostic frame position")?;
        if frames == 0 || frames > max_frames {
            return Err("Stereo diagnostic frame count exceeded its bound".into());
        }
        let encoded = raw
            .get("samplesFloat32LeBase64")
            .and_then(Value::as_str)
            .filter(|encoded| encoded.len() <= 4_200_000)
            .ok_or("Missing or oversized stereo diagnostic samples")?;
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| "Invalid stereo diagnostic sample encoding")?;
        let expected_bytes = usize::try_from(frames)
            .map_err(|_| "Stereo sample count is too large")?
            .checked_mul(2 * std::mem::size_of::<f32>())
            .ok_or("Stereo sample byte count overflowed")?;
        if bytes.len() != expected_bytes {
            return Err("Stereo diagnostic sample length did not match its frame count".into());
        }
        for chunk in bytes.chunks_exact(4) {
            let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            if !value.is_finite() || !(-2.0..=2.0).contains(&value) {
                return Err("Stereo diagnostic samples contain an invalid PCM value".into());
            }
        }
        Ok(json!({
            "status":status,"sampleRate":sample_rate,"channels":channels,"frames":frames,
            "sourceGeneration":source_generation,"firstFrame":first_frame,"firstContextTime":first_context_time,
            "mediaTimeAtStart":media_time_start,"mediaTimeAtEnd":media_time_end,
            "gainLinear":gain_linear,"userVolumeLinear":user_volume_linear,
            "sampleFormat":"f32le-interleaved-lr","samplesBase64":encoded
        }))
    } else {
        if frames != 0 || raw.get("samplesFloat32LeBase64").is_some() {
            return Err("Incomplete stereo diagnostic unexpectedly contains sample data".into());
        }
        Ok(
            json!({"status":status,"sampleRate":sample_rate,"channels":channels,"frames":0,"sourceGeneration":source_generation}),
        )
    }
}

fn tool_scope(name: &str) -> Option<&'static str> {
    Some(match name {
        "list_browser_imports" => "read",
        "preview_collection_import"
        | "preview_browser_snapshot"
        | "request_browser_import"
        | "retry_import_failures"
        | "enrich_import_track"
        | "set_import_playback_mode" => "control",
        "apply_collection_import" => "manage",
        "get_automation_audit"
        | "get_changes"
        | "search_library"
        | "list_tracks_page"
        | "query_tracks"
        | "get_track"
        | "resolve_any"
        | "library_stats"
        | "list_playlists"
        | "get_playlist"
        | "search_tracks"
        | "search_artists"
        | "get_artist_discography"
        | "get_release_editions"
        | "get_release_tracks"
        | "get_artist_tracks"
        | "get_artist_collaborations"
        | "preview_artist_links"
        | "get_artist_profile"
        | "get_song_radio"
        | "list_radio_stations"
        | "get_radio_playlist_option"
        | "list_radio_playlist_targets"
        | "search_radio_stations"
        | "get_station_details"
        | "get_app_status"
        | "wait_for"
        | "get_capabilities"
        | "get_managed_provider_session_status"
        | "discover_music"
        | "poll_music_search"
        | "inspect_source_chapters"
        | "get_autotag_status"
        | "search_audio_sources"
        | "inspect_audio_source"
        | "assess_download_source"
        | "get_playback_diagnostics_status"
        | "get_playback_diagnostics_report"
        | "explain_playback_failure"
        | "list_recent_failures"
        | "get_acquisition_preferences"
        | "get_youtube_support_status"
        | "check_youtube_support_update"
        | "list_library_entities"
        | "browse_soulseek_directory"
        | "download_jobs"
        | "analysis_status"
        | "search_playback_history"
        | "list_playback_history"
        | "get_playback_history_entry"
        | "list_remote_playlists"
        | "get_remote_playlist"
        | "inspect_spotify_artist_page"
        | "inspect_spotify_profile_page"
        | "inspect_youtube_library_page"
        | "inspect_youtube_playlist_page"
        | "browse_youtube_channel_videos"
        | "get_remote_track"
        | "prepare_spotify_recording_crosswalk"
        | "prepare_playback_catalog_identity"
        | "prepare_bandcamp_playback_source"
        | "browse_remote_artist_tracks"
        | "get_remote_artist"
        | "get_remote_album_tracks"
        | "public_spotify_duration_repair_running"
        | "search_remote_playlist_writeback_candidates"
        | "get_playlist_sync_preview"
        | "list_track_files"
        | "get_remote_playlist_import_job"
        | "playback_state"
        | "capture_main_ui"
        | "inspect_playback_layout"
        | "inspect_native_output"
        | "get_live_bpm"
        | "get_slskd_search"
        | "start_slskd_search"
        | "cancel_slskd_search"
        | "inspect_search_ui"
        | "inspect_search_cards"
        | "get_catalog_release_download_status"
        | "get_local_playlist_download_status" => "read",
        "play_tracks"
        | "play_tracks_queued"
        | "get_playback_operation"
        | "cancel_playback_operation"
        | "identify_playing_track"
        | "cancel_playing_track_identification"
        | "search_ui"
        | "set_search_continuation"
        | "play_search_result"
        | "open_search_card"
        | "interact_queue_ui"
        | "set_player_panel"
        | "navigate_ui"
        | "resize_app_window"
        | "repair_spotify_durations_public"
        | "cancel_public_spotify_duration_repair"
        | "start_managed_provider_login"
        | "confirm_managed_provider_account"
        | "return_youtube_login_to_music"
        | "start_managed_provider_background"
        | "stop_managed_provider_session"
        | "pause_playback"
        | "resume_playback"
        | "queue_tracks"
        | "restore_queue"
        | "snapshot_queue"
        | "restore_queue_snapshot"
        | "seek_playback"
        | "set_volume"
        | "create_playlist"
        | "add_tracks_to_playlist" => "control",
        "create_verification_playlist" | "preview_verification_playlist_intent" => "control",
        "apply_verification_playlist_intent" => "manage",
        "set_preferred_track_file" => "control",
        "choose_play_anyway_source"
        | "clear_user_chosen_playback_source"
        | "set_playlist_enrichment_enabled" => "manage",
        "get_playlist_enrichment_status" => "read",
        "play_chapter" => "control",
        "play_radio_station" => "control",
        "add_radio_station"
        | "add_custom_radio_station"
        | "edit_radio_station_url"
        | "set_radio_playlist_option"
        | "remove_radio_station"
        | "rename_radio_station" => "control",
        "download_candidate"
        | "download_loaded_catalog_release_album"
        | "download_loaded_local_playlist"
        | "retry_download"
        | "set_playback_diagnostics_enabled"
        | "set_live_bpm_enabled"
        | "update_youtube_support"
        | "create_track_bookmark"
        | "set_download_layout"
        | "clear_playback_diagnostics"
        | "cancel_download"
        | "analyze_library"
        | "retry_autotag"
        | "repair_download_source_tags"
        | "review_autotag_candidate"
        | "apply_autotag_review"
        | "export_mixxx_playlist" => "manage",
        "import_remote_playlists" | "refresh_remote_playlist" | "cancel_remote_playlist_import" => {
            "control"
        }
        "apply_playlist_sync_preview" => "manage",
        _ => return None,
    })
}
fn queue_mode(arguments: &Value) -> Result<Option<String>, ToolError> {
    arguments
        .get("mode")
        .map(|value| {
            value
                .as_str()
                .filter(|mode| matches!(*mode, "append" | "replace" | "next"))
                .map(str::to_owned)
                .ok_or_else(|| ToolError::bad("mode must be append, replace, or next"))
        })
        .transpose()
}
/// Tracks an automation client queues are the user's own additions ("Next
/// up") unless the caller says they continue the current context.
fn queue_origin(arguments: &Value) -> Result<&'static str, ToolError> {
    match arguments.get("origin") {
        None => Ok("userQueued"),
        Some(value) => match value.as_str() {
            Some("userQueued") => Ok("userQueued"),
            Some("context") => Ok("context"),
            _ => Err(ToolError::bad("origin must be userQueued or context")),
        },
    }
}
fn queue_snapshot_id(arguments: &Value) -> Result<String, ToolError> {
    arguments
        .get("snapshotId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 64
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            ToolError::bad("snapshotId must be the snapshotId returned by snapshot_queue")
        })
}
fn queue_undo_token(arguments: &Value) -> Result<String, ToolError> {
    arguments
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| {
            !token.is_empty()
                && token.len() <= 64
                && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(str::to_owned)
        .ok_or_else(|| ToolError::bad("token must be the queueUndo.token from playback_state"))
}
// These read-only tools reuse service-owned, account/track-bound review tokens.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackCandidateRequest {
    binding_id: String,
    local_track_id: String,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackReviewedMatch {
    local_track_id: String,
    candidate_token: String,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackPreviewRequest {
    binding_id: String,
    #[serde(default)]
    reviewed_matches: Option<Vec<WritebackReviewedMatch>>,
}
fn valid_writeback_id(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}
fn parse_writeback_candidates(a: &Value) -> Result<WritebackCandidateRequest, ToolError> {
    let request: WritebackCandidateRequest = serde_json::from_value(a.clone())
        .map_err(|_| ToolError::bad("Invalid playlist candidate-search arguments"))?;
    if !valid_writeback_id(&request.binding_id, 256)
        || !valid_writeback_id(&request.local_track_id, 300)
    {
        return Err(ToolError::bad("Invalid playlist candidate-search identity"));
    }
    Ok(request)
}
fn parse_writeback_preview(a: &Value) -> Result<WritebackPreviewRequest, ToolError> {
    if a.get("reviewedMatches").is_some_and(Value::is_null) {
        return Err(ToolError::bad(
            "reviewedMatches must be an array when provided",
        ));
    }
    let request: WritebackPreviewRequest = serde_json::from_value(a.clone())
        .map_err(|_| ToolError::bad("Invalid playlist preview arguments"))?;
    if !valid_writeback_id(&request.binding_id, 256) {
        return Err(ToolError::bad("Invalid playlist binding identity"));
    }
    if let Some(matches) = &request.reviewed_matches {
        // Service retains at most 1000 review tokens; no URI/raw candidate can be supplied.
        if matches.len() > 1000 {
            return Err(ToolError::bad("Too many reviewed matches"));
        }
        let mut tracks = std::collections::HashSet::new();
        let mut tokens = std::collections::HashSet::new();
        for entry in matches {
            if !valid_writeback_id(&entry.local_track_id, 300)
                || entry.candidate_token.len() != 36
                || Uuid::parse_str(&entry.candidate_token).is_err()
                || !tracks.insert(&entry.local_track_id)
                || !tokens.insert(&entry.candidate_token)
            {
                return Err(ToolError::bad("Invalid or duplicate reviewed match"));
            }
        }
    }
    Ok(request)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerificationIntentApproval {
    provider: String,
    #[serde(default)]
    intent_id: Option<String>,
    #[serde(default)]
    review_token: Option<String>,
    #[serde(default)]
    contract_hash: Option<String>,
}
fn parse_verification_intent_approval(
    a: &Value,
    apply: bool,
) -> Result<VerificationIntentApproval, ToolError> {
    let r: VerificationIntentApproval = serde_json::from_value(a.clone())
        .map_err(|_| ToolError::bad("Invalid verification intent arguments"))?;
    if !matches!(r.provider.as_str(), "spotify" | "youtube") {
        return Err(ToolError::bad("Choose Spotify or YouTube"));
    }
    let hash = |v: Option<&str>| {
        v.is_some_and(|v| {
            v.len() == 64
                && v.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    };
    if apply {
        if !r.intent_id.as_deref().is_some_and(|id| {
            Uuid::parse_str(id)
                .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
        }) || !hash(r.review_token.as_deref())
            || !hash(r.contract_hash.as_deref())
        {
            return Err(ToolError::bad(
                "Approval requires exact intent ID, token and contract hash",
            ));
        }
    } else if a.as_object().is_none_or(|o| o.len() != 1) {
        return Err(ToolError::bad("Preview accepts only provider"));
    }
    Ok(r)
}

fn str_arg(a: &Value, k: &str, max: usize) -> Result<String, ToolError> {
    let s = a
        .get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::bad(format!("{k} is required")))?
        .trim();
    if s.is_empty() || s.chars().count() > max {
        return Err(ToolError::bad(format!(
            "{k} must contain 1–{max} characters"
        )));
    }
    Ok(s.to_owned())
}
fn optional_u32_arg(a: &Value, k: &str) -> Result<Option<u32>, ToolError> {
    a.get(k)
        .map(|value| {
            value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .ok_or_else(|| ToolError::bad(format!("{k} must be a non-negative 32-bit integer")))
        })
        .transpose()
}
fn optional_str_arg(a: &Value, k: &str, max: usize) -> Result<Option<String>, ToolError> {
    let Some(value) = a.get(k) else {
        return Ok(None);
    };
    let value = value
        .as_str()
        .ok_or_else(|| ToolError::bad(format!("{k} must be text")))?
        .trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max {
        return Err(ToolError::bad(format!(
            "{k} must be at most {max} characters"
        )));
    }
    Ok(Some(value.to_owned()))
}
fn radio_station_track(station: &crate::radio::RadioStation) -> Track {
    let is_radio_paradise = station.provider.as_deref() == Some("radio_paradise");
    Track {
        id: format!("radio:{}", station.id),
        provider: "radio".into(),
        provider_id: station.id.clone(),
        source_url: station
            .homepage_url
            .clone()
            .unwrap_or_else(|| station.source_url.clone()),
        artist: if is_radio_paradise {
            "Radio Paradise".into()
        } else {
            "Internet Radio".into()
        },
        title: station.name.clone(),
        genre: station.tags.clone(),
        artwork_url: station.favicon_url.clone(),
        provenance: json!({
            "sourceKind":"radio",
            "stationId":station.id,
            "stationName":station.name,
            "stationSourceUrl":station.source_url,
            "radioStreamUrl":station.stream_url,
            "radioProvider":station.provider,
            "country":station.country,
            "tags":station.tags,
            "homepageUrl":station.homepage_url,
            "codec":station.codec,
            "bitrateKbps":station.bitrate_kbps
        }),
        ..Track::default()
    }
}
pub(super) async fn search_artist_payload(
    artists: &crate::artists::ArtistService,
    connections: Arc<crate::connections::ConnectionManager>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let query = str_arg(arguments, "query", 120)?;
    let page = usize_arg(arguments, "page", 200)?.map(|page| page as u32);
    let credentials = crate::artist_credentials(connections)
        .await
        .map_err(ToolError::failed)?;
    let found = crate::search_artist_request(artists, &credentials, &query, page, None)
        .await
        .map_err(ToolError::failed)?;
    Ok(json!(found))
}

fn artist_arg(a: &Value) -> Result<ArtistRef, ToolError> {
    let value = a
        .get("artist")
        .cloned()
        .ok_or_else(|| ToolError::bad("artist is required"))?;
    let artist: ArtistRef =
        serde_json::from_value(value).map_err(|e| ToolError::bad(e.to_string()))?;
    if !matches!(
        artist.provider.as_str(),
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp"
    ) || artist.id.is_empty()
        || artist.id.len() > 128
        || (artist.provider == "bandcamp"
            && crate::bandcamp_artist_http::native_artist_origin(&artist.id).is_none())
    {
        return Err(ToolError::bad(
            "artist must contain a supported provider and ID",
        ));
    }
    Ok(artist)
}
fn release_arg(a: &Value) -> Result<ArtistReleaseRef, ToolError> {
    let value = a
        .get("release")
        .cloned()
        .ok_or_else(|| ToolError::bad("release is required"))?;
    let release: ArtistReleaseRef =
        serde_json::from_value(value).map_err(|e| ToolError::bad(e.to_string()))?;
    if !matches!(
        release.release.provider.as_str(),
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp"
    ) || release.release.id.is_empty()
        || release.release.id.len() > 128
        || release.title.trim().is_empty()
        || release.title.chars().count() > 500
    {
        return Err(ToolError::bad(
            "release must contain a supported provider, ID, and title",
        ));
    }
    Ok(release)
}
fn artist_ref_schema() -> Value {
    json!({
        "type":"object",
        "properties":{
            "provider":{"type":"string","enum":["musicbrainz","discogs","youtube-music","bandcamp"]},
            "id":{"type":"string"}
        },
        "required":["provider","id"],
        "additionalProperties":false
    })
}
fn release_ref_schema() -> Value {
    json!({
        "type":"object",
        "properties":{
            "release":artist_ref_schema(),
            "title":{"type":"string"},
            "year":{"type":["integer","null"]},
            "releaseDate":{"type":["string","null"]},
            "country":{"type":["string","null"]},
            "label":{"type":["string","null"]},
            "catalogNumber":{"type":["string","null"]},
            "format":{"type":["string","null"]},
            "primaryType":{"type":["string","null"]},
            "trackCount":{"type":["integer","null"]},
            "tracks":{"type":"array","items":{"type":"object","properties":{
                "position":{"type":["string","null"]},"title":{"type":"string"},"sourceUrl":{"type":"string"}
            },"required":["position","title","sourceUrl"],"additionalProperties":false}},
            "sourceUrl":{"type":"string"},
            "credits":{"type":"array","items":{"type":"object","properties":{
                "name":{"type":"string"},"artist":{"anyOf":[artist_ref_schema(),{"type":"null"}]},
                "role":{"type":"string"},"creditedAs":{"type":["string","null"]},
                "joinPhrase":{"type":["string","null"]},"sourceUrl":{"type":"string"}
            },"required":["name","artist","role","creditedAs","joinPhrase","sourceUrl"],"additionalProperties":false}}
        },
        "required":["release","title","year","releaseDate","country","label","catalogNumber","format","primaryType","trackCount","tracks","sourceUrl","credits"],
        "additionalProperties":false
    })
}
fn cursor_arg(a: &Value) -> Result<Option<&str>, ToolError> {
    a.get("cursor")
        .map(|value| {
            value
                .as_str()
                .filter(|s| s.len() <= 100)
                .ok_or_else(|| ToolError::bad("cursor must be a string of at most 100 characters"))
        })
        .transpose()
}
fn spotify_id_arg(a: &Value, key: &str) -> Result<String, ToolError> {
    let id = a
        .get(key)
        .and_then(Value::as_str)
        .filter(|id| id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| {
            ToolError::bad(format!(
                "{key} must be a 22-character alphanumeric Spotify ID"
            ))
        })?;
    Ok(id.to_owned())
}
fn numeric_spotify_cursor_arg(a: &Value) -> Result<Option<String>, ToolError> {
    a.get("cursor")
        .filter(|value| !value.is_null())
        .map(|value| {
            let cursor = value
                .as_str()
                .filter(|s| {
                    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                        return false;
                    }
                    match s.parse::<u64>() {
                        Ok(n) => n <= 100_000 && n.to_string() == *s,
                        Err(_) => false,
                    }
                })
                .ok_or_else(|| {
                    ToolError::bad("cursor must be a canonical decimal string from 0 to 100000")
                })?;
            Ok(cursor.to_owned())
        })
        .transpose()
}
fn discovery_cursor_arg(a: &Value) -> Result<Option<String>, ToolError> {
    a.get("cursor")
        .map(|value| {
            value
                .as_str()
                .filter(|cursor| cursor.len() <= crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH)
                .map(str::to_owned)
                .ok_or_else(|| {
                    ToolError::bad(format!(
                        "discovery cursor must be a string of at most {} bytes",
                        crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH
                    ))
                })
        })
        .transpose()
}
fn usize_arg(a: &Value, k: &str, max: usize) -> Result<Option<usize>, ToolError> {
    a.get(k)
        .map(|v| {
            v.as_u64()
                .filter(|n| *n <= max as u64)
                .map(|n| n as usize)
                .ok_or_else(|| ToolError::bad(format!("{k} is out of range")))
        })
        .transpose()
}
fn string_array(a: &Value, k: &str, max: usize) -> Result<Vec<String>, ToolError> {
    let v = a
        .get(k)
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::bad(format!("{k} must be an array")))?;
    if v.len() > max {
        return Err(ToolError::bad(format!("{k} has too many items")));
    }
    v.iter()
        .map(|x| {
            x.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 500)
                .map(str::to_owned)
                .ok_or_else(|| ToolError::bad(format!("Invalid value in {k}")))
        })
        .collect()
}

fn download_playlist_context(
    arguments: &Value,
) -> Result<Option<crate::models::DownloadPlaylistContext>, ToolError> {
    let Some(value) = arguments.get("playlistContext") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let context: crate::models::DownloadPlaylistContext = serde_json::from_value(value.clone())
        .map_err(|error| ToolError::bad(format!("Invalid playlist context: {error}")))?;
    if context.id.trim().is_empty()
        || context.id.chars().count() > 300
        || context.name.trim().is_empty()
        || context.name.chars().count() > 160
        || context.id.chars().any(char::is_control)
        || context.name.chars().any(char::is_control)
    {
        return Err(ToolError::bad("Invalid playlist context"));
    }
    Ok(Some(context))
}

fn idempotent_id(
    db: &Value,
    key: &str,
    operation: &str,
    signature: &Value,
) -> Result<Option<String>, ToolError> {
    let Some(value) = db.get(key) else {
        return Ok(None);
    };
    if let Some(id) = value.as_str() {
        return Ok(Some(id.to_owned()));
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::failed("Saved idempotency record is invalid"))?;
    let signature_matches = if operation == "download_candidate" {
        let mut saved = value.get("signature").cloned().unwrap_or(Value::Null);
        let mut requested = signature.clone();
        if let Some(saved) = saved.as_object_mut() {
            saved.entry("playlistContext").or_insert(Value::Null);
        }
        if let Some(requested) = requested.as_object_mut() {
            requested.entry("playlistContext").or_insert(Value::Null);
        }
        saved == requested
    } else {
        value.get("signature") == Some(signature)
    };
    if value.get("operation").and_then(Value::as_str) != Some(operation) || !signature_matches {
        return Err(ToolError {
            code: "IDEMPOTENCY_CONFLICT",
            message: "Idempotency key was already used for a different request".into(),
        });
    }
    Ok(Some(id.to_owned()))
}
fn parse_catalog_identity_request(arguments: &Value) -> Result<String, ToolError> {
    arguments
        .as_object()
        .filter(|object| object.len() == 1 && object.contains_key("trackId"))
        .ok_or_else(|| ToolError::bad("Catalog identity preparation accepts only trackId"))?;
    str_arg(arguments, "trackId", 256)
}

fn catalog_identity_summary(prepared: Option<&Track>, elapsed_ms: u128) -> Value {
    let duration = prepared
        .and_then(|track| track.duration_seconds)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    json!({
        "enriched": duration.is_some(),
        "durationSeconds": duration,
        "isrcKnown": duration.is_some() && prepared.and_then(|track| track.isrc.as_deref()).is_some_and(|code| !code.trim().is_empty()),
        "provider": "spotify",
        "elapsedMs": elapsed_ms.min(u64::MAX as u128) as u64,
    })
}

fn required_track(store: &Store, id: &str) -> Result<Track, ToolError> {
    store
        .get_track(id)
        .map_err(ToolError::failed)?
        .ok_or_else(|| ToolError {
            code: "NOT_FOUND",
            message: "Track was not found".into(),
        })
}

fn assess_download_source_with_saved_settings(
    store: &Store,
    track_id: &str,
    candidate: &Candidate,
) -> Result<crate::recording_match::MatchAssessment, ToolError> {
    let track = required_track(store, track_id)?;
    crate::download_verification::assess_with_saved_matching_settings(store, &track, candidate)
        .map_err(ToolError::failed)
}

const QUERY_TRACK_PAGE_BYTES: usize = 256 * 1024;
const PRIVATE_QUERY_TRACK_FIELDS: &[&str] = &["localPath", "provenance"];

fn query_track_scope(scope: AutomationCredentialScope, arguments: &Value) -> Result<(), ToolError> {
    let fields = query_track_fields(arguments)?;
    if scope == AutomationCredentialScope::ReadOnly
        && fields
            .iter()
            .any(|field| PRIVATE_QUERY_TRACK_FIELDS.contains(field))
    {
        return Err(ToolError {
            code: "TOKEN_SCOPE_DENIED",
            message: "localPath and provenance require full automation credentials".into(),
        });
    }
    Ok(())
}

const QUERY_TRACK_FIELDS: &[&str] = &[
    "id",
    "title",
    "artist",
    "album",
    "albumArtist",
    "provider",
    "providerId",
    "durationSeconds",
    "releaseDate",
    "dateAdded",
    "isrc",
    "bpm",
    "key",
    "favorite",
    "disposition",
    "localAvailability",
    "owned",
    "localPath",
    "provenance",
];
const DEFAULT_QUERY_TRACK_FIELDS: &[&str] = &[
    "id",
    "title",
    "artist",
    "album",
    "provider",
    "durationSeconds",
    "localAvailability",
    "owned",
];

fn query_track_fields(arguments: &Value) -> Result<Vec<&str>, ToolError> {
    let Some(fields) = arguments.get("fields") else {
        return Ok(DEFAULT_QUERY_TRACK_FIELDS.to_vec());
    };
    let Some(fields) = fields
        .as_array()
        .filter(|fields| !fields.is_empty() && fields.len() <= QUERY_TRACK_FIELDS.len())
    else {
        return Err(ToolError::bad(
            "fields must be a nonempty list of supported track fields",
        ));
    };
    let mut selected = Vec::with_capacity(fields.len());
    for field in fields {
        let name = field
            .as_str()
            .filter(|name| QUERY_TRACK_FIELDS.contains(name))
            .ok_or_else(|| ToolError::bad("Unsupported track field"))?;
        if selected.contains(&name) {
            return Err(ToolError::bad("fields must be unique"));
        }
        selected.push(name);
    }
    Ok(selected)
}

fn query_track_availability(
    availability: Option<&str>,
    owned: Option<bool>,
) -> (Option<&str>, bool) {
    match (availability, owned) {
        (Some("local"), Some(false)) | (Some("missing" | "not-local"), Some(true)) => {
            (availability, true)
        }
        (None | Some("all"), Some(true)) => (Some("local"), false),
        (None | Some("all"), Some(false)) => (Some("not-local"), false),
        _ => (availability, false),
    }
}

fn project_query_track(track: Track, fields: &[&str]) -> Value {
    let values = fields
        .iter()
        .map(|&field| {
            let value = match field {
                "id" => json!(track.id),
                "title" => json!(track.title),
                "artist" => json!(track.artist),
                "album" => json!(track.album),
                "albumArtist" => json!(track.album_artist),
                "provider" => json!(track.provider),
                "providerId" => json!(track.provider_id),
                "durationSeconds" => json!(track.duration_seconds),
                "releaseDate" => json!(track.release_date),
                "dateAdded" => json!(track.date_added.as_ref().and_then(Value::as_str)),
                "isrc" => json!(track.isrc),
                "bpm" => json!(track.bpm),
                "key" => json!(track.key),
                "favorite" => json!(track.favorite),
                "disposition" => json!(track.disposition),
                "localAvailability" => json!(track.local_availability),
                "owned" => json!(track.local_availability == "available"),
                "localPath" => json!(track.local_path),
                "provenance" => query_track_provenance(&track),
                _ => Value::Null,
            };
            (field.to_owned(), value)
        })
        .collect();
    Value::Object(values)
}

fn query_track_provenance(track: &Track) -> Value {
    fn bounded_text(value: &Value) -> Option<&str> {
        value
            .as_str()
            .filter(|text| !text.is_empty() && text.len() <= 512)
    }

    let catalog = &track.provenance["catalog"];
    let catalog_refs = [
        "provider",
        "providerId",
        "trackId",
        "recordingId",
        "releaseId",
        "releaseGroupId",
        "artistId",
    ]
    .into_iter()
    .filter_map(|key| bounded_text(&catalog[key]).map(|value| (key.to_owned(), json!(value))))
    .collect::<serde_json::Map<_, _>>();
    json!({
        "sourceProvider": track.provider,
        "sourceId": track.provider_id,
        "acquisitionProvider": bounded_text(&track.provenance["acquisition"]["provider"]),
        "catalogRefs": catalog_refs,
    })
}

fn bounded_query_track_page(
    rows: Vec<Track>,
    fields: &[&str],
    total: usize,
    offset: usize,
    limit: usize,
) -> Result<Value, ToolError> {
    let mut bytes = 256; // Envelope, bounded counters and array delimiters.
    let mut items = Vec::new();
    for track in rows {
        let item = project_query_track(track, fields);
        let item_bytes = serde_json::to_vec(&item)
            .map_err(|error| ToolError::failed(error.to_string()))?
            .len();
        if bytes + item_bytes + 1 > QUERY_TRACK_PAGE_BYTES {
            if items.is_empty() {
                return Err(ToolError {
                    code: "RESPONSE_TOO_LARGE",
                    message: "One track exceeds the page budget. Request fewer fields.".into(),
                });
            }
            break;
        }
        bytes += item_bytes + 1;
        items.push(item);
    }
    let next = offset.saturating_add(items.len());
    let has_more = !items.is_empty() && next < total;
    Ok(
        json!({"items":items,"total":total,"offset":offset,"limit":limit,"hasMore":has_more,"nextCursor":(has_more && next <= 1_000_000).then_some(next)}),
    )
}

fn safe_track(track: Track) -> Value {
    let mut value = serde_json::to_value(track).unwrap_or_else(|_| json!({}));
    strip_file_fields(&mut value);
    value
}
fn safe_playback_history_entry(entry: crate::playback_history::PlaybackHistoryEntry) -> Value {
    let mut value = serde_json::to_value(entry).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        if let Some(track) = object.remove("track") {
            let track: Track = serde_json::from_value(track).unwrap_or_default();
            object.insert("track".into(), safe_track(track));
        }
    }
    strip_file_fields(&mut value);
    value
}
fn safe_playback_history_page(page: impl Serialize) -> Value {
    let mut value = serde_json::to_value(page).unwrap_or_else(|_| json!({}));
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            strip_file_fields(item);
            if let Some(object) = item.as_object_mut() {
                if let Some(track) = object.remove("track") {
                    let track: Track = serde_json::from_value(track).unwrap_or_default();
                    object.insert("track".into(), safe_track(track));
                }
            }
        }
    }
    value
}
fn playback_history_search_options(
    arguments: &Value,
) -> Result<PlaybackHistorySearchOptions, ToolError> {
    let empty = Value::Object(serde_json::Map::new());
    let arguments = if arguments.is_null() {
        &empty
    } else {
        arguments
    };
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("arguments must be an object"))?;
    const ALLOWED: &[&str] = &[
        "query",
        "provider",
        "stationId",
        "from",
        "to",
        "sort",
        "sortField",
        "direction",
        "minDurationSeconds",
        "maxDurationSeconds",
        "limit",
        "offset",
    ];
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err(ToolError::bad("Unsupported playback history argument"));
    }
    let query = optional_str_arg(arguments, "query", 300)?;
    let provider = optional_str_arg(arguments, "provider", 120)?;
    let station_id = optional_str_arg(arguments, "stationId", 120)?;
    if provider
        .as_deref()
        .is_some_and(|provider| provider.chars().any(char::is_control))
    {
        return Err(ToolError::bad("provider contains invalid characters"));
    }
    let from = optional_str_arg(arguments, "from", 64)?;
    let to = optional_str_arg(arguments, "to", 64)?;
    for (name, value) in [("from", &from), ("to", &to)] {
        if value
            .as_ref()
            .is_some_and(|value| !valid_history_date(value))
        {
            return Err(ToolError::bad(format!(
                "{name} must be YYYY-MM-DD or an RFC3339 timestamp"
            )));
        }
    }
    if let (Some(from), Some(to)) = (&from, &to) {
        if history_bound_millis(from, false) > history_bound_millis(to, true) {
            return Err(ToolError::bad("from must not be later than to"));
        }
    }
    let sort = optional_str_arg(arguments, "sort", 16)?;
    if sort
        .as_deref()
        .is_some_and(|sort| !matches!(sort, "newest" | "oldest"))
    {
        return Err(ToolError::bad("sort must be newest or oldest"));
    }
    let sort_field = optional_str_arg(arguments, "sortField", 32)?;
    if sort_field.as_deref().is_some_and(|field| {
        !matches!(
            field,
            "title"
                | "artist"
                | "album"
                | "duration"
                | "releaseDate"
                | "dateAdded"
                | "sourceOrder"
                | "bpm"
                | "key"
                | "plays"
                | "views"
        )
    }) {
        return Err(ToolError::bad("sortField is not supported"));
    }
    let direction = optional_str_arg(arguments, "direction", 8)?;
    if direction
        .as_deref()
        .is_some_and(|direction| !matches!(direction, "asc" | "desc"))
    {
        return Err(ToolError::bad("direction must be asc or desc"));
    }
    let duration_bound = |key: &str| -> Result<Option<f64>, ToolError> {
        let Some(value) = arguments.get(key) else {
            return Ok(None);
        };
        if value.is_null() {
            return Ok(None);
        }
        let number = value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .ok_or_else(|| ToolError::bad(format!("{key} must be a finite nonnegative number")))?;
        Ok(Some(number))
    };
    let min_duration_seconds = duration_bound("minDurationSeconds")?;
    let max_duration_seconds = duration_bound("maxDurationSeconds")?;
    if min_duration_seconds
        .zip(max_duration_seconds)
        .is_some_and(|(minimum, maximum)| minimum > maximum)
    {
        return Err(ToolError::bad(
            "minDurationSeconds must not exceed maxDurationSeconds",
        ));
    }
    let limit = usize_arg(arguments, "limit", 100)?.unwrap_or(25);
    if limit == 0 {
        return Err(ToolError::bad("limit must be at least 1"));
    }
    let limit = limit as u32;
    let offset = usize_arg(arguments, "offset", 1_000_000)?.unwrap_or(0) as u32;
    let availability = optional_str_arg(arguments, "availability", 24)?;
    if availability
        .as_deref()
        .is_some_and(|value| !matches!(value, "all" | "downloaded" | "not-downloaded"))
    {
        return Err(ToolError::bad(
            "availability must be all, downloaded, or not-downloaded",
        ));
    }
    Ok(PlaybackHistorySearchOptions {
        availability,
        query,
        provider,
        station_id,
        from,
        to,
        sort,
        sort_field,
        direction,
        min_duration_seconds,
        max_duration_seconds,
        limit,
        offset,
    })
}
fn valid_history_date(value: &str) -> bool {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
        || chrono::DateTime::parse_from_rfc3339(value).is_ok()
}
fn history_bound_millis(value: &str, upper: bool) -> i64 {
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let time = if upper {
            chrono::NaiveTime::from_hms_milli_opt(23, 59, 59, 999).unwrap()
        } else {
            chrono::NaiveTime::from_hms_opt(0, 0, 0).unwrap()
        };
        date.and_time(time).and_utc().timestamp_millis()
    } else {
        chrono::DateTime::parse_from_rfc3339(value)
            .expect("bound validated before comparison")
            .timestamp_millis()
    }
}
fn playback_history_session_id(arguments: &Value) -> Result<String, ToolError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| ToolError::bad("arguments must be an object"))?;
    if object.keys().any(|key| key != "sessionId") {
        return Err(ToolError::bad("Unsupported playback history argument"));
    }
    str_arg(arguments, "sessionId", 300)
}
fn safe_job(job: DownloadJob) -> Value {
    let mut value = serde_json::to_value(job).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.remove("outputPath");
        if let Some(track) = object.get_mut("track") {
            if let Some(track) = track.as_object_mut() {
                track.remove("localPath");
                if let Some(p) = track.get_mut("provenance") {
                    strip_file_fields(p);
                }
            }
        }
    }
    value
}
fn strip_file_fields(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|key, value| {
                let k = key.to_ascii_lowercase();
                !(k.contains("filename")
                    || k.ends_with("path")
                    || k.ends_with("directory")
                    || k.ends_with("folder"))
                    && !value.as_str().is_some_and(is_local_resource_url)
            });
            for child in object.values_mut() {
                strip_file_fields(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_file_fields(child)
            }
        }
        _ => {}
    }
}
fn strip_native_playback_fields(value: &mut Value) {
    strip_file_fields(value);
    strip_private_playback_urls(value);
}

fn page_playback_snapshot(snapshot: &Value, offset: usize, limit: usize) -> Value {
    let limit = limit.clamp(1, 200);
    let queue = snapshot["queue"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total = snapshot["queueTotal"]
        .as_u64()
        .map(|n| n as usize)
        .unwrap_or(queue.len());
    let start = offset.min(total).min(queue.len());
    let end = start.saturating_add(limit).min(queue.len());
    let mut page = snapshot
        .as_object()
        .map(|object| {
            object
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "queue"
                            | "queueEntryIds"
                            | "queueTotal"
                            | "queueOffset"
                            | "queueLimit"
                            | "queueHasMore"
                    )
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>()
        })
        .map(Value::Object)
        .unwrap_or_else(|| json!({}));
    let entry_ids = snapshot["queueEntryIds"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    page["queue"] = json!(queue[start..end]);
    page["queueEntryIds"] = json!(entry_ids.get(start..end).unwrap_or(&[]));
    page["queueTotal"] = json!(total);
    page["queueOffset"] = json!(offset.min(total));
    page["queueLimit"] = json!(limit);
    page["queueHasMore"] = json!(offset.saturating_add(limit) < total);
    page
}

fn strip_private_playback_urls(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|_, child| !child.as_str().is_some_and(is_private_or_signed_url));
            for child in object.values_mut() {
                strip_private_playback_urls(child);
            }
        }
        Value::Array(items) => {
            items.retain(|child| !child.as_str().is_some_and(is_private_or_signed_url));
            for child in items {
                strip_private_playback_urls(child);
            }
        }
        _ => {}
    }
}
fn is_private_or_signed_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return true;
    }
    if let Some(host) = url.host_str() {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if matches!(host.as_str(), "localhost" | "localhost.localdomain")
            || host.ends_with(".localhost")
            || host.ends_with(".local")
        {
            return true;
        }
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            let private = match ip {
                std::net::IpAddr::V4(ip) => {
                    ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
                }
                std::net::IpAddr::V6(ip) => {
                    ip.is_loopback()
                        || ip.is_unique_local()
                        || ip.is_unicast_link_local()
                        || ip.is_unspecified()
                }
            };
            if private {
                return true;
            }
        }
    }
    url.query_pairs().any(|(key, _)| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "sig"
                | "signature"
                | "lsig"
                | "token"
                | "access_token"
                | "auth"
                | "authorization"
                | "credential"
                | "x-amz-signature"
                | "x-amz-credential"
                | "x-goog-signature"
                | "x-goog-credential"
                | "expires"
                | "expire"
                | "policy"
                | "key-pair-id"
                | "hdnea"
                | "pot"
        )
    })
}
fn is_local_resource_url(value: &str) -> bool {
    url::Url::parse(value)
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "file" | "asset"))
}
fn origin_allowed(headers: &HeaderMap) -> bool {
    headers.get(axum::http::header::ORIGIN).is_none_or(|o| {
        o.to_str().ok().is_some_and(|s| {
            if s == "tauri://localhost" {
                return true;
            }
            let Ok(url) = url::Url::parse(s) else {
                return false;
            };
            matches!(url.scheme(), "http" | "https")
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|h| {
                    matches!(h, "localhost" | "tauri.localhost" | "127.0.0.1" | "::1")
                })
        })
    })
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AutomationCredentialScope {
    Full,
    ReadOnly,
}

impl AutomationCredentialScope {
    fn allows(self, scope: Option<&str>) -> bool {
        self == Self::Full || scope == Some("read")
    }
}

fn automation_credential_scope(
    headers: &HeaderMap,
    full: &str,
    read_only: &str,
) -> Option<AutomationCredentialScope> {
    if authorized(headers, full) {
        Some(AutomationCredentialScope::Full)
    } else if read_only != full && authorized(headers, read_only) {
        Some(AutomationCredentialScope::ReadOnly)
    } else {
        None
    }
}

fn write_automation_discovery(
    data_dir: &std::path::Path,
    name: &str,
    url: &url::Url,
    token: String,
) -> Result<(), String> {
    let payload = serde_json::to_vec(&AutomationFile {
        url: url.to_string(),
        token,
    })
    .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let target = data_dir.join(name);
    let temp = data_dir.join(format!("automation.{}.tmp", Uuid::new_v4()));
    let result = (|| {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(&payload)?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        std::fs::write(&temp, &payload)?;
        #[cfg(windows)]
        if target.exists() {
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    if token.is_empty() || !origin_allowed(headers) {
        return false;
    }
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .is_some_and(|t| constant_time_eq(t.as_bytes(), token.as_bytes()))
}
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}
async fn list_tools(
    State(s): State<Arc<AutomationService>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let Some(scope) = s.credential_scope(&headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":ToolError {
                code: "UNAUTHORIZED",
                message: "Invalid local automation credentials".into(),
            }.payload(None)})),
        );
    };
    let mut tools = tool_definitions();
    tools.retain(|tool| scope.allows(tool["scope"].as_str()));
    (StatusCode::OK, Json(json!({"tools":tools})))
}
async fn call_tool(
    State(s): State<Arc<AutomationService>>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    let Some(scope) = s.credential_scope(&headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                ToolError {
                    code: "UNAUTHORIZED",
                    message: "Unauthorized".into(),
                }
                .response(None),
            ),
        );
    };
    let call = match call {
        Ok(Json(call)) => call,
        Err(rejection) => {
            return (
                rejection.status(),
                Json(ToolError::bad(rejection.body_text()).response(None)),
            )
        }
    };
    let mut audit = s.audit.begin(&call.name, scope);
    if !scope.allows(tool_scope(&call.name)) {
        audit.finish("TOKEN_SCOPE_DENIED");
        return (
            StatusCode::OK,
            Json(
                ToolError {
                    code: "TOKEN_SCOPE_DENIED",
                    message: "This credential can only call read-scoped tools".into(),
                }
                .response(Some(&call.name)),
            ),
        );
    }
    if call.name == "query_tracks" {
        if let Err(error) = query_track_scope(scope, &call.arguments) {
            return (StatusCode::OK, Json(error.response(Some(&call.name))));
        }
    }
    let name = call.name.clone();
    let response = match s.execute(&name, call.arguments).await {
        Ok(mut result) => {
            audit.finish("OK");
            if name == "get_capabilities" {
                if let Some(tools) = result["tools"].as_array_mut() {
                    tools.retain(|tool| scope.allows(tool["scope"].as_str()));
                }
                result["credentialScope"] =
                    json!(if scope == AutomationCredentialScope::ReadOnly {
                        "read"
                    } else {
                        "full"
                    });
            }
            if name == "capture_main_ui" {
                let data = result
                    .as_object_mut()
                    .and_then(|object| object.remove("data"))
                    .unwrap_or(Value::Null);
                json!({"content":[{"type":"image","mimeType":"image/png","data":data}],"structuredContent":{"result":result},"isError":false})
            } else {
                json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":{"result":result},"isError":false})
            }
        }
        Err(e) => {
            audit.finish(e.code);
            e.response(Some(&name))
        }
    };
    (StatusCode::OK, Json(response))
}
fn catalog_identity_schema(is_release: bool) -> Value {
    let bandcamp_id = if is_release {
        json!({"pattern":"^(album|track):[1-9][0-9]{0,19}$","maxLength":26})
    } else {
        json!({"pattern":"^https://[a-z0-9-]{1,63}[.]bandcamp[.]com$","maxLength":84})
    };
    let max_id_length = if is_release { 36 } else { 84 };
    json!({"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs","bandcamp"]},"id":{"type":"string","minLength":1,"maxLength":max_id_length}},"required":["provider","id"],"additionalProperties":false,"oneOf":[
        {"properties":{"provider":{"const":"musicbrainz"},"id":{"pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$","maxLength":36}}},
        {"properties":{"provider":{"const":"discogs"},"id":{"pattern":"^[1-9][0-9]{0,19}$","maxLength":20}}},
        {"properties":{"provider":{"const":"bandcamp"},"id":bandcamp_id}}
    ]})
}

fn insert_automation_matching_level(status: &mut Value, settings: &Settings) {
    if let Ok(matching_level) = serde_json::to_value(settings.matching_level) {
        status["matchingLevel"] = matching_level;
    }
}

fn tool_definitions() -> Vec<Value> {
    [
 ("list_browser_imports","List dated browser/direct import receipts, changes and failed album pages", "read"),
 ("preview_collection_import","Read a supported public source and preview changes without importing. Bandcamp Discover requires up to 20 exact albumUrls captured from rendered cards. Use request_browser_import for browser-only pages.", "control"),
 ("preview_browser_snapshot","Validate and preview a captured public metadata snapshot without importing", "control"),
 ("apply_collection_import","Apply an unexpired reviewed import preview once; stale previews are rejected", "manage"),
 ("request_browser_import","Queue a supported source for the connected browser companion; provider verification remains interactive", "control"),
 ("retry_import_failures","Retry only failed Bandcamp album pages and return a new import preview", "control"),
 ("enrich_import_track","Fill missing artwork and public album/artist metadata from a saved track's linked Bandcamp page; preserves edits", "control"),
 ("set_import_playback_mode","Choose preferred-provider lookup or the exact linked source for a saved track", "control"),
 ("get_managed_provider_session_status","Get redacted provider session and credential-storage status", "read"),
 ("search_ui","Run a search in the visible app and return sanitized source counts", "control"),
 ("inspect_search_ui","Read bounded currently loaded playable rows from the visible search UI", "read"),
 ("inspect_search_cards","Read loaded playlist and channel handles and inspect merged Search group membership", "read"),
 ("open_search_card","Open a currently displayed playlist or channel card by its expiring UI token", "control"),
 ("set_search_continuation","Set the visible search continuation preference for loaded results", "control"),
 ("play_search_result","Play one exact currently loaded search occurrence by its expiring UI token", "control"),
 ("interact_queue_ui","Dispatch finite synthetic queue DOM events in a marked isolated paused native profile; not a trusted OS gesture", "control"),
 ("set_player_panel","Open full-screen Now Playing, artist/credits or lyrics, the playback queue, track information panel, or close the player panel", "control"),
 ("navigate_ui","Navigate to a finite view, a Library tab (tracks, artists, albums, composers, bookmarks), a Library composer page (composerKey or composerName) or work page (workKey), one settings category, a settings-search target (settingsTarget: opens collapsed sections and focuses it), the Playback startup timeout control, exact Spotify artist/profile/playlist, a saved local playlist, a validated MusicBrainz, Discogs, or YouTube Music catalog artist and section (overview, discography, tracks, collaborations, local or history; discography accepts type, source, shared and sort filters) or exact catalog release, or Back/Forward. settingsCategory is allowed only with view=settings; settingsControl is allowed only for playbackStartupTimeout under Playback settings. Composer and work pages return classicalPage with the composer key and its work keys", "control"),
 ("download_loaded_catalog_release_album","Download the currently loaded exact catalog release through the app’s album download action. Requires a caller UUID and the loaded release revision returned by navigate_ui; retrying the same UUID is idempotent. Optional sourceProviderId overrides the primary source for this operation without changing saved settings; configured fallbacks still apply. This queues local downloads only.","manage"),
 ("get_catalog_release_download_status","Poll catalog release selection/enqueue progress by caller UUID. processedCount (legacy completedCount) counts processed tracks, not successful downloads; inspect queued job IDs with download_jobs for acquisition outcomes. Polling never starts a second batch.","read"),
 ("download_loaded_local_playlist","Download the currently loaded saved local playlist through the app’s existing playlist batch action. Requires a caller UUID and collection revision returned by navigate_ui; retrying the same UUID is idempotent. Uses saved source and fallback preferences; queues local downloads only.","manage"),
 ("get_local_playlist_download_status","Poll playlist selection/enqueue progress by caller UUID. Polling never starts a second batch.","read"),
 ("start_managed_provider_login","Open the isolated provider sign-in window; login remains interactive", "control"),
 ("preview_verification_playlist_intent","Prepare an exact new private empty UUID-title intent locally; requires explicit review and never creates remotely", "control"),("apply_verification_playlist_intent","Create a separately explicitly approved private empty intent exactly once; never retry unknown outcomes", "manage"),("create_verification_playlist","Create exactly one private empty Burrata verification playlist for the confirmed account; never automatically retry an unknown result", "control"),
 ("confirm_managed_provider_account","Verify the account in the owned login window and enable provider access", "control"),
 ("return_youtube_login_to_music","After completing Google sign-in, return the owned YouTube window to Music; requires the Google sign-in origin and a valid YouTube authentication cookie", "control"),
 ("start_managed_provider_background","Enable the confirmed provider session without reopening login", "control"),
 ("stop_managed_provider_session","Stop provider jobs and close the owned login window", "control"),
 ("get_automation_audit","Read recent automation control and manage outcomes without arguments", "read"),
 ("search_library","Search local library", "read"),("list_tracks_page","Read one filtered and sorted page from a saved library view", "read"),("query_tracks","Query a saved library view with a compact field projection, sorting and local ownership filters", "read"),("get_track","Get a library track", "read"),("library_stats","Get library counts", "read"),("list_playlists","List playlists and browser snapshot versions", "read"),("get_playlist","Get playlist tracks and browser versions", "read"),("search_tracks","Search catalog providers", "read"),("search_artists","Search artists", "read"),("get_artist_discography","Get paginated artist discography", "read"),("get_release_editions","Get editions of an artist release", "read"),("get_release_tracks","Get ordered tracks for an artist release", "read"),("get_artist_tracks","Get paginated recordings for an artist", "read"),("get_artist_collaborations","Get paginated artist relationships", "read"),("get_artist_profile","Get public artist profile and saved top tracks", "read"),("wait_for","Wait for an observed playback, operation, download, or analysis condition without changing app state","read"),("get_capabilities","Get agent protocol versions, read-safe feature availability, and tool scopes","read"),("get_app_status","Get application and playback status. Use detail=summary for a compact response.", "read"),("capture_main_ui","Capture only the main Burrata UI as a bounded PNG, without desktop capture or focus changes", "read"),("inspect_playback_layout","Inspect visible player UI geometry and report layout overlaps; read-only, returns no playback metadata", "read"),("inspect_native_output","Inspect consumed PCM statistics for the explicitly enabled synthetic installed-artifact fixture", "read"),("get_live_bpm","Read the opt-in approximate tempo estimate from the latest native playback PCM window; returns null when disabled or unavailable and never edits track metadata", "read"),("resize_app_window","Resize the main application in logical pixels", "control"),("get_song_radio","Get bounded YouTube autoplay Mix recommendations for a track; does not alter playback", "read"),("search_playback_history","Search recent playback history", "read"),("list_playback_history","List recent playback history", "read"),("get_playback_history_entry","Get a playback history entry by session ID", "read"),
 ("get_changes","Read committed library, playlist and settings changes since a revision", "read"),
 ("resolve_any","Resolve a supported provider URL or typed ID to an entity reference", "read"),
 ("preview_artist_links","Evaluate artist link evidence across presets without storing links","read"),
 ("discover_music","Search selected music sources with independent result pages", "read"),("poll_music_search","Poll a Soulseek discovery search", "read"),("inspect_source_chapters","Inspect source chapters and register stable chapter tracks", "read"),("get_autotag_status","Get paginated autotag review jobs", "read"),("retry_autotag","Retry an autotag job", "manage"),("repair_download_source_tags","Fill missing tags from the exact completed download source; local-only, no recognition or catalog lookup, identity remains unverified", "manage"),("review_autotag_candidate","Select a catalog candidate for autotag review", "manage"),("apply_autotag_review","Apply approved autotag fields", "manage"),("play_chapter","Play a registered chapter track", "control"),
 ("inspect_spotify_artist_page","Inspect fixed Spotify artist-list guard counts and enums without content or identifiers", "read"),
 ("inspect_spotify_profile_page","Inspect one bounded Spotify profile page or full-profile summary; returns ordered playlist-ID hashes and counts only", "read"),
 ("inspect_youtube_library_page","Inspect fixed own YouTube library response counts and flags without exposing content or identifiers", "read"),
 ("inspect_youtube_playlist_page","Inspect fixed YouTube playlist response counts and flags without exposing content or identifiers", "read"),
 ("browse_remote_artist_tracks","Read one bounded Spotify artist track page without importing", "read"),
 ("browse_youtube_channel_videos","Read one bounded page of public uploads from a YouTube channel", "read"),
 ("list_remote_playlists","List available Spotify or YouTube playlists", "read"),("get_remote_playlist","Browse remote playlist tracks without importing into the library", "read"),("get_remote_track","Read one exact Spotify track by catalog ID without importing it", "read"),("prepare_bandcamp_playback_source","Verify and cache a public Bandcamp source for one saved track; bounded to 45 seconds, no saved tags or queue changes", "read"),("prepare_playback_catalog_identity","Prepare independent Spotify catalog duration for one saved track within four seconds; returns only enrichment status, duration, ISRC-known and elapsed time. Cache-only, no saved tags or queue changes", "read"),("prepare_spotify_recording_crosswalk","Verify an exact Spotify track against a linked MusicBrainz release, or verify complete artist-ID credits against an explicitly selected MusicBrainz recording; read-only, cached for playback identity, no tag changes", "read"),("get_remote_artist","Read a Spotify artist and one page of releases", "read"),("get_remote_album_tracks","Read a Spotify album and one page of tracks", "read"),("repair_spotify_durations_public","Fill missing Spotify durations from public metadata for up to 300 local tracks in 60 seconds; no account or playlist writeback", "control"),("cancel_public_spotify_duration_repair","Cancel the active public Spotify duration repair", "control"),("public_spotify_duration_repair_running","Check whether public Spotify duration repair is running", "read"),("import_remote_playlists","Import selected remote playlists into the library", "control"),("get_remote_playlist_import_job","Get status for a remote playlist import", "read"),("cancel_remote_playlist_import","Cancel an active remote playlist import", "control"),("refresh_remote_playlist","Refresh an imported remote playlist", "control"),("search_remote_playlist_writeback_candidates","Search provider candidates for one local playlist track; returns expiring review tokens without writing provider data", "read"),("get_playlist_sync_preview","Preview pending remote playlist changes with optional explicitly reviewed candidate tokens", "read"),("apply_playlist_sync_preview","Apply a reviewed remote playlist sync preview", "manage"),("list_track_files","List local files linked to a track", "read"),("set_preferred_track_file","Choose the preferred local file for a track", "control"),("choose_play_anyway_source","Play anyway: persist the user-chosen (unverified) source currently offered in playback_state lastSourceFailure.playAnyway for this recording. candidateId must equal playAnyway.candidateId; later plays of the track use that exact source", "manage"),("clear_user_chosen_playback_source","Forget a Play anyway choice for one recording so playback searches and verifies sources again", "manage"),("get_playlist_enrichment_status","Progress of the background enrichment of tracks in user-created playlists (duration, ISRC, album, credits from exact public catalog matches): enabled, paused, running, playlists, tracks, done, remaining, skipped", "read"),("set_playlist_enrichment_enabled","Turn the background playlist track enrichment on or off (Settings → Library → Advanced)", "manage"),
 ("get_radio_playlist_option","Read a station's opt-in local playlist capture setting", "read"),("list_radio_playlist_targets","List active local playlist targets for radio capture", "read"),("set_radio_playlist_option","Explicitly enable or disable capture of newly heard identified songs into a local playlist; never adds past history", "control"),
 ("list_radio_stations","List built-in and saved radio stations", "read"),("search_radio_stations","Search radio stations by name, country, or tag", "read"),("get_station_details","Get details and available current metadata for a station", "read"),("add_radio_station","Save a selected Radio Browser search result", "control"),("add_custom_radio_station","Save a station from a stream URL", "control"),("edit_radio_station_url","Edit a station stream URL while preserving its stable station ID", "control"),("remove_radio_station","Remove a saved station or hide a built-in station", "control"),("rename_radio_station","Rename a saved or built-in station", "control"),("play_radio_station","Play a saved or built-in radio station", "control"),
 ("identify_playing_track","Identify current audio on explicit request; returns a separate result without editing tags", "control"),
 ("cancel_playing_track_identification","Cancel one native or WebView audio identification request by its captureId UUID", "control"),
 ("play_tracks_queued","Accept an exact playback queue without waiting for sound; caller UUID permits receipt recovery", "control"),("get_playback_operation","Get queued playback operation status by caller UUID", "control"),("cancel_playback_operation","Cancel only the named playback operation; supports pre-cancel", "control"),
 ("playback_state","Get player state", "control"),("play_tracks","Play specific track IDs and wait for playback to start. Use play_tracks_queued for an immediate queue acceptance receipt and operation ID.", "control"),("pause_playback","Pause playback", "control"),("resume_playback","Resume playback", "control"),("queue_tracks","Queue specific track IDs. They are user-queued (Next up) by default: mode append adds them after the last Next up track, next puts them first in Next up, replace replaces the whole queue (offering queueUndo when enough tracks are dropped). origin context instead continues the current context: append adds at the end of the whole queue", "control"),("restore_queue","Undo a queue replacement: restore the discarded queue, its order, Next up tracks, current track and position from playback_state queueUndo.token (single use, expires)", "control"),("snapshot_queue","Save the whole player queue (including non-library entries such as YouTube autoplay, Next up marks, current index, position, paused, shuffle and repeat) server-side. Returns snapshotId and a summary, not the queue. The last 5 are kept in memory", "control"),("restore_queue_snapshot","Replace the queue with a snapshot from snapshot_queue, restoring entries, index, position, Next up, shuffle and repeat. resume overrides the saved paused state. Reusable; the replaced queue gets a normal queueUndo", "control"),("seek_playback","Seek in seconds", "control"),("set_volume","Set volume from 0 to 1", "control"),("create_playlist","Create a playlist", "control"),("add_tracks_to_playlist","Append track IDs to a playlist", "control"),
 ("search_audio_sources","Search audio sources for a track or query", "read"),("inspect_audio_source","Inspect formats and chapters for an explicit source candidate", "read"),("assess_download_source","Assess an explicit source against a saved track using shared recording match policy; read-only", "read"),("browse_soulseek_directory","List exact audio files in a Soulseek peer directory; source-reported metadata", "read"),("get_playback_diagnostics_status","Read bounded playback diagnostic logging status", "read"),("explain_playback_failure","Explain an exact recorded playback operation (including preparation:<kind>:<uuid>) or recent queue failure entry without changing playback", "read"),("list_recent_failures","List recent failed plays and background preparations (track, operation ID, failure category, one-line reason, time) from a bounded persistent log that survives restarts", "read"),("get_playback_diagnostics_report","Read sanitized playback diagnostics. Supply operationId or a limit for a bounded page of recent events. Empty arguments export the full report.", "read"),("get_acquisition_preferences","Read only the live BPM toggle and download folder layout", "read"),("set_live_bpm_enabled","Set whether live BPM analysis is enabled", "manage"),("get_youtube_support_status","Read the installed yt-dlp version and YouTube support state", "read"),("check_youtube_support_update","Check for a newer yt-dlp on the recommended, stable or nightly channel", "read"),("update_youtube_support","Install a newer yt-dlp like the Troubleshooting update button; refuses while downloads are active", "manage"),("list_library_entities","Read one page of saved library artists or albums", "read"),("create_track_bookmark","Add a named seek-bar bookmark to a saved track at a position", "manage"),("set_download_layout","Set the download folder layout", "manage"),("set_playback_diagnostics_enabled","Enable or disable opt-in playback diagnostic logging", "manage"),("clear_playback_diagnostics","Clear captured playback diagnostic events", "manage"),("start_slskd_search","Start a Soulseek search", "read"),("get_slskd_search","Poll a Soulseek search", "read"),("cancel_slskd_search","Cancel a Soulseek search", "read"),("download_candidate","Download one explicitly selected candidate", "manage"),("download_jobs","List download jobs", "read"),("retry_download","Retry a failed download", "manage"),("cancel_download","Cancel a download", "manage"),("analyze_library","Queue library analysis", "manage"),("analysis_status","Get analysis status", "read"),("export_mixxx_playlist","Export playlist for Mixxx", "manage")].into_iter().filter(|(name,_,_)| *name != "capture_webview_stereo_diagnostic" || webview_stereo_diagnostic_environment_enabled()).map(|(name,description,_scope)|{
 let scope=tool_scope(name).unwrap_or("read");
 let (properties,required)=match name{
 "preview_verification_playlist_intent"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]}}),json!(["provider"])),
 "apply_verification_playlist_intent"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]},"intentId":{"type":"string","pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$","minLength":36,"maxLength":36},"reviewToken":{"type":"string","pattern":"^[0-9a-f]{64}$","minLength":64,"maxLength":64},"contractHash":{"type":"string","pattern":"^[0-9a-f]{64}$","minLength":64,"maxLength":64}}),json!(["provider","intentId","reviewToken","contractHash"])),
 "create_verification_playlist"|"start_managed_provider_login"|"confirm_managed_provider_account"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]}}),json!(["provider"])),
 "list_radio_stations"=>(json!({}),json!([])),
 "list_radio_playlist_targets"=>(json!({}),json!([])),
 "get_radio_playlist_option"=>(json!({"stationId":{"type":"string","minLength":1,"maxLength":120}}),json!(["stationId"])),
 "set_radio_playlist_option"=>(json!({"stationId":{"type":"string","minLength":1,"maxLength":120},"enabled":{"type":"boolean"},"collectionId":{"type":"string","maxLength":120,"description":"Optional local playlist ID; empty text explicitly creates a new station-named playlist when enabling. Omit to reuse the previous target, or create one on first enable."}}),json!(["stationId","enabled"])),
 "list_browser_imports"=>(json!({}),json!([])),
 "preview_collection_import"=>(json!({"url":{"type":"string","maxLength":4096},"albumUrls":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","maxLength":4096}}}),json!(["url"])),
 "preview_browser_snapshot"=>(json!({"snapshot":{"type":"object"}}),json!(["snapshot"])),
 "apply_collection_import"=>(json!({"previewId":{"type":"string","format":"uuid"}}),json!(["previewId"])),
 "request_browser_import"=>(json!({"url":{"type":"string","maxLength":4096}}),json!(["url"])),
 "retry_import_failures"=>(json!({"importId":{"type":"string","format":"uuid"}}),json!(["importId"])),
 "enrich_import_track"=>(json!({"trackId":{"type":"string","maxLength":256}}),json!(["trackId"])),
 "set_import_playback_mode"=>(json!({"trackId":{"type":"string","maxLength":256},"mode":{"type":"string","enum":["lookup","source"]}}),json!(["trackId","mode"])),
 "search_radio_stations"=>(json!({"query":{"type":"string","maxLength":120},"country":{"type":"string","maxLength":80},"tag":{"type":"string","maxLength":80},"limit":{"type":"integer","minimum":1,"maximum":50}}),json!([])),
 "get_station_details"|"play_radio_station"=>(json!({"stationId":{"type":"string","maxLength":120}}),json!(["stationId"])),
 "add_radio_station"=>(json!({"station":{"type":"object","description":"A structured Radio Browser station result returned by search_radio_stations"}}),json!(["station"])),
 "add_custom_radio_station"=>(json!({"name":{"type":"string","minLength":1,"maxLength":160},"url":{"type":"string","format":"uri","maxLength":2048}}),json!(["name","url"])),
 "edit_radio_station_url"=>(json!({"stationId":{"type":"string","minLength":1,"maxLength":120},"url":{"type":"string","format":"uri","minLength":1,"maxLength":2048}}),json!(["stationId","url"])),
 "remove_radio_station"=>(json!({"stationId":{"type":"string","maxLength":120}}),json!(["stationId"])),
 "rename_radio_station"=>(json!({"stationId":{"type":"string","maxLength":120},"name":{"type":"string","minLength":1,"maxLength":160}}),json!(["stationId","name"])),
 "get_song_radio"=>(json!({"trackId":{"type":"string"},"candidate":{"type":"object"},"limit":{"type":"integer","minimum":1,"maximum":50}}),json!(["trackId","candidate"])),
 "discover_music"=>(json!({"query":{"type":"string","maxLength":500},"sourceIds":{"type":"array","maxItems":20,"items":{"type":"string","enum":DISCOVERY_SOURCE_IDS}},"kinds":{"type":"array","maxItems":10,"items":{"type":"string","enum":["artist","album","track","video","set","file","playlist","profile","channel"]}},"cursor":{"type":"string","maxLength":crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH},"limit":{"type":"integer","minimum":1,"maximum":100},"isrc":{"type":"string","maxLength":32}}),json!(["query"])),
 "inspect_spotify_artist_page"=>(json!({"artistId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"},"cursor":{"type":"string","pattern":"^(?:0|[1-9][0-9]{0,5})$","maxLength":6}}),json!(["artistId"])),
 "inspect_spotify_profile_page"=>(json!({"ownerId":{"type":"string","minLength":1,"maxLength":2048,"description":"An official Spotify user-profile URL or legacy profile ID"},"mode":{"type":"string","enum":["paged","summary"],"default":"paged"},"offset":{"type":"integer","minimum":0,"maximum":10000000,"default":0},"limit":{"type":"integer","minimum":1,"maximum":30,"default":30},"playlistLimit":{"type":"integer","minimum":1,"maximum":200,"default":200,"description":"Summary mode only"}}),json!(["ownerId"])),
 "inspect_youtube_library_page"=>(json!({}),json!([])),
 "inspect_youtube_playlist_page"=>(json!({"playlistId":{"type":"string","pattern":"^(?:LM|SE|LL|WL|[A-Za-z0-9_-]{10,80})$","maxLength":80},"cursor":{"type":"string","minLength":1,"maxLength":2048}}),json!(["playlistId"])),
 "get_remote_playlist"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]},"playlistId":{"type":"string","maxLength":2048},"cursor":{"type":"string","maxLength":2048}}),json!(["provider","playlistId"])),
 "get_remote_track"=>(json!({"provider":{"type":"string","enum":["spotify"]},"trackId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"}}),json!(["provider","trackId"])),
 "browse_youtube_channel_videos"=>(json!({"ownerId":{"type":"string","minLength":1,"maxLength":2048,"description":"A YouTube UC channel ID or HTTPS channel URL, including an @handle videos URL"},"cursor":{"type":["string","null"],"maxLength":1024},"limit":{"type":"integer","minimum":1,"maximum":50}}),json!(["ownerId"])),
 "prepare_playback_catalog_identity"|"prepare_bandcamp_playback_source"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":256,"description":"Exact existing saved-track ID; no supplied metadata or URL"}}),json!(["trackId"])),
 "prepare_spotify_recording_crosswalk"=>(json!({"trackId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"},"albumIdHint":{"type":"string","pattern":"^[A-Za-z0-9]{22}$","description":"Optional candidate album locator. The complete album read must independently contain the requested track exactly once."},"musicBrainzRecordingIdHint":{"type":"string","pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$","description":"Optional locator for a user-selected MusicBrainz recording. Exact stored Spotify metadata, ordered artist IDs, duration, ISRC and artist URL relations must independently match."},"requestId":{"type":"string","format":"uuid","pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"}}),json!(["trackId","requestId"])),
 "browse_remote_artist_tracks"|"get_remote_artist"=>(json!({"artistId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"},"cursor":{"type":["string","null"],"pattern":"^[0-9]{1,6}$","maxLength":6}}),json!(["artistId"])),
 "get_remote_album_tracks"=>(json!({"albumId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"},"cursor":{"type":["string","null"],"pattern":"^[0-9]{1,6}$","maxLength":6}}),json!(["albumId"])),
 "list_remote_playlists"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]},"ownerId":{"type":"string","maxLength":256},"cursor":{"type":"string","maxLength":512}}),json!(["provider"])),
 "import_remote_playlists"=>(json!({"provider":{"type":"string","enum":["spotify","youtube"]},"playlistIds":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","maxLength":256}}}),json!(["provider","playlistIds"])),
 "get_remote_playlist_import_job"|"cancel_remote_playlist_import"=>(json!({"jobId":{"type":"string","minLength":1,"maxLength":256}}),json!(["jobId"])),
 "refresh_remote_playlist"=>(json!({"bindingId":{"type":"string","minLength":1,"maxLength":256}}),json!(["bindingId"])),
 "search_remote_playlist_writeback_candidates"=>(json!({"bindingId":{"type":"string","minLength":1,"maxLength":256},"localTrackId":{"type":"string","minLength":1,"maxLength":300}}),json!(["bindingId","localTrackId"])),
 "get_playlist_sync_preview"=>(json!({"bindingId":{"type":"string","minLength":1,"maxLength":256},"reviewedMatches":{"type":"array","maxItems":1000,"items":{"type":"object","properties":{"localTrackId":{"type":"string","minLength":1,"maxLength":300},"candidateToken":{"type":"string","minLength":36,"maxLength":36,"pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"}},"required":["localTrackId","candidateToken"],"additionalProperties":false}}}),json!(["bindingId"])),
 "apply_playlist_sync_preview"=>(json!({"previewId":{"type":"string","minLength":1,"maxLength":256},"changes":{"type":"object","description":"Optional reviewed change set returned by get_playlist_sync_preview; edits are checked against the saved preview."}}),json!(["previewId"])),
 "list_track_files"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300}}),json!(["trackId"])),
 "set_preferred_track_file"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300},"assetId":{"type":"string","minLength":1,"maxLength":300}}),json!(["trackId","assetId"])),
 "choose_play_anyway_source"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300},"candidateId":{"type":"string","minLength":1,"maxLength":120,"pattern":"^youtube:[A-Za-z0-9_-]{11}$"}}),json!(["trackId","candidateId"])),
 "clear_user_chosen_playback_source"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300}}),json!(["trackId"])),
 "get_playlist_enrichment_status"=>(json!({}),json!([])),
 "set_playlist_enrichment_enabled"=>(json!({"enabled":{"type":"boolean"}}),json!(["enabled"])),
 "poll_music_search"=>(json!({"searchId":{"type":"string","maxLength":300}}),json!(["searchId"])),"inspect_source_chapters"=>(json!({"trackId":{"type":"string"},"candidate":{"type":"object"}}),json!(["trackId","candidate"])),"get_autotag_status"=>(json!({"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!([])),"retry_autotag"=>(json!({"assetId":{"type":"string"}}),json!(["assetId"])),"repair_download_source_tags"=>(json!({"assetId":{"type":"string","minLength":1,"maxLength":300}}),json!(["assetId"])),"review_autotag_candidate"=>(json!({"assetId":{"type":"string"},"providerId":{"type":"string"}}),json!(["assetId","providerId"])),"apply_autotag_review"=>(json!({"assetId":{"type":"string"},"fieldKeys":{"type":"array","minItems":1,"maxItems":3,"items":{"type":"string","enum":["artist","title","recordingDate"]}}}),json!(["assetId","fieldKeys"])),"play_chapter"=>(json!({"trackId":{"type":"string"}}),json!(["trackId"])),
 "search_ui"=>(json!({"query":{"type":"string","minLength":1,"maxLength":500},"sourceId":{"type":"string","enum":SEARCH_UI_SOURCE_IDS},"kind":{"type":"string","enum":SEARCH_UI_KINDS}}),json!(["query","sourceId","kind"])),
 "inspect_search_ui"|"inspect_search_cards"=>(json!({"offset":{"type":"integer","minimum":0,"maximum":1000000},"limit":{"type":"integer","minimum":1,"maximum":200}}),json!([])),
 "open_search_card"=>(json!({"revision":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"cardToken":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["revision","cardToken"])),
 "set_search_continuation"=>(json!({"revision":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"enabled":{"type":"boolean"}}),json!(["revision","enabled"])),
 "play_search_result"=>(json!({"revision":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"occurrenceToken":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["revision","occurrenceToken"])),
 "set_player_panel"=>(json!({"panel":{"type":"string","enum":["queue","info","now-playing","now-playing-details","lyrics","closed"]}}),json!(["panel"])),
 "identify_playing_track"=>(json!({"captureId":{"type":"string","minLength":36,"maxLength":36,"pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$","description":"Optional caller-generated UUID; pass the same value to cancel_playing_track_identification. Omit it for legacy uncancellable calls."}}),json!([])),
 "cancel_playing_track_identification"=>(json!({"captureId":{"type":"string","minLength":36,"maxLength":36,"pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"}}),json!(["captureId"])),
 "navigate_ui"=>(json!({"catalogArtist":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs","youtube-music","bandcamp"]},"id":{"type":"string","minLength":1,"maxLength":128}},"required":["provider","id"],"additionalProperties":false,"oneOf":[{"properties":{"provider":{"const":"musicbrainz"},"id":{"pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$"}}},{"properties":{"provider":{"const":"discogs"},"id":{"pattern":"^[1-9][0-9]{0,19}$","maxLength":20}}},{"properties":{"provider":{"const":"youtube-music"},"id":{"pattern":"^UC[A-Za-z0-9_-]{22}$"}}},{"properties":{"provider":{"const":"bandcamp"},"id":{"pattern":"^https://[a-z0-9-]+[.]bandcamp[.]com/?$"}}}]},"catalogRelease":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs"]},"id":{"type":"string","minLength":1,"maxLength":36}},"required":["provider","id"],"additionalProperties":false},"catalogArtistSection":{"type":"string","enum":["overview","releases","tracks"],"description":"Optional catalog artist section; requires catalogArtist, defaults to overview"},"view":{"type":"string","enum":["library","favorites","history","downloads","settings","radio"]},"settingsCategory":{"type":"string","enum":UI_SETTINGS_CATEGORIES,"description":"Optional existing category; accepted only with view=settings"},"settingsControl":{"type":"string","enum":["playbackStartupTimeout"],"description":"Optional fixed control; requires view=settings and settingsCategory=playback"},"spotifyArtistId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$"},"spotifyProfileId":{"type":"string","minLength":1,"maxLength":256,"description":"Canonical Spotify user ID only; no URL, whitespace, separators or query"},"spotifyPlaylistId":{"type":"string","pattern":"^[A-Za-z0-9]{22}$","minLength":22,"maxLength":22},"historyDirection":{"type":"string","enum":["back","forward"]}}),json!([])),
 "download_loaded_catalog_release_album"=>(json!({"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"catalogArtist":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs"]},"id":{"type":"string","minLength":1,"maxLength":36}},"required":["provider","id"],"additionalProperties":false},"catalogRelease":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs"]},"id":{"type":"string","minLength":1,"maxLength":36}},"required":["provider","id"],"additionalProperties":false},"sourceProviderId":{"type":"string","enum":crate::source_fallback::DOWNLOAD_SOURCE_PROVIDERS},"releaseRevision":{"type":"string","pattern":"^[1-9][0-9]{0,2}:[0-9a-f]{8}$","minLength":10,"maxLength":12}}),json!(["operationId","catalogArtist","catalogRelease","releaseRevision"])),
 "download_loaded_local_playlist"=>(json!({"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"collectionId":{"type":"string","minLength":1,"maxLength":300},"collectionRevision":{"type":"string","pattern":"^(?:[1-9][0-9]{0,2}):[0-9a-f]{8}$","minLength":10,"maxLength":12}}),json!(["operationId","collectionId","collectionRevision"])),
 "get_local_playlist_download_status"=>(json!({"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["operationId"])),
 "get_catalog_release_download_status"=>(json!({"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["operationId"])),
 "repair_spotify_durations_public"|"cancel_public_spotify_duration_repair"|"public_spotify_duration_repair_running"=>(json!({}),json!([])),
 "get_automation_audit"=>(json!({"limit":{"type":"integer","minimum":1,"maximum":1000,"default":100}}),json!([])),
 "get_changes"=>(json!({"sinceRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},"limit":{"type":"integer","minimum":1,"maximum":500,"default":100}}),json!(["sinceRevision"])),
 "search_library"=>(json!({"query":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!(["query"])),
 "list_tracks_page"|"query_tracks"=>(json!({"view":{"type":"string","enum":["library","favorites","shortlist","collections"]},"collectionId":{"type":"string","maxLength":256},"query":{"type":"string","maxLength":500},"sortField":{"type":"string","enum":["sourceOrder","rank","title","artist","album","duration","durationSeconds","releaseDate","dateAdded","bpm","key","plays","views"]},"direction":{"type":"string","enum":["asc","desc"]},"minDurationSeconds":{"type":"integer","minimum":0,"maximum":4294967295u64},"maxDurationSeconds":{"type":"integer","minimum":0,"maximum":4294967295u64},"availability":{"type":"string","enum":["all","local","not-local","missing"]},"provider":{"type":"string","maxLength":80},"offset":{"type":"integer","minimum":0,"maximum":1000000},"limit":{"type":"integer","minimum":1,"maximum":200}}),json!(["view"])),
 "search_playback_history"|"list_playback_history"=>(json!({"availability":{"type":"string","enum":["all","downloaded","not-downloaded"]},"query":{"type":"string","maxLength":300},"provider":{"type":"string","maxLength":120,"description":"Exact playback provider filter. Use radio for radio songs or non-radio to exclude them."},"stationId":{"type":"string","maxLength":120,"description":"Filter radio playback history to one station"},"from":{"type":"string","maxLength":64,"description":"Inclusive lower bound as YYYY-MM-DD or RFC3339"},"to":{"type":"string","maxLength":64,"description":"Inclusive upper bound as YYYY-MM-DD or RFC3339"},"sort":{"type":"string","enum":["newest","oldest"]},"sortField":{"type":"string","enum":["title","artist","album","duration","releaseDate","dateAdded","sourceOrder","bpm","key","plays","views"]},"direction":{"type":"string","enum":["asc","desc"]},"minDurationSeconds":{"type":"number","minimum":0},"maxDurationSeconds":{"type":"number","minimum":0},"offset":{"type":"integer","minimum":0,"maximum":1000000},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!([])),
 "get_playback_history_entry"=>(json!({"sessionId":{"type":"string","minLength":1,"maxLength":300}}),json!(["sessionId"])),
 "resolve_any"=>(json!({"text":{"type":"string","minLength":1,"maxLength":2048},"url":{"type":"string","minLength":1,"maxLength":2048}}),json!([])),
 "get_track"=>(json!({"trackId":{"type":"string"}}),json!(["trackId"])),"list_playlists"=>(json!({"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!([])),"get_playlist"=>(json!({"playlistId":{"type":"string"},"snapshotId":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!(["playlistId"])),
 "search_tracks"=>(json!({"query":{"type":"string"},"providers":{"type":"array","items":{"type":"string","enum":["library","musicbrainz","youtube","soundcloud","bandcamp","soulseek","monochrome"]}}}),json!(["query"])),
 "preview_artist_links"=>(json!({"artist":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs","youtube-music","bandcamp","spotify","monochrome"]},"id":{"type":"string"}},"required":["provider","id"],"additionalProperties":false},"settings":{"type":"object","properties":{"preset":{"type":"string","enum":["strict","balanced","relaxed"]},"minSharedReleases":{"type":"integer","minimum":0,"maximum":3},"minSharedTracks":{"type":"integer","minimum":0,"maximum":5},"allowUniqueName":{"type":"boolean"},"distinctiveMinWords":{"type":"integer","minimum":1,"maximum":6},"distinctiveMinLetters":{"type":"integer","minimum":1,"maximum":20},"autoUnlinkOnContradiction":{"type":"boolean"}},"additionalProperties":false}}),json!(["artist"])),
 "search_artists"=>(json!({"query":{"type":"string"},"page":{"type":"integer","minimum":1,"maximum":200}}),json!(["query"])),"get_artist_discography"|"get_artist_tracks"|"get_artist_collaborations"=>(json!({"artist":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs","youtube-music","bandcamp"]},"id":{"type":"string"}},"required":["provider","id"],"additionalProperties":false},"cursor":{"type":"string"}}),json!(["artist"])),"get_artist_profile"=>(json!({"artist":{"type":"object","properties":{"provider":{"type":"string","enum":["musicbrainz","discogs","youtube-music","bandcamp"]},"id":{"type":"string"}},"required":["provider","id"],"additionalProperties":false}}),json!(["artist"])),"get_release_tracks"=>(json!({"release":release_ref_schema(),"artist":artist_ref_schema()}),json!(["release","artist"])),"get_release_editions"=>(json!({"release":release_ref_schema(),"artist":artist_ref_schema(),"cursor":{"type":"string"}}),json!(["release","artist"])),
 "playback_state"=>(json!({"offset":{"type":"integer","minimum":0,"maximum":1000000},"limit":{"type":"integer","minimum":1,"maximum":200}}),json!([])),
 "inspect_native_output"|"get_live_bpm"|"get_acquisition_preferences"=>(json!({}),json!([])),
 "get_app_status"=>(json!({"detail":{"type":"string","enum":["summary","full"],"default":"full"}}),json!([])),
 "list_recent_failures"=>(json!({"limit":{"type":"integer","minimum":1,"maximum":200,"default":25}}),json!([])),
 "pause_playback"|"resume_playback"=>(json!({"detail":{"type":"string","enum":["summary","full"],"default":"summary","description":"summary returns status, position, track and queue counts; full returns the whole player state including the queue"}}),json!([])),
 "explain_playback_failure"=>(json!({"operationId":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z0-9_:-]+$"},"historyEntryId":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z0-9_-]+$","description":"Exact recent failed queue occurrence ID"}}),json!([])),
 "wait_for"=>(json!({"condition":{"oneOf":[
     {"type":"object","properties":{"type":{"const":"playbackState"},"state":{"enum":["playing","paused","stopped"]}},"required":["type","state"],"additionalProperties":false},
     {"type":"object","properties":{"type":{"const":"operationTerminal"},"operationId":{"type":"string","format":"uuid"}},"required":["type","operationId"],"additionalProperties":false},
     {"type":"object","properties":{"type":{"const":"downloadJob"},"jobId":{"type":"string","format":"uuid"}},"required":["type","jobId"],"additionalProperties":false},
     {"type":"object","properties":{"type":{"const":"analysisIdle"}},"required":["type"],"additionalProperties":false}
 ]},"timeoutMs":{"type":"integer","minimum":0,"maximum":60000}}),json!(["condition","timeoutMs"])),
 "get_playback_diagnostics_report"=>(json!({"operationId":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z0-9_-]+$"},"limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0,"maximum":2000,"description":"Offset from the newest event in the current buffer"},"includeDetails":{"type":"boolean"}}),json!([])),
 "set_live_bpm_enabled"=>(json!({"enabled":{"type":"boolean"}}),json!(["enabled"])),
 "get_youtube_support_status"=>(json!({}),json!([])),
 "create_track_bookmark"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300},"positionSeconds":{"type":"number","minimum":0},"name":{"type":"string","maxLength":120}}),json!(["trackId","positionSeconds"])),
 "check_youtube_support_update"|"update_youtube_support"=>(json!({"channel":{"type":"string","enum":["recommended","stable","nightly"]}}),json!([])),
 "list_library_entities"=>(json!({"kind":{"type":"string","enum":["artist","album"]},"query":{"type":"string","maxLength":300},"limit":{"type":"integer","minimum":1,"maximum":200},"offset":{"type":"integer","minimum":0,"maximum":1000000}}),json!(["kind"])),
 "set_download_layout"=>(json!({"layout":{"type":"string","enum":["flat","artistAlbum","playlist","lidarrJellyfin"]}}),json!(["layout"])),
 "resize_app_window"=>(json!({"width":{"type":"integer","minimum":320,"maximum":7680},"height":{"type":"integer","minimum":240,"maximum":4320},"restoreMaximized":{"type":"boolean","description":"Whether to maximize the window after resizing; omitted preserves its prior maximized state."}}),json!(["width","height"])),
 "play_tracks_queued"=>(json!({"trackIds":{"type":"array","minItems":1,"maxItems":500,"items":{"type":"string"}},"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["trackIds","operationId"])),
 "get_playback_operation"|"cancel_playback_operation"=>(json!({"operationId":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}),json!(["operationId"])),
 "play_tracks"=>(json!({"trackIds":{"type":"array","minItems":1,"maxItems":500,"items":{"type":"string"}}}),json!(["trackIds"])),"queue_tracks"=>(json!({"trackIds":{"type":"array","minItems":1,"maxItems":500,"items":{"type":"string"}},"mode":{"type":"string","enum":["append","replace","next"]},"origin":{"type":"string","enum":["userQueued","context"],"description":"userQueued (default): the user's own Next up additions. context: part of the current context queue"}}),json!(["trackIds"])),"restore_queue"=>(json!({"token":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9-]+$","description":"playback_state queueUndo.token"}}),json!(["token"])),"snapshot_queue"=>(json!({}),json!([])),"restore_queue_snapshot"=>(json!({"snapshotId":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9-]+$","description":"snapshotId returned by snapshot_queue"},"resume":{"type":"boolean","description":"true plays, false stays paused; default is the snapshot's state"}}),json!(["snapshotId"])),"seek_playback"=>(json!({"position":{"type":"number","minimum":0}}),json!(["position"])),"set_volume"=>(json!({"volume":{"type":"number","minimum":0,"maximum":1}}),json!(["volume"])),
 "create_playlist"=>(json!({"name":{"type":"string"},"idempotencyKey":{"type":"string"}}),json!(["name"])),"add_tracks_to_playlist"=>(json!({"playlistId":{"type":"string"},"trackIds":{"type":"array","items":{"type":"string"}},"idempotencyKey":{"type":"string"}}),json!(["playlistId","trackIds"])),
 "search_audio_sources"=>(json!({"trackId":{"type":"string"},"query":{"type":"string"},"providers":{"type":"array","items":{"type":"string","enum":["youtube","soundcloud","monochrome","bandcamp"]}}}),json!(["providers"])),"inspect_audio_source"=>(json!({"trackId":{"type":"string"},"candidate":{"type":"object"}}),json!(["trackId","candidate"])),"assess_download_source"=>(json!({"trackId":{"type":"string","minLength":1,"maxLength":300},"candidate":{"type":"object","description":"Explicit provider candidate; track identity is loaded from the saved library entry"}}),json!(["trackId","candidate"])),"browse_soulseek_directory"=>(json!({"username":{"type":"string","minLength":1,"maxLength":128},"directory":{"type":"string","minLength":1,"maxLength":2048}}),json!(["username","directory"])),"set_playback_diagnostics_enabled"=>(json!({"enabled":{"type":"boolean"}}),json!(["enabled"])),"start_slskd_search"=>(json!({"query":{"type":"string"}}),json!(["query"])),"get_slskd_search"|"cancel_slskd_search"=>(json!({"searchId":{"type":"string"}}),json!(["searchId"])),"download_candidate"=>(json!({"trackId":{"type":"string"},"candidate":{"type":"object"},"formatId":{"type":"string"},"outputProfile":{"type":"string","enum":["source","mp3"]},"chapterIds":{"type":"array","items":{"type":"string"}},"playlistContext":{"type":"object","properties":{"id":{"type":"string","minLength":1,"maxLength":300},"name":{"type":"string","minLength":1,"maxLength":160}},"required":["id","name"],"additionalProperties":false},"disposition":{"type":"object","properties":{"mode":{"type":"string","enum":["keep","replace"]},"targetAssetId":{"type":"string"},"expectedHash":{"type":"string"}},"required":["mode"],"additionalProperties":false},"idempotencyKey":{"type":"string"}}),json!(["trackId","candidate"])),
 "retry_download"|"cancel_download"=>(json!({"jobId":{"type":"string"}}),json!(["jobId"])),"download_jobs"|"analysis_status"=>(json!({"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}}),json!([])),"export_mixxx_playlist"=>(json!({"playlistId":{"type":"string"}}),json!(["playlistId"])),"analyze_library"=>(json!({"assetIds":{"type":"array","items":{"type":"string"}},"force":{"type":"boolean"}}),json!([])),_ => (json!({}),json!([]))};
 let mut input_schema=json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
 if name=="query_tracks" {
    input_schema["required"]=json!([]);
    input_schema["properties"]["view"]["default"]=json!("library");
    input_schema["properties"]["fields"]=json!({"type":"array","minItems":1,"maxItems":QUERY_TRACK_FIELDS.len(),"uniqueItems":true,"items":{"type":"string","enum":QUERY_TRACK_FIELDS}});
    input_schema["properties"]["cursor"]=json!({"type":"integer","minimum":0,"maximum":1000000,"description":"Resume at nextCursor instead of specifying offset"});
    input_schema["properties"]["fields"]["description"]=json!("localPath and provenance require full automation credentials and are excluded by default.");
    input_schema["properties"]["owned"]=json!({"type":"boolean","description":"Whether the listing has a playable local copy, under the library matching policy"});
 }
 if name=="resolve_any" { input_schema["oneOf"]=json!([{"required":["text"]},{"required":["url"]}]); }
 if name=="explain_playback_failure" { input_schema["oneOf"]=json!([{"required":["operationId"]},{"required":["historyEntryId"]}]); }
 if matches!(name, "set_download_layout" | "add_tracks_to_playlist" | "create_playlist" | "retry_download") {
    input_schema["properties"]["dryRun"]=json!({"type":"boolean","default":false,"description":"Return the planned change without applying it"});
 }

 if name=="search_radio_stations" { input_schema["properties"]["query"]["maxLength"]=json!(100); input_schema["anyOf"]=json!([{"required":["query"]},{"required":["country"]},{"required":["tag"]}]); }
 if name=="interact_queue_ui" { let index=json!({"type":"integer","minimum":0,"maximum":199});input_schema=json!({"type":"object","oneOf":[
 {"type":"object","properties":{"action":{"const":"select"},"index":index,"modifier":{"enum":["none","ctrl","shift"]}},"required":["action","index","modifier"],"additionalProperties":false},
 {"type":"object","properties":{"action":{"const":"arrow"},"index":index,"direction":{"enum":["up","down"]}},"required":["action","index","direction"],"additionalProperties":false},
 {"type":"object","properties":{"action":{"const":"drag"},"from":index,"to":index},"required":["action","from","to"],"additionalProperties":false}]}); }
 if name=="navigate_ui" { input_schema["properties"]["collectionId"]=json!({"type":"string","minLength":1,"maxLength":300,"description":"Exact saved local playlist ID"}); input_schema["oneOf"]=json!([{"required":["view"]},{"required":["collectionId"]},{"required":["catalogArtist","catalogRelease"],"not":{"required":["catalogArtistSection"]}},{"required":["spotifyArtistId"]},{"required":["spotifyProfileId"]},{"required":["spotifyPlaylistId"]},{"required":["historyDirection"]},{"required":["catalogArtist"],"not":{"required":["catalogRelease"]}}]); input_schema["if"]=json!({"required":["settingsCategory"]}); input_schema["then"]=json!({"required":["view"],"properties":{"view":{"const":"settings"}}}); input_schema["allOf"]=json!([{"if":{"required":["settingsControl"]},"then":{"required":["view","settingsCategory"],"properties":{"view":{"const":"settings"},"settingsCategory":{"const":"playback"}}}},{"if":{"required":["catalogArtistSection"]},"then":{"required":["catalogArtist"]}}]); }
 if name=="navigate_ui" { input_schema["properties"]["catalogRelease"]=catalog_identity_schema(true); }
 if name=="navigate_ui" {
    input_schema["properties"]["section"]=json!({"type":"string","enum":["overview","discography","tracks","collaborations","local","history"],"description":"Optional artist-page section to open with catalogArtist (not with catalogArtistSection or catalogRelease); defaults to overview"});
    input_schema["properties"]["discography"]=json!({"type":"object","properties":{"type":{"type":"string","enum":["albums","eps","singles","all"]},"source":{"type":"string","pattern":"^[a-z0-9-]{1,64}$","description":"Provider id shown in the Discography source select, or all for every source"},"shared":{"type":"boolean","description":"Shared discography toggle; true means all sources, so it cannot be combined with a single-provider source"},"sort":{"type":"string","enum":["newest","oldest","title"]}},"additionalProperties":false,"description":"Optional Discography filters applied after the Discography section opens; with catalogArtist only. Implies section=discography"});
    input_schema["allOf"].as_array_mut().unwrap().push(json!({"if":{"anyOf":[{"required":["section"]},{"required":["discography"]}]},"then":{"required":["catalogArtist"],"not":{"anyOf":[{"required":["catalogRelease"]},{"required":["catalogArtistSection"]}]}}}));
    input_schema["properties"]["libraryTab"]=json!({"type":"string","enum":["tracks","artists","albums","composers","works","bookmarks"],"description":"Open a Library tab; requires view=library. composers and works name the same Composers tab"});
    input_schema["allOf"].as_array_mut().unwrap().push(json!({"if":{"required":["libraryTab"]},"then":{"required":["view"],"properties":{"view":{"const":"library"}}}}));
    input_schema["properties"]["composerKey"]=json!({"type":"string","minLength":1,"maxLength":300,"description":"Open this composer's page in Library → Composers (a key from an earlier navigate_ui classicalPage)"});
    input_schema["properties"]["composerName"]=json!({"type":"string","minLength":1,"maxLength":300,"description":"Open the Library → Composers page of the composer with this name or credited spelling (case and accents ignored)"});
    input_schema["properties"]["workKey"]=json!({"type":"string","minLength":1,"maxLength":300,"description":"Open this work's page in Library → Composers (a key from classicalPage.works)"});
    input_schema["properties"]["settingsTarget"]=json!({"type":"string","enum":UI_SETTINGS_SEARCH_TARGETS.iter().map(|(target, _)| *target).collect::<Vec<_>>(),"description":"Open Settings at this settings-search result: selects its category, opens any collapsed section containing it, scrolls to and focuses it. Optional view must be settings"});
    input_schema["oneOf"].as_array_mut().unwrap().push(json!({"required":["settingsTarget"],"not":{"required":["view"]}}));
    for key in ["composerKey","composerName","workKey"] { input_schema["oneOf"].as_array_mut().unwrap().push(json!({"required":[key],"not":{"required":["view"]}})); }
    input_schema["allOf"].as_array_mut().unwrap().push(json!({"if":{"required":["settingsTarget"]},"then":{"not":{"anyOf":[{"required":["settingsControl"]},{"required":["libraryTab"]}]},"properties":{"view":{"const":"settings"}}}}));
    input_schema["allOf"].as_array_mut().unwrap().push(json!({"if":{"anyOf":[{"required":["composerKey"]},{"required":["composerName"]},{"required":["workKey"]}]},"then":{"properties":{"view":{"const":"library"},"libraryTab":{"enum":["composers","works"]}}}}));
 }
 if name=="download_loaded_catalog_release_album" { input_schema["properties"]["catalogArtist"]=catalog_identity_schema(false);input_schema["properties"]["catalogRelease"]=catalog_identity_schema(true); }
 json!({"name":name,"description":description,"scope":scope,"inputSchema":input_schema})
 }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_navigation_guard_emits_cancelled_event_through_sink() {
        let sink = crate::app_context::RecordingEventSink::new();
        let pending = Mutex::new(HashMap::new());
        let active = Mutex::new(Some("nav-1".to_owned()));
        drop(PendingUiNavigationGuard {
            events: sink.as_ref(),
            pending: &pending,
            active: &active,
            id: "nav-1".to_owned(),
            resolved: false,
        });
        assert_eq!(
            sink.events(),
            vec![(
                "automation-ui-navigation-cancelled".to_owned(),
                json!({"requestId":"nav-1"})
            )]
        );
        assert!(active.lock().unwrap().is_none());
    }

    #[test]
    fn resolved_search_ui_guard_emits_nothing_and_unresolved_emits_cancel() {
        let sink = crate::app_context::RecordingEventSink::new();
        let pending = Mutex::new(HashMap::new());
        let active = Mutex::new(None);
        drop(PendingSearchUiGuard {
            events: Some(sink.as_ref()),
            pending: &pending,
            active: &active,
            id: "s1".to_owned(),
            resolved: true,
        });
        assert!(sink.events().is_empty());
        drop(PendingSearchUiGuard {
            events: Some(sink.as_ref()),
            pending: &pending,
            active: &active,
            id: "s2".to_owned(),
            resolved: false,
        });
        assert_eq!(
            sink.events(),
            vec![(
                "automation-search-ui-cancelled".to_owned(),
                json!({"requestId":"s2"})
            )]
        );
    }

    #[test]
    fn try_emit_serializes_unit_and_reports_payload() {
        let sink = crate::app_context::RecordingEventSink::new();
        crate::app_context::try_emit(sink.as_ref(), "youtube-support-changed", ()).unwrap();
        crate::app_context::try_emit(
            sink.as_ref(),
            "automation-library-changed",
            json!({"trackId":"t"}),
        )
        .unwrap();
        assert_eq!(
            sink.events(),
            vec![
                ("youtube-support-changed".to_owned(), Value::Null),
                (
                    "automation-library-changed".to_owned(),
                    json!({"trackId":"t"})
                )
            ]
        );
    }

    #[test]
    fn playback_diagnostics_pages_filter_exact_operation_ids_and_keep_full_exports() {
        let fixture = || {
            serde_json::from_value(json!({
                "schemaVersion":1,
                "status":{"enabled":true,"eventCount":3,"maxEvents":2000,"droppedEvents":0},
                "events":[
                    {"resolutionId":"resolution-a","nativeOperationId":"play-a","atUnixMs":1,"elapsedMs":10,
                        "phase":"resolution_start","provider":"youtube","details":{"eligible":1}},
                    {"resolutionId":"resolution-b","nativeOperationId":"play-b","atUnixMs":2,"elapsedMs":20,
                        "phase":"resolution_start","provider":"youtube","details":{}},
                    {"resolutionId":"resolution-a","nativeSeekOperationId":"play-a","atUnixMs":3,"elapsedMs":30,
                        "phase":"decoder_end","provider":"youtube","details":{"durationMs":30}}
                ],
                "nativePlayback":[
                    {"sequence":1,"atUnixMs":1,"elapsedMs":1,"moment":"snapshot","playback":{"operationId":"play-b"}},
                    {"sequence":2,"atUnixMs":3,"elapsedMs":3,"moment":"snapshot","playback":{"seekOperationId":"play-a"}}
                ]
            }))
            .unwrap()
        };
        let full = playback_diagnostics_report(&json!({}), fixture).unwrap();
        assert_eq!(full["events"].as_array().unwrap().len(), 3);
        assert_eq!(full["events"][0]["details"]["eligible"], 1);
        assert!(full.get("page").is_none());

        let recent =
            playback_diagnostics_report(&json!({"operationId":"play-a","limit":1}), fixture)
                .unwrap();
        assert_eq!(recent["events"][0]["phase"], "decoder_end");
        assert_eq!(recent["events"][0]["details"], json!({}));
        assert_eq!(recent["nativePlayback"][0]["sequence"], 2);
        assert_eq!(recent["page"]["nextOffset"], 1);
        assert_eq!(recent["page"]["eventTotal"], 2);

        let older = playback_diagnostics_report(
            &json!({"operationId":"play-a","limit":1,"offset":1,"includeDetails":true}),
            fixture,
        )
        .unwrap();
        assert_eq!(older["events"][0]["details"]["eligible"], 1);
        assert_eq!(older["nativePlayback"], json!([]));
        assert!(older["page"]["nextOffset"].is_null());
        for input in [
            json!({"limit":101}),
            json!({"offset":2001}),
            json!({"operationId":"play a"}),
            json!({"unknown":true}),
            json!([]),
        ] {
            assert!(playback_diagnostics_report(&input, || panic!(
                "invalid inputs must not read the buffer"
            ))
            .is_err());
        }
    }

    #[test]
    fn compact_status_preserves_default_full_and_bounds_serialized_summary() {
        for args in [Value::Null, json!({}), json!({"detail":"full"})] {
            assert!(!app_status_summary_requested(&args).unwrap());
        }
        assert!(app_status_summary_requested(&json!({"detail":"summary"})).unwrap());
        for args in [
            json!({"detail":null}),
            json!({"detail":"invalid"}),
            json!({"other":true}),
        ] {
            assert!(app_status_summary_requested(&args).is_err());
        }
        let state = json!({"status":"playing","revision":15,"queueTotal":700,
            "track":{"id":"youtube:source","title":"💿".repeat(300),"artist":"音".repeat(300),
                "provenance":{"private":true}, "localPath":"/home/user/private.wav"},
            "position":12.5,"duration":235.0,"queue":[{"secret":"must not appear"}]});
        let summary = compact_app_status(&state, true, false, 3, 2);
        assert_eq!(summary["currentTrack"]["id"], "youtube:source");
        assert_eq!(summary["currentTrack"]["position"], 12.5);
        assert_eq!(summary["currentTrack"]["duration"], 235.0);
        assert_eq!(summary["queueLength"], 700);
        assert_eq!(summary["revision"], 15);
        assert_eq!(
            summary["providerSignedIn"],
            json!({"spotify":true,"youtube":false})
        );
        assert_eq!(summary["activeJobs"], json!({"downloads":3,"analysis":2}));
        let bytes = serde_json::to_string(&summary).unwrap();
        assert!(bytes.len() <= 2048);
        assert!(!bytes.contains("private") && !bytes.contains("secret"));
    }

    #[test]
    fn failure_explanation_binds_exact_owners_and_uses_only_diagnostic_evidence() {
        let fixture = || {
            serde_json::from_value(json!({
            "schemaVersion":1,"status":{"enabled":true,"eventCount":4,"maxEvents":2000,"droppedEvents":0},
            "events":[
                {"resolutionId":"r","nativeOperationId":"old","atUnixMs":1,"elapsedMs":1,"phase":"extract_and_validate_start","provider":"youtube","details":{"sourceFingerprint":"other-operation"}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":2,"elapsedMs":30,"phase":"candidate_gate_evidence_rows","provider":"youtube","details":{"rows":[{"accepted":false,"gate":"rejected","sharedAction":"reject","sharedReasons":["titleConflict"],"sourcePageUrl":"https://www.youtube.com/watch?v=abcdefghijk","path":"/home/private/track"}]}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":3,"elapsedMs":40,"phase":"resolved_recording_assessment","provider":"youtube","details":{"sharedAction":"reject","sharedReasons":["artistConflict"]}},
                {"resolutionId":"r","nativeOperationId":"play-a","atUnixMs":4,"elapsedMs":45,"phase":"resolution_end","provider":"youtube","details":{"ok":false,"category":"recording_identity_mismatch"}}
            ],
            "nativePlayback":[{"sequence":1,"atUnixMs":4,"elapsedMs":46,"moment":"snapshot","playback":{"operationId":"play-a","entryId":"failed-entry","status":"failed","startupBudgetMs":20000,"requestElapsedMs":45}}]
        })).unwrap()
        };
        let current = json!({"status":"failed","diagnostics":{"operationId":"new-operation",
            "lastSourceFailure":{"reason":"wrong owner"},"recentTrackFailures":[{"entryId":"failed-entry",
                "operationId":"play-a","reason":"Could not verify recording at /home/private/audio"}]}});
        let by_operation = explain_playback_failure(
            PlaybackFailureSelector::Operation("play-a"),
            &current,
            fixture(),
        );
        let by_history = explain_playback_failure(
            PlaybackFailureSelector::HistoryEntry("failed-entry"),
            &current,
            fixture(),
        );
        assert_eq!(
            by_operation["terminalReasonCode"],
            "recording_identity_mismatch"
        );
        assert_eq!(by_history["operationId"], "play-a");
        assert_eq!(by_history["budgetMs"], 20000);
        assert_eq!(by_history["elapsedMs"], 45);
        assert_eq!(
            by_history["candidatesTried"][0]["reasons"],
            json!(["titleConflict"])
        );
        assert_eq!(
            by_history["candidatesTried"][1]["reasons"],
            json!(["artistConflict"])
        );
        assert!(!by_history.to_string().contains("private"));
        assert!(!by_history.to_string().contains("wrong owner"));
        assert!(!by_history.to_string().contains("other-operation"));
        assert_eq!(
            explain_playback_failure(
                PlaybackFailureSelector::HistoryEntry("unbound"),
                &current,
                fixture()
            )["status"],
            "evidence_unavailable"
        );
        for invalid in [
            json!({}),
            json!({"operationId":"a","historyEntryId":"b"}),
            json!({"operationId":"/private"}),
        ] {
            assert!(playback_failure_selector(&invalid).is_err());
        }
        assert!(matches!(
            playback_failure_selector(
                &json!({"operationId":"preparation:search-result:123e4567-e89b-42d3-a456-426614174000"})
            ),
            Ok(PlaybackFailureSelector::Operation(_))
        ));
        assert!(playback_failure_selector(&json!({"historyEntryId":"a:b"})).is_err());
        let tools = tool_definitions();
        let tool = tools
            .iter()
            .find(|row| row["name"] == "explain_playback_failure")
            .unwrap();
        assert_eq!(tool["scope"], "read");
        assert_eq!(tool["inputSchema"]["oneOf"].as_array().unwrap().len(), 2);
        assert_eq!(tool_scope("explain_playback_failure"), Some("read"));
    }

    #[test]
    fn recent_failures_tool_and_compact_playback_controls_are_registered() {
        let tools = tool_definitions();
        let failures = tools
            .iter()
            .find(|row| row["name"] == "list_recent_failures")
            .unwrap();
        assert_eq!(failures["scope"], "read");
        assert_eq!(tool_scope("list_recent_failures"), Some("read"));
        assert_eq!(
            failures["inputSchema"]["properties"]["limit"]["maximum"],
            200
        );
        for name in ["pause_playback", "resume_playback"] {
            let tool = tools.iter().find(|row| row["name"] == name).unwrap();
            assert!(tool["inputSchema"]["properties"]["detail"].is_object());
        }
        assert_eq!(playback_detail_full(&json!({})).unwrap(), false);
        assert_eq!(playback_detail_full(&Value::Null).unwrap(), false);
        assert_eq!(
            playback_detail_full(&json!({"detail":"full"})).unwrap(),
            true
        );
        assert!(playback_detail_full(&json!({"detail":"x"})).is_err());
        let state = json!({"status":"paused","position":12.5,"trackId":"t1",
            "track":{"title":"Song"},"currentIndex":3,"queueTotal":900,
            "queue":[{"id":"a"},{"id":"b"}],"queueUndo":{"token":"u"}});
        let summary = compact_playback_summary(&state);
        assert_eq!(summary["status"], "paused");
        assert_eq!(summary["title"], "Song");
        assert_eq!(summary["currentIndex"], 3);
        assert_eq!(summary["queueTotal"], 900);
        assert_eq!(summary["queueUndo"]["token"], "u");
        assert!(summary.get("queue").is_none());
    }

    #[test]
    fn wait_requests_are_bounded_and_use_public_playback_conditions() {
        for condition in [
            json!({"type":"playbackState","state":"stopped"}),
            json!({"type":"operationTerminal","operationId":"123e4567-e89b-42d3-a456-426614174000"}),
            json!({"type":"downloadJob","jobId":"123e4567-e89b-42d3-a456-426614174000"}),
            json!({"type":"analysisIdle"}),
        ] {
            assert!(parse_wait_request(json!({"condition":condition,"timeoutMs":60000})).is_ok());
        }
        assert!(
            parse_wait_request(json!({"condition":{"type":"analysisIdle"},"timeoutMs":60001}))
                .is_err()
        );
        assert!(parse_wait_request(
            json!({"condition":{"type":"playbackState","state":"idle"},"timeoutMs":1})
        )
        .is_err());
        assert!(parse_wait_request(
            json!({"condition":{"type":"analysisIdle","jobId":"x"},"timeoutMs":1})
        )
        .is_err());
        assert_eq!(
            observed_wait_playback_state(&json!({"status":"idle","playerMessage":"Stopped"})),
            "stopped"
        );
        assert_eq!(
            observed_wait_playback_state(&json!({"status":"idle"})),
            "idle"
        );
        assert_eq!(tool_scope("wait_for"), Some("read"));
        assert_eq!(tool_scope("get_capabilities"), Some("read"));
    }

    #[tokio::test]
    async fn wait_observes_once_on_zero_timeout_and_returns_the_matching_state() {
        let mut calls = 0;
        let timed_out = wait_for_observation(0, || {
            calls += 1;
            Ok((json!({"status":"idle"}), false))
        })
        .await
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(timed_out["timedOut"], true);
        assert_eq!(timed_out["state"]["status"], "idle");
        let matched = wait_for_observation(500, || Ok((json!({"status":"playing"}), true)))
            .await
            .unwrap();
        assert_eq!(matched["matched"], true);
        assert_eq!(matched["state"]["status"], "playing");
    }

    #[test]
    fn read_only_credential_cannot_call_control_or_manage_tools() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer read-token".parse().unwrap());
        let scope = automation_credential_scope(&headers, "full-token", "read-token").unwrap();
        assert_eq!(scope, AutomationCredentialScope::ReadOnly);
        assert!(scope.allows(tool_scope("wait_for")));
        for tool in tool_definitions()
            .iter()
            .filter(|tool| tool["scope"] != "read")
        {
            assert!(!scope.allows(tool_scope(tool["name"].as_str().unwrap())));
        }
        assert!(!scope.allows(tool_scope("unknown-tool")));
        headers.insert("origin", "https://example.invalid".parse().unwrap());
        assert_eq!(
            automation_credential_scope(&headers, "full-token", "read-token"),
            None
        );
    }

    fn release_download_arguments() -> Value {
        json!({
            "operationId":"123e4567-e89b-42d3-a456-426614174000",
            "catalogArtist":{"provider":"musicbrainz","id":"123e4567-e89b-12d3-a456-426614174111"},
            "catalogRelease":{"provider":"musicbrainz","id":"123e4567-e89b-12d3-a456-426614174222"},
            "releaseRevision":"2:deadbeef"
        })
    }

    #[test]
    fn bandcamp_release_navigation_requires_native_origin_and_typed_item_id() {
        let mut arguments = json!({
            "catalogArtist":{"provider":"bandcamp","id":"https://artist.bandcamp.com"},
            "catalogRelease":{"provider":"bandcamp","id":"album:42"}
        });
        assert_eq!(
            parse_ui_navigation_request(&arguments).unwrap().kind(),
            "catalog_release"
        );
        for id in [
            "42",
            "album:042",
            "release:42",
            "track:18446744073709551616",
        ] {
            arguments["catalogRelease"]["id"] = json!(id);
            assert!(parse_ui_navigation_request(&arguments).is_err());
        }
        arguments["catalogRelease"]["id"] = json!("track:42");
        arguments["catalogArtist"]["id"] = json!("https://artist.example");
        assert!(parse_ui_navigation_request(&arguments).is_err());
    }

    #[test]
    fn catalog_release_download_scope_schema_and_operation_receipts_are_bounded() {
        assert_eq!(
            tool_scope("download_loaded_catalog_release_album"),
            Some("manage")
        );
        assert_eq!(
            tool_scope("get_catalog_release_download_status"),
            Some("read")
        );
        let tools = tool_definitions();
        let start = tools
            .iter()
            .find(|tool| tool["name"] == "download_loaded_catalog_release_album")
            .unwrap();
        let status = tools
            .iter()
            .find(|tool| tool["name"] == "get_catalog_release_download_status")
            .unwrap();
        assert_eq!(start["scope"], "manage");
        assert_eq!(status["scope"], "read");
        assert_eq!(start["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            start["inputSchema"]["properties"]["catalogArtist"]["additionalProperties"],
            false
        );
        assert_eq!(
            start["inputSchema"]["properties"]["releaseRevision"]["pattern"],
            "^[1-9][0-9]{0,2}:[0-9a-f]{8}$"
        );
        assert_eq!(status["inputSchema"]["additionalProperties"], false);

        let args = release_download_arguments();
        let exact_navigation = parse_ui_navigation_request(
            &json!({"catalogArtist":args["catalogArtist"],"catalogRelease":args["catalogRelease"]}),
        )
        .unwrap();
        assert_eq!(exact_navigation.kind(), "catalog_release");
        let (id, request) = prepare_release_download_request(&args).unwrap();
        let mut registry = HashMap::new();
        let (first, started) =
            register_release_download_operation(&mut registry, &id, request.clone()).unwrap();
        assert!(started);
        assert_eq!(first["status"], "accepted");
        let (retry, started) =
            register_release_download_operation(&mut registry, &id, request.clone()).unwrap();
        assert!(!started);
        assert_eq!(retry, first);

        let mut soulseek_args = args.clone();
        soulseek_args["sourceProviderId"] = json!("slskd");
        let (_, soulseek_request) = prepare_release_download_request(&soulseek_args).unwrap();
        assert_eq!(soulseek_request["sourceProviderId"], "slskd");
        assert!(register_release_download_operation(&mut registry, &id, soulseek_request).is_err());
        let mut bandcamp_args = args.clone();
        bandcamp_args["sourceProviderId"] = json!("bandcamp");
        let (_, bandcamp_request) = prepare_release_download_request(&bandcamp_args).unwrap();
        assert_eq!(bandcamp_request["sourceProviderId"], "bandcamp");
        assert!(register_release_download_operation(&mut registry, &id, bandcamp_request).is_err());
        assert!(
            start["inputSchema"]["properties"]["sourceProviderId"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("bandcamp"))
        );
        for invalid in [json!("spotify"), json!(null), json!(true)] {
            soulseek_args["sourceProviderId"] = invalid;
            assert!(prepare_release_download_request(&soulseek_args).is_err());
        }

        let mut changed_revision = request.clone();
        changed_revision["releaseRevision"] = json!("2:feedface");
        assert!(register_release_download_operation(&mut registry, &id, changed_revision).is_err());
        let mut wrong_revision = args.clone();
        wrong_revision["releaseRevision"] = json!("0:deadbeef");
        assert!(prepare_release_download_request(&wrong_revision).is_err());
        let mut mismatched_provider = args.clone();
        mismatched_provider["catalogRelease"]["provider"] = json!("discogs");
        assert!(prepare_release_download_request(&mismatched_provider).is_err());
        assert!(parse_ui_navigation_request(&json!({"catalogArtist":args["catalogArtist"],"catalogRelease":mismatched_provider["catalogRelease"]})).is_err());
        let mut extra_identity = args.clone();
        extra_identity["catalogArtist"]["unexpected"] = json!("ignored");
        assert!(prepare_release_download_request(&extra_identity).is_err());
        let mut unknown = args.clone();
        unknown["extra"] = json!(true);
        assert!(prepare_release_download_request(&unknown).is_err());
        assert!(parse_release_download_operation_id(
            &json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","extra":true})
        )
        .is_err());

        let mut full_registry = HashMap::new();
        for index in 0..MAX_RELEASE_DOWNLOAD_OPERATIONS {
            let id = format!("00000000-0000-4000-8000-{index:012x}");
            full_registry.insert(id, json!({"status":"accepted","request":null}));
        }
        let new_id = "123e4567-e89b-42d3-a456-426614174999";
        assert!(
            register_release_download_operation(&mut full_registry, new_id, request.clone())
                .is_err()
        );
        let retained_id = "00000000-0000-4000-8000-000000000000";
        assert!(full_registry.contains_key(retained_id));

        let raw = json!({"status":"completed","requestedCount":2,"completedCount":2,
            "queuedJobs":[{"index":0,"trackId":"safe-track","jobId":"123e4567-e89b-42d3-a456-426614174333","sourceUrl":"https://signed.example/token"}],
            "skipped":[],"failed":[{"index":1,"trackId":"other-track","reason":"https://signed.example/private?token=secret"}]});
        let receipt = sanitize_release_download_receipt(&raw).unwrap();
        assert_eq!(receipt["processedCount"], 2);
        assert_eq!(receipt["completionScope"], "selectionAndEnqueue");
        assert_eq!(receipt["queuedJobs"].as_array().unwrap().len(), 1);
        assert!(receipt.to_string().find("signed.example").is_none());
        assert!(receipt.to_string().find("token=secret").is_none());
        assert!(sanitize_release_download_receipt(&json!({"status":"failed","requestedCount":1,"completedCount":0,
            "queuedJobs":[{"index":0,"trackId":"x","jobId":"123e4567-e89b-42d3-a456-426614174333"}],"skipped":[],"failed":[]})).is_err());
        assert!(registry.len() <= MAX_RELEASE_DOWNLOAD_OPERATIONS);
    }

    #[test]
    fn bandcamp_catalog_download_binds_to_native_artist_origin_and_typed_release() {
        let mut arguments = release_download_arguments();
        arguments["catalogArtist"] =
            json!({"provider":"bandcamp","id":"https://artist.bandcamp.com"});
        arguments["catalogRelease"] = json!({"provider":"bandcamp","id":"album:42"});
        arguments["sourceProviderId"] = json!("bandcamp");
        let (_, request) = prepare_release_download_request(&arguments).unwrap();
        assert_eq!(request["catalogArtist"], arguments["catalogArtist"]);
        assert_eq!(request["catalogRelease"], arguments["catalogRelease"]);
        for invalid in ["42", "album:042", "track:0", "album:18446744073709551616"] {
            arguments["catalogRelease"]["id"] = json!(invalid);
            assert!(prepare_release_download_request(&arguments).is_err());
        }
        arguments["catalogRelease"]["id"] = json!("track:42");
        assert!(prepare_release_download_request(&arguments).is_ok());
        for invalid in [
            "https://daily.bandcamp.com",
            "https://artist.example.test",
            "https://artist.bandcamp.com/music",
            "https://artist.bandcamp.com?query=1",
        ] {
            arguments["catalogArtist"]["id"] = json!(invalid);
            assert!(prepare_release_download_request(&arguments).is_err());
        }
    }

    #[test]
    fn local_playlist_download_requires_exact_revision_and_is_idempotent() {
        let args = json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","collectionId":"playlist-abc","collectionRevision":"13:deadbeef"});
        let (id, request) = prepare_local_playlist_download_request(&args).unwrap();
        let mut operations = HashMap::new();
        let (first, is_new) =
            register_release_download_operation(&mut operations, &id, request.clone()).unwrap();
        assert!(is_new);
        let (again, is_new) =
            register_release_download_operation(&mut operations, &id, request).unwrap();
        assert!(!is_new);
        assert_eq!(first, again);
        let changed = json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","collectionId":"playlist-abc","collectionRevision":"13:feedbeef"});
        let (_, changed_request) = prepare_local_playlist_download_request(&changed).unwrap();
        assert!(
            register_release_download_operation(&mut operations, &id, changed_request).is_err()
        );
        for invalid in [
            json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","collectionId":"favorites","collectionRevision":"13:deadbeef"}),
            json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","collectionId":"playlist-abc","collectionRevision":"0:deadbeef"}),
            json!({"operationId":"123e4567-e89b-42d3-a456-426614174000","collectionId":"playlist-abc","collectionRevision":"13:DEADBEEF"}),
        ] {
            assert!(prepare_local_playlist_download_request(&invalid).is_err());
        }
        assert_eq!(tool_scope("download_loaded_local_playlist"), Some("manage"));
        assert_eq!(
            tool_scope("get_local_playlist_download_status"),
            Some("read")
        );
    }

    #[test]
    fn local_playlist_navigation_revision_allows_large_self_consistent_counts() {
        assert!(validate_playlist_navigation_revision("10000:deadbeef", 10_000).is_ok());
        assert!(validate_playlist_navigation_revision("0:00000000", 0).is_ok());
        assert!(validate_playlist_navigation_revision("10000:deadbeef", 9_999).is_err());
        assert!(validate_playlist_navigation_revision("100001:deadbeef", 100_001).is_err());
        assert!(validate_playlist_navigation_revision("10000:DEADBEEF", 10_000).is_err());
        assert!(validate_playlist_navigation_revision("not-a-revision", 10_000).is_err());

        let args = |count: usize| {
            json!({"operationId":"123e4567-e89b-42d3-a456-426614174000",
                "collectionId":"playlist-abc","collectionRevision":format!("{count}:deadbeef")})
        };
        assert!(prepare_local_playlist_download_request(&args(500)).is_ok());
        assert!(prepare_local_playlist_download_request(&args(501)).is_err());
        assert!(prepare_local_playlist_download_request(&args(10_000)).is_err());
    }

    #[test]
    fn app_status_exposes_only_the_serialized_matching_level() {
        let mut settings = Settings::default();
        settings.music_directory = "/private/music-folder".into();
        settings.yt_dlp_path = "/private/bin/yt-dlp".into();
        for (level, expected) in [
            (crate::recording_match::MatchLevel::Exact, "exact"),
            (crate::recording_match::MatchLevel::Balanced, "balanced"),
            (crate::recording_match::MatchLevel::Flexible, "flexible"),
        ] {
            settings.matching_level = level;
            let mut status = json!({"running":true});
            insert_automation_matching_level(&mut status, &settings);
            assert_eq!(status, json!({"running":true,"matchingLevel":expected}));
            assert!(status.to_string().find("private").is_none());
            assert!(status.get("settings").is_none());
            assert!(status.get("credentials").is_none());
        }
    }

    #[test]
    fn automation_errors_keep_messages_and_expose_stable_retry_contract() {
        let timeout = ToolError {
            code: "TIMEOUT",
            message: "Request timed out".into(),
        };
        let read = timeout.response(Some("get_app_status"));
        assert_eq!(
            read,
            json!({
                "content":[{"type":"text","text":"Request timed out"}],
                "structuredContent":{"error":{
                    "code":"TIMEOUT","message":"Request timed out","retryable":true,
                    "details":{"tool":"get_app_status"}
                }},
                "isError":true
            })
        );
        let mutation = timeout.response(Some("create_playlist"));
        assert_eq!(mutation["structuredContent"]["error"]["retryable"], false);
        let bad = ToolError::bad("invalid wire arguments").response(Some("supplied name"));
        assert_eq!(
            bad["structuredContent"]["error"],
            json!({
                "code":"INVALID_ARGUMENT","message":"invalid wire arguments","retryable":false,"details":{}
            })
        );
        let stale = ToolError {
            code: "STALE_QUEUE_UI",
            message: "refresh and retry".into(),
        }
        .response(None);
        assert_eq!(
            stale["structuredContent"]["error"]["details"],
            json!({"requiresRefresh":true})
        );
        assert_eq!(stale["structuredContent"]["error"]["retryable"], false);
    }

    #[test]
    fn dry_run_contract_marks_only_the_four_supported_manage_actions() {
        assert!(!dry_run_requested(&json!({})).unwrap());
        assert!(dry_run_requested(&json!({"dryRun":true})).unwrap());
        assert!(!dry_run_requested(&json!({"dryRun":false})).unwrap());
        assert!(dry_run_requested(&json!({"dryRun":"true"})).is_err());
        let tools = tool_definitions();
        let offered: std::collections::BTreeSet<_> = tools
            .iter()
            .filter(|tool| tool["inputSchema"]["properties"]["dryRun"]["type"] == "boolean")
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for name in [
            "set_download_layout",
            "add_tracks_to_playlist",
            "create_playlist",
            "retry_download",
        ] {
            assert!(offered.contains(name));
        }
        assert!(!offered.contains("cancel_download"));
        assert_eq!(
            planned_change("create_playlist", json!({"name":"New playlist"})),
            json!({
                "dryRun":true,"operation":"create_playlist","planned":{"name":"New playlist"}
            })
        );
    }

    #[test]
    fn dry_run_playlist_additions_preserve_rows_and_dedupe_recordings() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("dry-run.sqlite")).unwrap();
        let playlist = store.create_collection("Existing").unwrap();
        let track = |id: &str| Track {
            id: format!("catalog:{id}"),
            provider: "catalog".into(),
            provider_id: id.into(),
            title: id.into(),
            ..Track::default()
        };
        let present = track("present");
        let absent = track("absent");
        let alias = track("alias");
        for entry in [&present, &absent, &alias] {
            store.save_track(entry).unwrap();
        }
        store
            .add_to_collection(&playlist.id, std::slice::from_ref(&present))
            .unwrap();
        store
            .merge_recordings(&absent.id, std::slice::from_ref(&alias.id))
            .unwrap();
        let entries = [present.clone(), absent.clone(), alias];
        assert_eq!(
            playlist_dry_run_additions(&store, &playlist.id, &entries, None).unwrap(),
            [absent.id.clone()]
        );
        assert_eq!(
            playlist_dry_run_additions(
                &store,
                &playlist.id,
                &entries,
                Some(std::slice::from_ref(&absent))
            )
            .unwrap(),
            [present.id]
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&playlist.id))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(store.list_collections().unwrap().len(), 1);
    }

    #[test]
    fn startup_timings_keep_only_bounded_named_numbers() {
        let safe = sanitize_startup_timings(&json!({
            "shell.interactive": 812.4, "ipc.slow.list_tracks_page": 40, "bad key": 1,
            "/private/path": 2, "negative": -1, "text": "secret", "huge": 1e12
        }))
        .unwrap();
        assert_eq!(
            safe,
            json!({"shell.interactive": 812.0, "ipc.slow.list_tracks_page": 40.0})
        );
        assert!(sanitize_startup_timings(&json!([1, 2])).is_none());
        assert!(sanitize_startup_timings(&json!({"text": "secret"})).is_none());
    }

    #[test]
    fn search_control_completions_are_bounded_and_action_typed() {
        let revision = "123e4567-e89b-12d3-a456-426614174000";
        let row = json!({"occurrenceToken":"123e4567-e89b-12d3-a456-426614174001","sourceId":"youtube","title":"Song","artist":"Artist","durationSeconds":120,"secret":"test-fixture-credential-7f3a9c1d02"});
        let inspect = json!({"status":"ready","revision":revision,"query":"song","queryInputPending":false,"mode":"online","sourceId":"youtube","kind":"tracks","continueSearch":false,"total":1,"offset":0,"hasMore":true,"collecting":false,"rows":[row],"secret":"test-fixture-credential-7f3a9c1d02"});
        let safe = sanitize_search_control_result("inspect", &inspect).unwrap();
        assert_eq!(safe["rows"][0].as_object().unwrap().len(), 5);
        assert!(safe.get("secret").is_none());
        let mut failed_source = inspect.clone();
        failed_source["unavailableSourceIds"] = json!(["youtube"]);
        let inspected = sanitize_search_control_result("inspect", &failed_source).unwrap();
        assert_eq!(inspected["unavailableSourceIds"], json!(["youtube"]));
        for invalid in [
            json!(["youtube", "youtube"]),
            json!(["spotify"]),
            json!(["all"]),
            json!(["internal error"]),
        ] {
            failed_source["unavailableSourceIds"] = invalid;
            assert!(sanitize_search_control_result("inspect", &failed_source).is_err());
        }
        assert!(sanitize_search_control_result("play", &inspect).is_err());
        let mut oversized = inspect.clone();
        oversized["rows"] = json!(vec![
            json!({"occurrenceToken":"123e4567-e89b-12d3-a456-426614174001","sourceId":"youtube","title":"Song","artist":"Artist","durationSeconds":120});
            201
        ]);
        assert!(sanitize_search_control_result("inspect", &oversized).is_err());
        let mut bad_title = inspect.clone();
        bad_title["rows"][0]["title"] = json!("t".repeat(301));
        assert!(sanitize_search_control_result("inspect", &bad_title).is_err());
        let mut bad_duration = inspect.clone();
        bad_duration["rows"][0]["durationSeconds"] = json!(0);
        assert!(sanitize_search_control_result("inspect", &bad_duration).is_err());
        let mut unicode = inspect.clone();
        unicode["query"] = json!("界".repeat(166));
        unicode["rows"][0]["title"] = json!("🎵".repeat(75));
        assert!(sanitize_search_control_result("inspect", &unicode).is_ok());
        unicode["query"] = json!("界".repeat(167));
        assert!(sanitize_search_control_result("inspect", &unicode).is_err());
        assert_eq!(
            sanitize_search_control_result(
                "set_continue",
                &json!({"status":"complete","revision":revision,"enabled":true,"extra":1})
            )
            .unwrap(),
            json!({"status":"complete","revision":revision,"enabled":true})
        );
        assert_eq!(
            sanitize_search_control_result(
                "play",
                &json!({"status":"dispatched","revision":revision,"sourceId":"youtube","secret":1})
            )
            .unwrap(),
            json!({"status":"dispatched","revision":revision,"sourceId":"youtube"})
        );
        assert!(
            sanitize_search_control_result("play", &json!({"status":"failed","secret":1})).is_err()
        );
        assert_eq!(
            sanitize_search_control_result("play", &json!({"status":"expired","secret":1}))
                .unwrap(),
            json!({"status":"expired"})
        );
        assert_eq!(tool_scope("inspect_search_ui"), Some("read"));
        assert_eq!(tool_scope("set_search_continuation"), Some("control"));
        assert_eq!(tool_scope("play_search_result"), Some("control"));
    }
    #[test]
    fn search_card_controls_enforce_scope_bounds_and_exact_destination_kinds() {
        let revision = "123e4567-e89b-12d3-a456-426614174000";
        let token = "123e4567-e89b-12d3-a456-426614174001";
        assert_eq!(tool_scope("inspect_search_cards"), Some("read"));
        assert_eq!(tool_scope("open_search_card"), Some("control"));
        assert_eq!(
            parse_search_control_arguments("inspect_cards", &json!({"offset":1,"limit":200}))
                .unwrap(),
            json!({"action":"inspect_cards","offset":1,"limit":200})
        );
        assert!(parse_search_control_arguments("inspect_cards", &json!({"limit":201})).is_err());
        assert_eq!(
            parse_search_control_arguments(
                "open_card",
                &json!({"revision":revision,"cardToken":token})
            )
            .unwrap(),
            json!({"action":"open_card","revision":revision,"cardToken":token})
        );
        for invalid in [
            json!({"revision":revision,"occurrenceToken":token}),
            json!({"revision":revision,"cardToken":"untrusted"}),
            json!({"revision":revision,"cardToken":token,"url":"https://example.com/"}),
        ] {
            assert!(parse_search_control_arguments("open_card", &invalid).is_err());
        }

        let inspection = json!({
            "status":"ready","revision":revision,"total":2,"offset":0,"observedAtMs":90,
            "query":"private","cards":[{"cardToken":token,"sourceId":"youtube","kind":"channel",
            "title":"Station","url":"https://www.youtube.com/@station","id":"native"}]
        });
        assert_eq!(
            sanitize_search_control_result("inspect_cards", &inspection).unwrap(),
            json!({"status":"ready","revision":revision,"total":2,"offset":0,"hasMore":true,
                "cards":[{"cardToken":token,"sourceId":"youtube","kind":"channel","title":"Station"}]})
        );
        for (field, value) in [
            ("title", json!("x".repeat(301))),
            ("sourceId", json!("spotify")),
            ("kind", json!("profile")),
        ] {
            let mut invalid = inspection.clone();
            invalid["cards"][0][field] = value;
            assert!(sanitize_search_control_result("inspect_cards", &invalid).is_err());
        }
        assert!(!search_control_completion_expired(
            "inspect_cards",
            &inspection,
            100,
            101
        ));
        let mut merged = inspection.clone();
        merged["groupTotal"] = json!(1);
        merged["groups"] = json!([{
            "kind":"artist","title":"The Strokes","memberCount":2,
            "members":[
                {"sourceId":"musicbrainz","title":"The Strokes","subtitle":"","privateId":"opaque"},
                {"sourceId":"youtube-music","title":"The Strokes","subtitle":"Artist"}
            ]
        }]);
        let checked = sanitize_search_control_result("inspect_cards", &merged).unwrap();
        assert_eq!(checked["groupsHaveMore"], false);
        assert!(checked["groups"][0]["members"][0]
            .get("privateId")
            .is_none());
        merged["groups"][0]["members"][1]["sourceId"] = json!("merged");
        let degraded = sanitize_search_control_result("inspect_cards", &merged).unwrap();
        assert_eq!(degraded["groupsError"], "invalid_group_membership");
        assert_eq!(degraded["cards"], checked["cards"]);
        let dispatch = json!({"status":"dispatched","revision":revision,"sourceId":"spotify",
            "kind":"playlist","dispatchedAtMs":100,"url":"https://open.spotify.com/playlist/example"});
        assert_eq!(
            sanitize_search_control_result("open_card", &dispatch).unwrap(),
            json!({"status":"dispatched","revision":revision,"sourceId":"spotify","kind":"playlist"})
        );
        assert!(search_control_completion_expired(
            "open_card",
            &dispatch,
            100,
            101
        ));
        assert!(sanitize_search_control_result("play", &inspection).is_err());
    }

    #[test]
    fn search_control_inputs_reject_unknown_wrong_typed_and_out_of_range_values() {
        assert_eq!(
            parse_search_control_arguments("inspect", &json!({"offset":1,"limit":200})).unwrap(),
            json!({"action":"inspect","offset":1,"limit":200})
        );
        for invalid in [
            json!({"offset":"1"}),
            json!({"offset":1_000_001}),
            json!({"limit":0}),
            json!({"unknown":true}),
            json!(null),
        ] {
            assert!(
                parse_search_control_arguments("inspect", &invalid).is_err(),
                "accepted {invalid}"
            );
        }
        assert!(parse_search_control_arguments(
            "set_continue",
            &json!({"revision":"123e4567-e89b-12d3-a456-426614174000","enabled":true,"extra":1})
        )
        .is_err());
        assert!(parse_search_control_arguments(
            "set_continue",
            &json!({"revision":"123e4567-e89b-12d3-a456-426614174000","enabled":"true"})
        )
        .is_err());
        assert!(parse_search_control_arguments(
            "play",
            &json!({"revision":"bad","occurrenceToken":"123e4567-e89b-12d3-a456-426614174000"})
        )
        .is_err());
        assert!(parse_search_control_arguments("play", &json!({"revision":"123456789012345678901234567890123456","occurrenceToken":"123e4567-e89b-12d3-a456-426614174000"})).is_err());
        assert!(!search_control_expired(5000, 4999));
        assert!(search_control_expired(5000, 5000));
        let dispatched_before_deadline = json!({"status":"dispatched","dispatchedAtMs":4999});
        assert!(!search_control_completion_expired(
            "play",
            &dispatched_before_deadline,
            5000,
            5001
        ));
        assert!(search_control_completion_expired(
            "play",
            &json!({"status":"dispatched","dispatchedAtMs":5000}),
            5000,
            5000
        ));
        assert!(search_control_completion_expired(
            "play",
            &json!({"status":"dispatched"}),
            5000,
            4999
        ));
    }

    fn queued_publication_fixture() -> (crate::queued_playback::Registry<Value>, Value, Value) {
        let mut registry = crate::queued_playback::Registry::new(4);
        registry
            .begin(
                "owner".into(),
                "rpc".into(),
                vec!["same".into(), "same".into(), "other".into()],
            )
            .unwrap();
        let receipt = json!({"engine":"webview","trackIds":["same","same","other"],"queueEntryIds":["first","second","third"],"queueRevision":"3:1:2:3:4","acceptedGeneration":5});
        let packet = json!({"protocolVersion":1,"queueUpdate":{"kind":"full"},"failureHistoryUpdate":{"kind":"full"},"failureHistoryRevision":"history-7","queueRevision":"3:1:2:3:4","queueEntryIds":["first","second","third"],"queue":[{"id":"same"},{"id":"same"},{"id":"other"}],"currentIndex":1,"trackId":"same","entryId":"second"});
        (registry, receipt, packet)
    }
    #[test]
    fn queued_acceptance_publishes_before_receipt_and_preserves_history_ack() {
        let (mut registry, receipt, packet) = queued_publication_fixture();
        let mut cached = None;
        let result = accept_queued_projection(
            &mut registry,
            "owner",
            "rpc",
            receipt,
            packet.clone(),
            |full| {
                cached = Some(full);
                json!({"protocolVersion":1,"accepted":true,"failureHistoryRevision":"history-7"})
            },
        );
        assert_eq!(cached, Some(packet));
        assert_eq!(result["accepted"], true);
        assert_eq!(result["playbackAck"]["failureHistoryRevision"], "history-7");
        assert!(registry.get("owner").unwrap().receipt.is_some());
    }
    #[test]
    fn queued_invalid_receipt_or_projection_never_publishes() {
        for (field, value) in [
            ("engine", json!("native")),
            ("trackIds", json!(["same", "other", "same"])),
            ("queueEntryIds", json!(["same", "same", "other"])),
            ("acceptedGeneration", json!(-1)),
        ] {
            let (mut registry, mut receipt, packet) = queued_publication_fixture();
            receipt[field] = value;
            let result =
                accept_queued_projection(&mut registry, "owner", "rpc", receipt, packet, |_| {
                    panic!("invalid receipt must not mutate projection")
                });
            assert_eq!(result["accepted"], false);
            assert!(registry.get("owner").unwrap().receipt.is_none());
        }
        let (mut registry, receipt, mut packet) = queued_publication_fixture();
        packet["queueRevision"] = json!("old-queue");
        assert_eq!(
            accept_queued_projection(&mut registry, "owner", "rpc", receipt, packet, |_| panic!(
                "wrong projection must not publish"
            ))["accepted"],
            false
        );
    }
    #[test]
    fn queued_cancelled_superseded_and_wrong_transport_never_publish() {
        for mode in ["cancelled", "superseded", "wrong_transport"] {
            let (mut registry, receipt, packet) = queued_publication_fixture();
            if mode == "cancelled" {
                registry.cancel("owner").unwrap();
            }
            if mode == "superseded" {
                registry
                    .begin("new".into(), "new-rpc".into(), vec!["other".into()])
                    .unwrap();
            }
            let transport = if mode == "wrong_transport" {
                "stale-rpc"
            } else {
                "rpc"
            };
            assert_eq!(
                accept_queued_projection(
                    &mut registry,
                    "owner",
                    transport,
                    receipt,
                    packet,
                    |_| panic!("obsolete owner must not publish")
                )["accepted"],
                false
            );
        }
    }
    #[test]
    fn queued_stale_publication_can_retry_but_duplicate_receipt_cannot_republish() {
        let (mut registry, receipt, packet) = queued_publication_fixture();
        let stale = accept_queued_projection(
            &mut registry,
            "owner",
            "rpc",
            receipt.clone(),
            packet.clone(),
            |_| json!({"protocolVersion":1,"accepted":false,"needFull":false}),
        );
        assert_eq!(stale["accepted"], false);
        assert_eq!(stale["retryable"], true);
        assert!(registry.get("owner").unwrap().receipt.is_none());
        assert_eq!(
            accept_queued_projection(
                &mut registry,
                "owner",
                "rpc",
                receipt.clone(),
                packet.clone(),
                |_| json!({"protocolVersion":1,"accepted":true,"failureHistoryRevision":"history-7"})
            )["accepted"],
            true
        );
        assert_eq!(
            accept_queued_projection(
                &mut registry,
                "owner",
                "rpc",
                receipt.clone(),
                packet.clone(),
                |_| panic!("idempotent retry must not rewrite projection")
            )["accepted"],
            true
        );
        let mut changed = receipt;
        changed["acceptedGeneration"] = json!(6);
        assert_eq!(
            accept_queued_projection(&mut registry, "owner", "rpc", changed, packet, |_| panic!(
                "mutated receipt must not publish"
            ))["accepted"],
            false
        );
    }

    #[test]
    fn queued_acceptance_requires_full_exact_projection_and_occurrence() {
        let receipt = json!({"trackIds":["same","same","other"],"queueEntryIds":["first","second","third"],"queueRevision":"3:1:2:3:4"});
        let full = json!({"protocolVersion":1,"queueUpdate":{"kind":"full"},"failureHistoryUpdate":{"kind":"full"},"queueRevision":"3:1:2:3:4","queueEntryIds":["first","second","third"],"queue":[{"id":"same"},{"id":"same"},{"id":"other"}],"currentIndex":1,"trackId":"same","entryId":"second"});
        assert!(queued_acceptance_snapshot_matches(&receipt, &full));
        for (field, value) in [
            ("queueRevision", json!("stale")),
            ("queueEntryIds", json!(["second", "first", "third"])),
            ("currentIndex", json!(-1)),
            ("trackId", json!("old-source")),
            ("entryId", json!("first")),
            ("queueUpdate", json!({"kind":"unchanged"})),
            ("failureHistoryUpdate", json!({"kind":"unchanged"})),
        ] {
            let mut wrong = full.clone();
            wrong[field] = value;
            assert!(
                !queued_acceptance_snapshot_matches(&receipt, &wrong),
                "{field}"
            );
        }
    }

    #[test]
    fn queued_playback_tools_keep_legacy_play_schema_and_require_control_uuid() {
        let tools = tool_definitions();
        for name in [
            "play_tracks_queued",
            "get_playback_operation",
            "cancel_playback_operation",
        ] {
            assert_eq!(tool_scope(name), Some("control"));
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert_eq!(
                tool["inputSchema"]["properties"]["operationId"]["minLength"],
                36
            );
            assert_eq!(
                tool["inputSchema"]["properties"]["operationId"]["maxLength"],
                36
            );
        }
        let queued = tools
            .iter()
            .find(|tool| tool["name"] == "play_tracks_queued")
            .unwrap();
        assert_eq!(
            queued["inputSchema"]["required"],
            json!(["trackIds", "operationId"])
        );
        assert_eq!(
            queued["inputSchema"]["properties"]["trackIds"]["maxItems"],
            500
        );
        let legacy = tools
            .iter()
            .find(|tool| tool["name"] == "play_tracks")
            .unwrap();
        assert_eq!(legacy["inputSchema"]["required"], json!(["trackIds"]));
        assert!(legacy["inputSchema"]["properties"]
            .get("operationId")
            .is_none());
    }

    #[test]
    fn queue_ui_strict_schema_and_scope_reject_arbitrary_input() {
        assert_eq!(tool_scope("interact_queue_ui"), Some("control"));
        let t = tool_definitions()
            .into_iter()
            .find(|t| t["name"] == "interact_queue_ui")
            .unwrap();
        assert_eq!(t["inputSchema"]["oneOf"].as_array().unwrap().len(), 3);
        for v in [
            json!({"action":"select","index":199,"modifier":"ctrl"}),
            json!({"action":"arrow","index":0,"direction":"down"}),
            json!({"action":"drag","from":1,"to":0}),
        ] {
            assert!(parse_queue_ui_action(&v).is_ok());
        }
        for v in [
            json!({"action":"select","index":200,"modifier":"ctrl"}),
            json!({"action":"select","index":-1,"modifier":"ctrl"}),
            json!({"action":"arrow","index":0,"direction":"Enter"}),
            json!({"action":"drag","from":0,"to":2,"selector":"body"}),
        ] {
            assert!(parse_queue_ui_action(&v).is_err());
        }
    }
    #[test]
    fn queue_ui_requires_exact_isolated_marker_and_paused_distinct_occurrences() {
        assert!(!queue_ui_profile_allowed(std::path::Path::new(
            "/home/user/.local/share/org.burrata.discovery"
        )));
        let mut builder = tempfile::Builder::new();
        builder.prefix("burrata-launch.");
        let root = if cfg!(target_os = "linux") {
            builder.tempdir_in("/tmp")
        } else {
            builder.tempdir()
        }
        .unwrap();
        let data = root.path().join("data/org.burrata.discovery");
        std::fs::create_dir_all(&data).unwrap();
        assert!(!queue_ui_profile_allowed(&data));
        std::fs::write(
            root.path().join(".burrata-isolated-profile"),
            b"burrata isolated memory run\n",
        )
        .unwrap();
        assert_eq!(queue_ui_profile_allowed(&data), cfg!(target_os = "linux"));
        let good = json!({"engine":"native","status":"paused","paused":true,"generation":2,"queueRevision":5,"entryId":"second","currentIndex":1,"queueEntryIds":["first","second"],"queueTotal":2});
        assert!(queue_ui_snapshot_valid(&good));
        for (key, value) in [
            ("engine", json!("webview")),
            ("status", json!("playing")),
            ("entryId", json!("wrong")),
            ("queueEntryIds", json!(["same", "same"])),
            ("queueTotal", json!(201)),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(!queue_ui_snapshot_valid(&bad));
        }
    }
    #[test]
    fn queue_ui_completion_rejects_unbounded_untrusted_or_secret_fields() {
        let good = json!({"protocolVersion":1,"action":"select","dispatched":true,"syntheticEvents":true,"trustedGesture":false,"movePending":false,"selectedIndices":[0,2],"focusedIndex":0,"rowCount":3,"errorCode":null,"acknowledgedMoves":[],"mutationState":"unchanged"});
        assert_eq!(sanitize_queue_ui_result(good.clone()).unwrap(), good);
        for (key, value) in [
            ("selectedIndices", json!([2, 0])),
            ("selectedIndices", json!([0, 3])),
            ("trustedGesture", json!(true)),
            ("errorCode", json!("https://secret")),
            ("rowCount", json!(201)),
            ("dispatched", json!(false)),
            ("movePending", json!(true)),
            ("mutationState", json!("completed")),
            ("acknowledgedMoves", json!([{ "from":0,"to":1 }])),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(sanitize_queue_ui_result(bad).is_err());
        }
        let mut bad = good;
        bad["url"] = json!("https://secret");
        assert!(sanitize_queue_ui_result(bad).is_err());
    }

    #[test]
    fn spotify_profile_inspection_tool_is_read_only_and_accepts_only_bounded_page_args() {
        assert_eq!(tool_scope("inspect_spotify_profile_page"), Some("read"));
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "inspect_spotify_profile_page")
            .unwrap();
        assert_eq!(tool["scope"], "read");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["inputSchema"]["required"], json!(["ownerId"]));
        let properties = tool["inputSchema"]["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 5);
        assert_eq!(properties["mode"]["enum"], json!(["paged", "summary"]));
        assert_eq!(properties["playlistLimit"]["minimum"], 1);
        assert_eq!(properties["playlistLimit"]["maximum"], 200);
        assert_eq!(properties["offset"]["minimum"], 0);
        assert_eq!(properties["offset"]["maximum"], 10_000_000);
        assert_eq!(properties["offset"]["default"], 0);
        assert_eq!(properties["limit"]["minimum"], 1);
        assert_eq!(properties["limit"]["maximum"], 30);
        assert_eq!(properties["limit"]["default"], 30);
        assert_eq!(properties["ownerId"]["maxLength"], 2048);
    }

    #[test]
    fn youtube_inspection_tool_is_read_only_and_accepts_only_playlist_and_cursor() {
        assert_eq!(tool_scope("inspect_youtube_playlist_page"), Some("read"));
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "inspect_youtube_playlist_page")
            .unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["inputSchema"]["required"], json!(["playlistId"]));
        let properties = tool["inputSchema"]["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 2);
        assert_eq!(properties["playlistId"]["maxLength"], 80);
        assert_eq!(properties["cursor"]["maxLength"], 2048);
    }

    fn playing_snapshot() -> Value {
        json!({"status":"playing","trackId":"track-a","sessionId":"session-a","sourceGeneration":9,"seekSerial":2,"chapterId":"chapter-a"})
    }

    #[test]
    fn verification_playlist_tool_is_control_scoped_and_provider_only() {
        assert_eq!(tool_scope("create_verification_playlist"), Some("control"));
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "create_verification_playlist")
            .unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["inputSchema"]["required"], json!(["provider"]));
        assert_eq!(
            tool["inputSchema"]["properties"].as_object().unwrap().len(),
            1
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["provider"]["enum"],
            json!(["spotify", "youtube"])
        );
    }

    #[test]
    fn identify_result_requires_playing_unchanged_webview_identity_and_matching_result_track() {
        let expected = playing_snapshot();
        let result = json!({"trackId":"track-a","title":"Song","artist":"Artist","note":"Matched"});
        assert!(validate_playing_identification_result(
            &expected,
            &expected,
            false,
            result.clone()
        )
        .is_ok());

        let mut paused = expected.clone();
        paused["status"] = json!("paused");
        assert!(validate_playing_identification_snapshot(&paused, false).is_err());
        for (key, value) in [
            ("seekSerial", json!(3)),
            ("sessionId", json!("session-b")),
            ("sourceGeneration", json!(10)),
            ("trackId", json!("track-b")),
            ("chapterId", json!("chapter-b")),
        ] {
            let mut changed = expected.clone();
            changed[key] = value;
            assert!(
                validate_playing_identification_result(&expected, &changed, false, result.clone())
                    .is_err(),
                "accepted changed {key}"
            );
        }
        assert!(
            validate_playing_identification_result(&expected, &expected, true, result.clone())
                .is_err()
        );
        let wrong_track = json!({"trackId":"track-b","title":"Song","artist":"Artist"});
        assert!(
            validate_playing_identification_result(&expected, &expected, false, wrong_track)
                .is_err()
        );
    }

    #[test]
    fn identify_completion_preserves_only_safe_recognized_artwork() {
        let result = |url: &str| {
            sanitize_identification_result(json!({
                "trackId":"radio:nova", "title":"Song", "artist":"Artist", "artworkUrl":url
            }))
            .unwrap()
        };
        let cover = "https://is1-ssl.mzstatic.com/cover.jpg";
        assert_eq!(result(cover)["artworkUrl"], cover);
        for invalid in [
            "file:///tmp/private.jpg",
            "data:image/png;base64,AAA",
            "javascript:alert(1)",
        ] {
            assert!(result(invalid)["artworkUrl"].is_null());
        }
        assert!(sanitize_identification_result(
            json!({"trackId":"x","artworkUrl":"x".repeat(4097)})
        )
        .is_err());
    }

    #[test]
    fn identify_completion_sanitizes_known_fields_and_rejects_oversized_or_unknown_shapes() {
        let clean = sanitize_identification_result(json!({
            "trackId":"track-1", "title":"Song", "artist":"Artist", "note":"matched",
            "sourceUrl":"https://should-not-escape.example"
        }))
        .unwrap();
        assert_eq!(clean["trackId"], "track-1");
        assert!(clean.get("sourceUrl").is_none());
        assert!(
            sanitize_identification_result(json!({"trackId":"x","title":"t".repeat(501)})).is_err()
        );
        assert!(sanitize_identification_result(
            json!({"trackId":"x","nowPlaying":{"title":"T","artist":"A"}})
        )
        .unwrap()
        .get("nowPlaying")
        .is_none());
        assert!(sanitize_identification_result(json!({"title":"orphan"})).is_err());
    }

    #[test]
    fn identify_completion_drops_unregistered_request_ids() {
        // A timed-out/cancelled nonce has already been removed; a late response cannot
        // reach a newer request registered under another UUID.
        let pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>> =
            Mutex::new(HashMap::new());
        let (tx, mut newer) = oneshot::channel();
        pending.lock().unwrap().insert("newer".into(), tx);
        assert!(!complete_identify_pending(
            &pending,
            "expired",
            json!({"trackId":"stale"}),
            None
        ));
        assert!(pending.lock().unwrap().contains_key("newer"));
        assert!(newer.try_recv().is_err());
        assert!(complete_identify_pending(
            &pending,
            "newer",
            json!({"trackId":"current"}),
            None
        ));
        assert_eq!(newer.try_recv().unwrap().unwrap()["trackId"], "current");
    }

    #[test]
    fn pending_playback_guard_cleans_registry_when_request_is_dropped() {
        let pending = Mutex::new(HashMap::new());
        let (tx, _rx) = oneshot::channel();
        pending.lock().unwrap().insert("request".to_string(), tx);
        {
            let _guard = PendingPlaybackGuard {
                pending: &pending,
                id: "request".to_string(),
            };
            assert_eq!(pending.lock().unwrap().len(), 1);
        }
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn discovery_cursor_argument_accepts_buffered_cursors_and_rejects_over_limit() {
        use base64::Engine;

        let buffered = (0..20)
            .map(|index| {
                json!({
                    "id":format!("video-{index}"),
                    "kind":"video",
                    "sourceId":"youtube",
                    "title":format!("Buffered result {index}"),
                    "subtitle":null,
                    "url":null,
                    "track":null,
                    "data":{}
                })
            })
            .collect::<Vec<_>>();
        let cursor_json = json!({
            "sourceId":"youtube",
            "query":"query",
            "kinds":["video"],
            "providerCursor":"provider-page-2",
            "buffered":buffered,
            "complete":true,
            "progress":null,
            "warnings":[]
        });
        let cursor = format!(
            "dsb1:{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&cursor_json).unwrap())
        );
        assert!(cursor.len() > 100);
        let accepted = discovery_cursor_arg(&json!({"cursor":cursor}))
            .unwrap()
            .unwrap();
        assert!(accepted.len() > 100);
        let too_large = "x".repeat(crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 1);
        assert!(discovery_cursor_arg(&json!({"cursor":too_large})).is_err());
        assert!(discovery_cursor_arg(&json!({"cursor":42})).is_err());
    }

    #[test]
    fn pending_search_ui_guard_cleans_registry_and_active_slot_on_drop() {
        let pending = Mutex::new(HashMap::new());
        let active = Mutex::new(Some("request".to_owned()));
        let (tx, _rx) = oneshot::channel();
        pending.lock().unwrap().insert(
            "request".to_owned(),
            PendingSearchUi {
                tx,
                source_id: "all".to_owned(),
                kind: "tracks".to_owned(),
            },
        );
        {
            let _guard = PendingSearchUiGuard {
                events: None,
                pending: &pending,
                active: &active,
                id: "request".to_owned(),
                resolved: false,
            };
            assert_eq!(pending.lock().unwrap().len(), 1);
        }
        assert!(pending.lock().unwrap().is_empty());
        assert!(active.lock().unwrap().is_none());
    }

    #[test]
    fn search_ui_request_accepts_only_bounded_query_source_and_kind() {
        let request = parse_search_ui_request(&json!({
            "query":"  Radiohead  ",
            "sourceId":"all",
            "kind":"tracks"
        }))
        .unwrap();
        assert_eq!(request.query, "Radiohead");
        assert_eq!(request.source_id, "all");
        assert_eq!(request.kind, "tracks");
        assert!(
            parse_search_ui_request(&json!({"query":" ","sourceId":"all","kind":"all"})).is_err()
        );
        assert!(
            parse_search_ui_request(&json!({"query":"x","sourceId":"all","kind":"future"}))
                .is_err()
        );
        assert!(parse_search_ui_request(
            &json!({"query":"x","sourceId":"all","kind":"all","debug":true})
        )
        .is_err());
        assert!(parse_search_ui_request(
            &json!({"query":"x","sourceId":"https://example.test","kind":"all"})
        )
        .is_err());
        assert!(parse_search_ui_request(
            &json!({"query":"x".repeat(501),"sourceId":"all","kind":"all"})
        )
        .is_err());
    }

    #[test]
    fn search_ui_completion_sanitizes_optional_source_coverage() {
        let coverage = json!({
            "youtube": {"hasMore": true, "incomplete": true},
            "musicbrainz": {"hasMore": false, "incomplete": true}
        });
        let result = sanitize_search_ui_completion_with_coverage(
            "all",
            "tracks",
            "complete",
            "all",
            "tracks",
            &json!({"youtube":3,"musicbrainz":2}),
            None,
            Some(&coverage),
        )
        .unwrap();
        assert_eq!(result["status"], "complete");
        assert_eq!(result["sourceCoverage"]["youtube"]["hasMore"], true);
        assert_eq!(result["sourceCoverage"]["musicbrainz"]["incomplete"], true);
        assert!(result.get("query").is_none());
        assert!(result.get("results").is_none());

        for invalid in [
            json!({"unknown": {"hasMore": false, "incomplete": false}}),
            json!({"spotify": {"hasMore": "yes", "incomplete": false}}),
            json!({"spotify": {"hasMore": false, "incomplete": false, "extra": 1}}),
        ] {
            assert!(sanitize_search_ui_completion_with_coverage(
                "spotify",
                "tracks",
                "complete",
                "spotify",
                "tracks",
                &json!({"spotify":1}),
                None,
                Some(&invalid),
            )
            .is_err());
        }
        assert!(sanitize_search_ui_completion_with_coverage(
            "spotify",
            "tracks",
            "complete",
            "spotify",
            "tracks",
            &json!({"spotify":1}),
            None,
            Some(&json!({"youtube": {"hasMore": false, "incomplete": false}})),
        )
        .is_err());
    }

    #[test]
    fn search_ui_completion_returns_only_allowlisted_counts_and_status() {
        assert_eq!(
            sanitize_search_ui_completion(
                "spotify",
                "tracks",
                "complete",
                "spotify",
                "tracks",
                &json!({"spotify":7}),
                None,
            )
            .unwrap(),
            json!({"status":"complete","sourceId":"spotify","kind":"tracks","resultCounts":{"spotify":7},"errorCode":null})
        );
        for counts in [
            json!({"spotify":-1}),
            json!({"spotify":1.5}),
            json!({"unknown":2}),
            json!({"spotify":10001}),
        ] {
            assert!(sanitize_search_ui_completion(
                "spotify", "tracks", "complete", "spotify", "tracks", &counts, None
            )
            .is_err());
        }
        assert!(sanitize_search_ui_completion(
            "spotify",
            "tracks",
            "complete",
            "spotify",
            "tracks",
            &json!({"spotify":7,"youtube":0}),
            None
        )
        .is_err());
        assert!(sanitize_search_ui_completion(
            "spotify",
            "tracks",
            "complete",
            "youtube",
            "tracks",
            &json!({}),
            None
        )
        .is_err());
        assert!(sanitize_search_ui_completion(
            "spotify",
            "tracks",
            "failed",
            "spotify",
            "tracks",
            &json!({}),
            None
        )
        .is_err());
        assert!(sanitize_search_ui_completion(
            "spotify",
            "tracks",
            "failed",
            "spotify",
            "tracks",
            &json!({}),
            Some("raw exception URL")
        )
        .is_err());
    }

    #[test]
    fn search_ui_tool_is_control_scoped_and_strictly_typed() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "search_ui")
            .expect("search UI tool");
        assert_eq!(tool_scope("search_ui"), Some("control"));
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["query", "sourceId", "kind"])
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            tool["inputSchema"]["properties"]["sourceId"]["enum"][0],
            "all"
        );
    }

    #[test]
    fn logical_window_readback_converts_client_area_pixels_at_display_scale() {
        let actual = logical_size_value(tauri::PhysicalSize::new(2871, 720), 1.5);
        assert_eq!(actual, json!({"width":1914.0,"height":480.0}));
    }

    #[test]
    fn resize_window_arguments_accept_bounded_integer_sizes_and_restore_state() {
        assert_eq!(
            parse_resize_window_request(
                &json!({"width":320,"height":240,"restoreMaximized":false})
            )
            .unwrap(),
            ResizeWindowRequest {
                width: 320,
                height: 240,
                restore_maximized: Some(false)
            }
        );
        assert_eq!(
            parse_resize_window_request(&json!({"width":7680,"height":4320})).unwrap(),
            ResizeWindowRequest {
                width: 7680,
                height: 4320,
                restore_maximized: None
            }
        );
    }

    #[test]
    fn resize_window_arguments_reject_fractional_or_out_of_range_sizes() {
        for arguments in [
            json!({"width":319,"height":800}),
            json!({"width":7681,"height":800}),
            json!({"width":500,"height":239}),
            json!({"width":500,"height":4321}),
            json!({"width":500.5,"height":800}),
        ] {
            assert!(
                parse_resize_window_request(&arguments).is_err(),
                "accepted {arguments}"
            );
        }
    }

    #[test]
    fn optional_u32_arguments_accept_the_u32_maximum_and_absence() {
        assert_eq!(
            optional_u32_arg(&json!({"duration":u32::MAX}), "duration").unwrap(),
            Some(u32::MAX)
        );
        assert_eq!(optional_u32_arg(&json!({}), "duration").unwrap(), None);
    }

    #[test]
    fn optional_u32_arguments_reject_negative_fractional_and_overflow_values() {
        for arguments in [
            json!({"duration":-1}),
            json!({"duration":1.5}),
            json!({"duration":u64::from(u32::MAX)+1}),
        ] {
            assert!(
                optional_u32_arg(&arguments, "duration").is_err(),
                "accepted {arguments}"
            );
        }
    }

    #[test]
    fn query_tracks_projects_only_requested_safe_fields_and_intersects_ownership() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "query_tracks")
            .unwrap();
        assert_eq!(tool_scope("query_tracks"), Some("read"));
        assert_eq!(tool["inputSchema"]["required"], json!([]));
        assert_eq!(tool["inputSchema"]["properties"]["limit"]["maximum"], 200);
        assert_eq!(
            tool["inputSchema"]["properties"]["fields"]["items"]["enum"],
            json!(QUERY_TRACK_FIELDS)
        );
        assert_eq!(
            query_track_fields(&json!({})).unwrap(),
            DEFAULT_QUERY_TRACK_FIELDS
        );
        for fields in [
            json!([]),
            json!(["title", "title"]),
            json!(["unknown"]),
            json!(["providerPayload"]),
            json!([42]),
        ] {
            assert!(
                query_track_fields(&json!({"fields":fields})).is_err(),
                "{fields}"
            );
        }
        let args = json!({"fields":["title","owned","dateAdded"]});
        let track = Track {
            title: "Test track".into(),
            local_availability: "available".into(),
            local_path: Some("/private/track.flac".into()),
            date_added: Some(json!({"localPath":"/private/track.flac"})),
            ..Track::default()
        };
        assert_eq!(
            project_query_track(track, &query_track_fields(&args).unwrap()),
            json!({"title":"Test track","owned":true,"dateAdded":null}),
        );
        assert_eq!(
            query_track_availability(None, Some(true)),
            (Some("local"), false)
        );
        assert_eq!(
            query_track_availability(Some("all"), Some(false)),
            (Some("not-local"), false)
        );
        assert_eq!(
            query_track_availability(Some("missing"), Some(false)),
            (Some("missing"), false)
        );
        assert_eq!(
            query_track_availability(Some("missing"), Some(true)),
            (Some("missing"), true)
        );
        assert_eq!(
            query_track_availability(Some("local"), Some(false)),
            (Some("local"), true)
        );
    }

    #[test]
    fn query_tracks_gates_private_fields_and_returns_a_size_bounded_cursor() {
        let argument = json!({"fields":["id","localPath","provenance"]});
        let scope = |scope| query_track_scope(scope, &argument);
        assert_eq!(
            scope(AutomationCredentialScope::ReadOnly).unwrap_err().code,
            "TOKEN_SCOPE_DENIED"
        );
        assert!(scope(AutomationCredentialScope::Full).is_ok());
        let fixture = Track {
            id: "track".into(),
            provider: "spotify".into(),
            provider_id: "abc".into(),
            local_path: Some("p".repeat(2_048)),
            provenance: json!({"acquisition":{"provider":"youtube","url":"secret"},"catalog":{"provider":"musicbrainz","recordingId":"mbid","raw":"secret"},"raw":"secret"}),
            ..Track::default()
        };
        let fields = query_track_fields(&argument).unwrap();
        let page = bounded_query_track_page(vec![fixture; 200], &fields, 200, 0, 200).unwrap();
        let items = page["items"].as_array().unwrap();
        assert!(items.len() < 200);
        assert_eq!(page["nextCursor"], items.len());
        assert!(serde_json::to_vec(&page).unwrap().len() <= QUERY_TRACK_PAGE_BYTES);
        assert_eq!(
            items[0]["provenance"],
            json!({
                "sourceProvider":"spotify","sourceId":"abc","acquisitionProvider":"youtube",
                "catalogRefs":{"provider":"musicbrainz","recordingId":"mbid"},
            })
        );
    }

    #[test]
    fn automation_audit_keeps_only_bounded_mutation_metadata() {
        let audit = AutomationAudit::default();
        for _ in 0..AUTOMATION_AUDIT_CAPACITY {
            audit
                .begin("resize_app_window", AutomationCredentialScope::Full)
                .finish("OK");
        }
        audit
            .begin("library_stats", AutomationCredentialScope::ReadOnly)
            .finish("OK");
        audit
            .begin("resize_app_window", AutomationCredentialScope::ReadOnly)
            .finish("TOKEN_SCOPE_DENIED");
        let entries = audit.latest(AUTOMATION_AUDIT_CAPACITY + 1).unwrap();
        assert_eq!(entries.len(), AUTOMATION_AUDIT_CAPACITY);
        assert_eq!(entries[0].tool, "resize_app_window");
        assert_eq!(entries[0].token_scope, "read");
        assert_eq!(entries[0].outcome_code, "TOKEN_SCOPE_DENIED");
        assert!(entries.iter().all(|entry| entry.tool != "library_stats"));
        drop(audit.begin("resize_app_window", AutomationCredentialScope::Full));
        let partial = audit.latest(1).unwrap();
        assert_eq!(partial[0].outcome_code, "INCOMPLETE");
        let json = serde_json::to_value(&partial[0]).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 4);
        assert_eq!(tool_scope("get_automation_audit"), Some("read"));
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "get_automation_audit")
            .unwrap();
        assert_eq!(tool["inputSchema"]["properties"]["limit"]["maximum"], 1000);
    }

    #[test]
    fn list_tracks_page_tool_is_read_scoped_with_bounded_paging_and_filters() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "list_tracks_page")
            .unwrap();
        assert_eq!(tool_scope("list_tracks_page"), Some("read"));
        assert_eq!(tool["inputSchema"]["required"], json!(["view"]));
        assert_eq!(tool["inputSchema"]["properties"]["limit"]["maximum"], 200);
        assert_eq!(
            tool["inputSchema"]["properties"]["offset"]["maximum"],
            1_000_000
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }

    #[test]
    fn resize_window_tool_is_control_scoped_with_a_bounded_schema() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "resize_app_window")
            .expect("window resize tool");
        assert_eq!(tool_scope("resize_app_window"), Some("control"));
        assert_eq!(tool["scope"], "control");
        assert_eq!(tool["inputSchema"]["required"], json!(["width", "height"]));
        assert_eq!(tool["inputSchema"]["properties"]["width"]["minimum"], 320);
        assert_eq!(tool["inputSchema"]["properties"]["width"]["maximum"], 7680);
        assert!(
            parse_resize_window_request(&json!({"width":500,"height":800,"script":"x"})).is_err()
        );
        assert!(parse_resize_window_request(
            &json!({"width":500,"height":800,"restoreMaximized":"yes"})
        )
        .is_err());
    }

    #[test]
    fn ui_navigation_targets_are_finite_and_exact() {
        for view in [
            "library",
            "favorites",
            "history",
            "downloads",
            "settings",
            "radio",
        ] {
            assert_eq!(
                parse_ui_navigation_request(&json!({"view":view})).unwrap(),
                UiNavigationTarget::View(view.into())
            );
        }
        assert_eq!(
            parse_ui_navigation_request(&json!({"spotifyArtistId":"0123456789ABCDEFGHIJKL"}))
                .unwrap(),
            UiNavigationTarget::SpotifyArtist("0123456789ABCDEFGHIJKL".into())
        );
        assert_eq!(
            parse_ui_navigation_request(&json!({"collectionId":"playlist-abc"})).unwrap(),
            UiNavigationTarget::LocalPlaylist("playlist-abc".into())
        );
        assert!(parse_ui_navigation_request(&json!({"collectionId":"favorites"})).is_err());
        for value in [
            json!({"view":"search"}),
            json!({"view":"library","extra":true}),
            json!({"url":"https://open.spotify.com/artist/0123456789ABCDEFGHIJKL"}),
            json!({"spotifyArtistId":"short"}),
            json!({"spotifyArtistId":"0123456789ABCDEFGHIJK "}),
        ] {
            assert!(
                parse_ui_navigation_request(&value).is_err(),
                "accepted {value}"
            );
        }
        assert!(sanitize_ui_navigation_completion(
            &UiNavigationTarget::View("library".into()),
            "library",
            "complete"
        )
        .is_ok());
        assert!(sanitize_ui_navigation_completion(
            &UiNavigationTarget::SpotifyArtist("0123456789ABCDEFGHIJKL".into()),
            "view",
            "complete"
        )
        .is_err());
        assert_eq!(
            sanitize_ui_navigation_completion(
                &UiNavigationTarget::View("library".into()),
                "library",
                "failed"
            )
            .unwrap()["status"],
            "failed"
        );
    }

    #[test]
    fn failed_local_playlist_navigation_explains_the_route_scope() {
        let target = UiNavigationTarget::LocalPlaylist("playlist-id".into());
        let failed = sanitize_ui_navigation_completion(&target, "playlist-id", "failed").unwrap();
        assert_eq!(failed["status"], "failed");
        assert!(failed["reason"]
            .as_str()
            .unwrap()
            .contains("saved local playlist"));
        let complete =
            sanitize_ui_navigation_completion(&target, "playlist-id", "complete").unwrap();
        assert!(complete.get("reason").is_none());
    }

    #[test]
    fn ui_navigation_settings_categories_are_finite_and_settings_only() {
        for category in UI_SETTINGS_CATEGORIES {
            let target = parse_ui_navigation_request(
                &json!({"view":"settings","settingsCategory":category}),
            )
            .unwrap();
            assert_eq!(
                target,
                UiNavigationTarget::SettingsCategory((*category).into())
            );
            assert_eq!(
                target.payload(),
                json!({"kind":"view","view":"settings","settingsCategory":category})
            );
            assert_eq!(
                sanitize_ui_navigation_completion(&target, "settings", "complete").unwrap(),
                json!({"status":"complete","targetKind":"view","destination":"settings","settingsCategory":category})
            );
            assert!(sanitize_ui_navigation_completion(&target, category, "complete").is_err());
        }
        for arguments in [
            json!({"view":"settings","settingsCategory":"arbitrary"}),
            json!({"view":"settings","settingsCategory":null}),
            json!({"view":"settings","settingsCategory":7}),
            json!({"view":"library","settingsCategory":"playback"}),
            json!({"settingsCategory":"playback"}),
            json!({"spotifyArtistId":"0123456789ABCDEFGHIJKL","settingsCategory":"playback"}),
            json!({"view":"settings","settingsCategory":"playback","historyDirection":"back"}),
            json!({"view":"settings","settingsCategory":"playback","script":"x"}),
        ] {
            assert!(
                parse_ui_navigation_request(&arguments).is_err(),
                "accepted {arguments}"
            );
        }
        let control = parse_ui_navigation_request(&json!({"view":"settings","settingsCategory":"playback","settingsControl":"playbackStartupTimeout"})).unwrap();
        assert_eq!(
            control,
            UiNavigationTarget::SettingsControl("playbackStartupTimeout".into())
        );
        assert_eq!(
            control.payload(),
            json!({"kind":"view","view":"settings","settingsCategory":"playback","settingsControl":"playbackStartupTimeout"})
        );
        assert_eq!(
            sanitize_ui_navigation_completion(&control, "settings", "complete").unwrap(),
            json!({"status":"complete","targetKind":"view","destination":"settings","settingsCategory":"playback","settingsControl":"playbackStartupTimeout"})
        );
        for arguments in [
            json!({"view":"settings","settingsControl":"playbackStartupTimeout"}),
            json!({"view":"settings","settingsCategory":"general","settingsControl":"playbackStartupTimeout"}),
            json!({"view":"library","settingsCategory":"playback","settingsControl":"playbackStartupTimeout"}),
            json!({"view":"settings","settingsCategory":"playback","settingsControl":"arbitrary"}),
            json!({"view":"settings","settingsCategory":"playback","settingsControl":"playbackStartupTimeout","script":"x"}),
        ] {
            assert!(
                parse_ui_navigation_request(&arguments).is_err(),
                "accepted {arguments}"
            );
        }
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "navigate_ui")
            .unwrap();
        assert_eq!(
            tool["inputSchema"]["properties"]["settingsCategory"]["enum"],
            json!(UI_SETTINGS_CATEGORIES)
        );
        assert_eq!(
            tool["inputSchema"]["then"],
            json!({"required":["view"],"properties":{"view":{"const":"settings"}}})
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["settingsControl"]["enum"],
            json!(["playbackStartupTimeout"])
        );
        assert_eq!(
            tool["inputSchema"]["allOf"][0]["then"],
            json!({"required":["view","settingsCategory"],"properties":{"view":{"const":"settings"},"settingsCategory":{"const":"playback"}}})
        );
    }

    #[test]
    fn spotify_profile_ui_navigation_is_canonical_and_completion_is_exact() {
        for id in ["dkkelsh1", "Andrew.Kalš"] {
            let target = parse_ui_navigation_request(&json!({"spotifyProfileId":id})).unwrap();
            assert_eq!(target, UiNavigationTarget::SpotifyProfile(id.into()));
            assert_eq!(
                target.payload(),
                json!({"kind":"spotify_profile","spotifyProfileId":id})
            );
            assert_eq!(
                sanitize_ui_navigation_completion(&target, id, "complete").unwrap(),
                json!({"status":"complete","targetKind":"spotify_profile","destination":id})
            );
            assert!(sanitize_ui_navigation_completion(&target, "different", "complete").is_err());
            assert!(sanitize_ui_navigation_completion(&target, id, "arbitrary").is_err());
        }
        for args in [
            json!({"spotifyProfileId":""}),
            json!({"spotifyProfileId":"x".repeat(257)}),
            json!({"spotifyProfileId":"https://open.spotify.com/user/dkkelsh1"}),
            json!({"spotifyProfileId":"a/b"}),
            json!({"spotifyProfileId":"a\\b"}),
            json!({"spotifyProfileId":"a?token=x"}),
            json!({"spotifyProfileId":"a#x"}),
            json!({"spotifyProfileId":"a b"}),
            json!({"spotifyProfileId":"a\n"}),
            json!({"spotifyProfileId":"dkkelsh1","view":"library"}),
            json!({"spotifyProfileId":"dkkelsh1","spotifyArtistId":"0123456789ABCDEFGHIJKL"}),
            json!({"spotifyProfileId":"dkkelsh1","script":"x"}),
        ] {
            assert!(parse_ui_navigation_request(&args).is_err());
        }
    }

    #[test]
    fn playback_catalog_identity_tool_is_saved_track_only_and_read_scoped() {
        assert_eq!(
            tool_scope("prepare_playback_catalog_identity"),
            Some("read")
        );
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "prepare_playback_catalog_identity")
            .unwrap();
        assert_eq!(tool["inputSchema"]["required"], json!(["trackId"]));
        assert_eq!(
            tool["inputSchema"]["properties"].as_object().unwrap().len(),
            1
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["trackId"]["maxLength"],
            256
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            parse_catalog_identity_request(&json!({"trackId":"radio_song:saved"})).unwrap(),
            "radio_song:saved"
        );
        for input in [
            json!({}),
            json!({"trackId":""}),
            json!({"trackId":"x".repeat(257)}),
            json!({"trackId":42}),
            json!({"trackId":"saved","track":{"durationSeconds":999}}),
            json!({"trackId":"saved","url":"https://example.org"}),
        ] {
            assert!(parse_catalog_identity_request(&input).is_err());
        }
    }

    #[test]
    fn playback_catalog_identity_summary_is_safe_and_does_not_mutate_track() {
        let track = Track {
            duration_seconds: Some(228.0),
            isrc: Some("PRIVATE_CODE".into()),
            source_url: "https://example.org/signed?token=PRIVATE_TOKEN".into(),
            provenance: json!({"proof":"PRIVATE_PROOF","account":"PRIVATE_ACCOUNT"}),
            ..Track::default()
        };
        let before = serde_json::to_value(&track).unwrap();
        assert_eq!(
            catalog_identity_summary(Some(&track), 17),
            json!({"enriched":true,
            "durationSeconds":228.0,"isrcKnown":true,"provider":"spotify","elapsedMs":17})
        );
        assert_eq!(serde_json::to_value(&track).unwrap(), before);
        assert_eq!(
            catalog_identity_summary(None, 20),
            json!({"enriched":false,
            "durationSeconds":null,"isrcKnown":false,"provider":"spotify","elapsedMs":20})
        );
        let invalid = Track {
            duration_seconds: Some(f64::NAN),
            ..track
        };
        assert_eq!(
            catalog_identity_summary(Some(&invalid), 0)["enriched"],
            false
        );
    }

    #[test]
    fn catalog_artist_navigation_validates_identity_section_and_completion() {
        let id = "123e4567-e89b-12d3-a456-426614174000";
        for (provider, id) in [
            ("musicbrainz", id),
            ("discogs", "12345"),
            ("discogs", "18446744073709551615"),
        ] {
            let artist = ArtistRef {
                provider: provider.into(),
                id: id.into(),
            };
            for section in ["overview", "releases", "tracks"] {
                let target = parse_ui_navigation_request(
                    &json!({"catalogArtist":artist,"catalogArtistSection":section}),
                )
                .unwrap();
                assert_eq!(
                    target,
                    UiNavigationTarget::CatalogArtist(
                        artist.clone(),
                        section.into(),
                        DiscographyOptions::default()
                    )
                );
                assert_eq!(
                    target.payload(),
                    json!({"kind":"catalog_artist","catalogArtist":artist,"catalogArtistSection":section})
                );
                let result = sanitize_ui_navigation_completion(&target, id, "complete").unwrap();
                assert_eq!(result["completionScope"], "route_transition");
                assert_eq!(result["catalogArtist"], json!(artist));
                assert_eq!(result["catalogArtistSection"], section);
                assert!(sanitize_ui_navigation_completion(&target, "other", "complete").is_err());
            }
        }
        assert_eq!(
            parse_ui_navigation_request(
                &json!({"catalogArtist":{"provider":"musicbrainz","id":id}})
            )
            .unwrap(),
            UiNavigationTarget::CatalogArtist(
                ArtistRef {
                    provider: "musicbrainz".into(),
                    id: id.into()
                },
                "overview".into(),
                DiscographyOptions::default()
            )
        );
        for arguments in [
            json!({"catalogArtistSection":"tracks"}),
            json!({"catalogArtist":null}),
            json!({"catalogArtist":{"provider":"spotify","id":id}}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":"not-a-uuid"}}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":format!("https://musicbrainz.org/artist/{id}")}}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":id,"url":"https://example.org"}}),
            json!({"catalogArtist":{"provider":"discogs","id":"0"}}),
            json!({"catalogArtist":{"provider":"discogs","id":"01"}}),
            json!({"catalogArtist":{"provider":"discogs","id":"-1"}}),
            json!({"catalogArtist":{"provider":"discogs","id":"18446744073709551616"}}),
            json!({"catalogArtist":{"provider":"discogs","id":123}}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":id},"catalogArtistSection":"local"}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":id},"catalogArtistSection":null}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":id},"view":"library"}),
            json!({"catalogArtist":{"provider":"musicbrainz","id":id},"script":"arbitrary"}),
        ] {
            assert!(
                parse_ui_navigation_request(&arguments).is_err(),
                "accepted {arguments}"
            );
        }
    }

    #[test]
    fn navigation_can_open_only_known_library_tabs() {
        let target =
            parse_ui_navigation_request(&json!({"view":"library","libraryTab":"artists"})).unwrap();
        assert_eq!(
            target.payload(),
            json!({"kind":"view","view":"library","libraryTab":"artists"})
        );
        let receipt = sanitize_ui_navigation_completion(&target, "library", "complete").unwrap();
        assert_eq!(receipt["libraryTab"], "artists");
        assert_eq!(receipt["completionScope"], "route_transition");
        assert!(
            parse_ui_navigation_request(&json!({"view":"downloads","libraryTab":"artists"}))
                .is_err()
        );
        assert!(
            parse_ui_navigation_request(&json!({"view":"library","libraryTab":"playlists"}))
                .is_err()
        );
        assert!(parse_ui_navigation_request(
            &json!({"view":"library","libraryTab":"artists","collectionId":"another"})
        )
        .is_err());
        // Composers is the visible name of the internal "works" tab.
        for (requested, internal) in [
            ("composers", "works"),
            ("works", "works"),
            ("bookmarks", "bookmarks"),
        ] {
            let target =
                parse_ui_navigation_request(&json!({"view":"library","libraryTab":requested}))
                    .unwrap();
            assert_eq!(target.payload()["libraryTab"], internal);
            assert_eq!(
                sanitize_ui_navigation_completion(&target, "library", "complete").unwrap()
                    ["libraryTab"],
                internal
            );
        }
    }

    #[test]
    fn navigation_opens_composer_and_work_pages_like_the_composers_tab() {
        let key = parse_ui_navigation_request(&json!({"view":"library","libraryTab":"composers","composerKey":"mb:24f1766e-9635-4d58-a4d4-9413f9f98a4c"})).unwrap();
        assert_eq!(
            key.payload(),
            json!({"kind":"view","view":"library","libraryTab":"works","composerKey":"mb:24f1766e-9635-4d58-a4d4-9413f9f98a4c"})
        );
        let name =
            parse_ui_navigation_request(&json!({"composerName":"Johann Sebastian Bach"})).unwrap();
        assert_eq!(name.payload()["composerName"], "Johann Sebastian Bach");
        assert_eq!(name.ack_key(), "library");
        let work =
            parse_ui_navigation_request(&json!({"view":"library","workKey":"title:bach|bwv 1007"}))
                .unwrap();
        assert_eq!(
            work.payload(),
            json!({"kind":"view","view":"library","libraryTab":"works","workKey":"title:bach|bwv 1007"})
        );
        for invalid in [
            json!({"composerKey":"a","workKey":"b"}),
            json!({"view":"settings","composerKey":"a"}),
            json!({"view":"library","libraryTab":"artists","composerKey":"a"}),
            json!({"composerKey":""}),
            json!({"composerName":"line\nbreak"}),
            json!({"composerKey":"x".repeat(301)}),
            json!({"workKey":"w","collectionId":"c"}),
        ] {
            assert!(parse_ui_navigation_request(&invalid).is_err(), "{invalid}");
        }
        // A complete composer page reports identities a caller can follow.
        let page = sanitize_classical_page(&json!({"composer":{"key":"k","name":"Bach"},
            "works":[{"key":"w1","title":"Cello Suite No. 1","catalogue":"BWV 1007"},{"key":"","title":"dropped"}],"work":null})).unwrap();
        assert_eq!(
            page,
            json!({"composer":{"key":"k","name":"Bach"},"works":[{"key":"w1","title":"Cello Suite No. 1","catalogue":"BWV 1007"}],"worksTruncated":false})
        );
        assert!(sanitize_classical_page(&json!({"works":[]})).is_none());
    }

    #[test]
    fn settings_targets_match_settings_search_and_carry_their_category() {
        let source = include_str!("../../src/lib/settings-search.ts");
        let frontend = source
            .lines()
            .filter(|line| line.trim_start().starts_with("{ category: "))
            .map(|line| {
                let field = |name: &str| {
                    let start = line.find(&format!("{name}: \"")).unwrap() + name.len() + 3;
                    line[start..].split('"').next().unwrap().to_owned()
                };
                (field("target"), field("category"))
            })
            .collect::<Vec<_>>();
        let backend = UI_SETTINGS_SEARCH_TARGETS
            .iter()
            .map(|(target, category)| ((*target).to_owned(), (*category).to_owned()))
            .collect::<Vec<_>>();
        assert_eq!(backend, frontend);
        let target = parse_ui_navigation_request(
            &json!({"view":"settings","settingsTarget":"library-catalog-filter-setting"}),
        )
        .unwrap();
        assert_eq!(
            target.payload(),
            json!({"kind":"view","view":"settings","settingsCategory":"library","settingsTarget":"library-catalog-filter-setting"})
        );
        let receipt = sanitize_ui_navigation_completion(&target, "settings", "complete").unwrap();
        assert_eq!(receipt["settingsTarget"], "library-catalog-filter-setting");
        assert_eq!(receipt["settingsCategory"], "library");
        assert!(
            parse_ui_navigation_request(&json!({"settingsTarget":"acoustid-connection"})).is_ok()
        );
        assert!(parse_ui_navigation_request(&json!({"view":"settings","settingsCategory":"connections","settingsTarget":"acoustid-connection"})).is_ok());
        for invalid in [
            json!({"view":"settings","settingsCategory":"playback","settingsTarget":"acoustid-connection"}),
            json!({"view":"library","settingsTarget":"acoustid-connection"}),
            json!({"view":"settings","settingsTarget":"no-such-setting"}),
            json!({"view":"settings","settingsTarget":"acoustid-connection","settingsControl":"playbackStartupTimeout"}),
        ] {
            assert!(parse_ui_navigation_request(&invalid).is_err(), "{invalid}");
        }
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "navigate_ui")
            .unwrap();
        assert_eq!(
            tool["inputSchema"]["properties"]["settingsTarget"]["enum"]
                .as_array()
                .unwrap()
                .len(),
            UI_SETTINGS_SEARCH_TARGETS.len()
        );
    }

    #[test]
    fn queue_tracks_are_user_queued_unless_context_and_undo_is_a_control_tool() {
        assert_eq!(queue_origin(&json!({})).unwrap(), "userQueued");
        assert_eq!(
            queue_origin(&json!({"origin":"userQueued"})).unwrap(),
            "userQueued"
        );
        assert_eq!(
            queue_origin(&json!({"origin":"context"})).unwrap(),
            "context"
        );
        assert_eq!(
            queue_origin(&json!({"origin":"radio"})).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            queue_undo_token(&json!({"token":"3f1c2a6e-1b2c-4d5e-8f90-a1b2c3d4e5f6"})).unwrap(),
            "3f1c2a6e-1b2c-4d5e-8f90-a1b2c3d4e5f6"
        );
        for invalid in [
            json!({}),
            json!({"token":""}),
            json!({"token":"a/b"}),
            json!({"token":"x".repeat(65)}),
        ] {
            assert!(queue_undo_token(&invalid).is_err(), "{invalid}");
        }
        assert_eq!(tool_scope("restore_queue"), Some("control"));
        assert_eq!(tool_scope("snapshot_queue"), Some("control"));
        assert_eq!(tool_scope("restore_queue_snapshot"), Some("control"));
        assert!(queue_snapshot_id(&json!({"snapshotId":"3f1c-2a6e"})).is_ok());
        assert!(queue_snapshot_id(&json!({"snapshotId":"a/b"})).is_err());
        assert!(queue_snapshot_id(&json!({})).is_err());
        let tools = tool_definitions();
        let restore = tools
            .iter()
            .find(|tool| tool["name"] == "restore_queue")
            .unwrap();
        assert_eq!(restore["inputSchema"]["required"], json!(["token"]));
        let queue = tools
            .iter()
            .find(|tool| tool["name"] == "queue_tracks")
            .unwrap();
        assert_eq!(
            queue["inputSchema"]["properties"]["origin"]["enum"],
            json!(["userQueued", "context"])
        );
    }

    #[test]
    fn navigation_completion_accepts_only_three_ordered_clock_marks() {
        let timings = json!({
            "routeStartMs": 82_000.25,
            "firstContentMs": 82_024.75,
            "settledMs": 82_024.75,
        });
        assert_eq!(sanitize_navigation_timings(&timings), Some(timings.clone()));
        for malformed in [
            json!({"routeStartMs":0,"firstContentMs":2,"settledMs":1}),
            json!({"routeStartMs":-1,"firstContentMs":2,"settledMs":3}),
            json!({"routeStartMs":0,"settledMs":3}),
            json!({"routeStartMs":0,"firstContentMs":"2","settledMs":3}),
            json!({"routeStartMs":0,"firstContentMs":2,"settledMs":3,"routeTitle":"private"}),
            json!({"routeStartMs":0,"firstContentMs":2,"settledMs":1e30}),
        ] {
            assert!(sanitize_navigation_timings(&malformed).is_none());
        }
    }

    #[test]
    fn navigate_ui_tool_is_control_scoped_and_bounded() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "navigate_ui")
            .unwrap();
        assert_eq!(tool_scope("navigate_ui"), Some("control"));
        assert!(tool["inputSchema"]["properties"]["view"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("radio")));
        let property_keys = tool["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            property_keys,
            [
                "catalogArtist",
                "catalogArtistSection",
                "catalogRelease",
                "collectionId",
                "composerKey",
                "composerName",
                "discography",
                "historyDirection",
                "libraryTab",
                "section",
                "settingsCategory",
                "settingsControl",
                "settingsTarget",
                "spotifyArtistId",
                "spotifyPlaylistId",
                "spotifyProfileId",
                "view",
                "workKey"
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            tool["inputSchema"]["oneOf"],
            json!([{"required":["view"]},{"required":["collectionId"]},{"required":["catalogArtist","catalogRelease"],"not":{"required":["catalogArtistSection"]}},{"required":["spotifyArtistId"]},{"required":["spotifyProfileId"]},{"required":["spotifyPlaylistId"]},{"required":["historyDirection"]},{"required":["catalogArtist"],"not":{"required":["catalogRelease"]}},{"required":["settingsTarget"],"not":{"required":["view"]}},{"required":["composerKey"],"not":{"required":["view"]}},{"required":["composerName"],"not":{"required":["view"]}},{"required":["workKey"],"not":{"required":["view"]}}])
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["spotifyProfileId"]["maxLength"],
            256
        );
        assert_eq!(tool["scope"], "control");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            tool["inputSchema"]["properties"]["spotifyArtistId"]["pattern"],
            "^[A-Za-z0-9]{22}$"
        );
    }

    #[test]
    fn bandcamp_artist_tools_accept_a_native_artist_origin_and_reject_unverified_origins() {
        let artist = json!({"provider":"bandcamp","id":"https://artist.bandcamp.com"});
        assert_eq!(
            artist_arg(&json!({"artist":artist.clone()}))
                .unwrap()
                .provider,
            "bandcamp"
        );
        assert!(parse_ui_navigation_request(
            &json!({"catalogArtist":artist,"catalogArtistSection":"releases"})
        )
        .is_ok());
        for id in [
            "https://daily.bandcamp.com",
            "https://artist.example.org",
            "https://artist.bandcamp.com/album/release",
        ] {
            let invalid = json!({"provider":"bandcamp","id":id});
            assert!(artist_arg(&json!({"artist":invalid.clone()})).is_err());
            assert!(parse_ui_navigation_request(&json!({"catalogArtist":invalid})).is_err());
        }
    }

    #[test]
    fn catalog_artist_navigation_accepts_sections_and_discography_filters() {
        let id = "123e4567-e89b-12d3-a456-426614174000";
        let artist = json!({"provider":"musicbrainz","id":id});
        for (public, internal) in [
            ("overview", "overview"),
            ("discography", "releases"),
            ("tracks", "tracks"),
            ("collaborations", "collaborations"),
            ("local", "local"),
            ("history", "history"),
        ] {
            let target =
                parse_ui_navigation_request(&json!({"catalogArtist":artist,"section":public}))
                    .unwrap();
            assert_eq!(
                target.payload(),
                json!({"kind":"catalog_artist","catalogArtist":artist,"catalogArtistSection":internal})
            );
            let result = sanitize_ui_navigation_completion(&target, id, "complete").unwrap();
            assert_eq!(result["section"], public);
            assert_eq!(result["catalogArtistSection"], internal);
        }
        let target = parse_ui_navigation_request(&json!({
            "catalogArtist":artist,
            "section":"discography",
            "discography":{"type":"eps","source":"bandcamp","shared":false,"sort":"title"}
        }))
        .unwrap();
        assert_eq!(
            target.payload()["discography"],
            json!({"type":"eps","source":"bandcamp","shared":false,"sort":"title"})
        );
        let result = sanitize_ui_navigation_completion(&target, id, "complete").unwrap();
        assert_eq!(result["discography"]["sort"], "title");
        // Filters alone imply the Discography section.
        let implied = parse_ui_navigation_request(
            &json!({"catalogArtist":artist,"discography":{"type":"all","shared":true}}),
        )
        .unwrap();
        assert_eq!(implied.payload()["catalogArtistSection"], "releases");
        for arguments in [
            json!({"catalogArtist":artist,"section":"biography"}),
            json!({"catalogArtist":artist,"section":"releases"}),
            json!({"catalogArtist":artist,"section":"tracks","discography":{"type":"all"}}),
            json!({"catalogArtist":artist,"section":"tracks","catalogArtistSection":"tracks"}),
            json!({"catalogArtist":artist,"discography":{"type":"lps"}}),
            json!({"catalogArtist":artist,"discography":{"sort":"popular"}}),
            json!({"catalogArtist":artist,"discography":{"source":"Bandcamp"}}),
            json!({"catalogArtist":artist,"discography":{"shared":"yes"}}),
            json!({"catalogArtist":artist,"discography":{"shared":true,"source":"bandcamp"}}),
            json!({"catalogArtist":artist,"discography":{"shared":false,"source":"all"}}),
            json!({"catalogArtist":artist,"discography":{"selector":"*"}}),
            json!({"section":"tracks"}),
            json!({"catalogArtist":artist,"catalogRelease":{"provider":"musicbrainz","id":id},"section":"tracks"}),
            json!({"view":"library","section":"tracks"}),
        ] {
            assert!(
                parse_ui_navigation_request(&arguments).is_err(),
                "{arguments}"
            );
        }
        let schema = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "navigate_ui")
            .unwrap()["inputSchema"]
            .clone();
        assert_eq!(
            schema["properties"]["section"]["enum"],
            json!([
                "overview",
                "discography",
                "tracks",
                "collaborations",
                "local",
                "history"
            ])
        );
        assert_eq!(
            schema["properties"]["discography"]["additionalProperties"],
            false
        );
        assert_eq!(
            schema["properties"]["discography"]["properties"]["type"]["enum"],
            json!(["albums", "eps", "singles", "all"])
        );
    }

    #[test]
    fn navigate_ui_one_of_accepts_only_one_exact_catalog_route() {
        fn matching_branches(schema: &Value, arguments: &Value) -> usize {
            let Some(object) = arguments.as_object() else {
                return 0;
            };
            schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|branch| {
                    let required = branch["required"].as_array().unwrap();
                    let has_required = required
                        .iter()
                        .all(|key| key.as_str().is_some_and(|key| object.contains_key(key)));
                    let excluded = branch["not"]["required"].as_array().is_some_and(|keys| {
                        keys.iter()
                            .any(|key| key.as_str().is_some_and(|key| object.contains_key(key)))
                    });
                    has_required && !excluded
                })
                .count()
        }
        let schema = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "navigate_ui")
            .unwrap()["inputSchema"]
            .clone();
        let artist = json!({"catalogArtist":{"provider":"musicbrainz","id":"123e4567-e89b-12d3-a456-426614174111"}});
        let release = json!({"catalogArtist":{"provider":"musicbrainz","id":"123e4567-e89b-12d3-a456-426614174111"},"catalogRelease":{"provider":"musicbrainz","id":"123e4567-e89b-12d3-a456-426614174222"}});
        assert_eq!(matching_branches(&schema, &artist), 1);
        assert_eq!(matching_branches(&schema, &release), 1);
        let mixed_section = json!({"catalogArtist":release["catalogArtist"],"catalogRelease":release["catalogRelease"],"catalogArtistSection":"releases"});
        assert_eq!(matching_branches(&schema, &mixed_section), 0);
        let mixed_route = json!({"catalogArtist":release["catalogArtist"],"catalogRelease":release["catalogRelease"],"spotifyArtistId":"0123456789ABCDEFGHIJKL"});
        assert_eq!(matching_branches(&schema, &mixed_route), 2);
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn player_panel_request_is_bounded_and_completion_is_correlated() {
        assert_eq!(
            parse_player_panel_request(&json!({"panel":"lyrics"})).unwrap(),
            PlayerPanel::Lyrics
        );
        assert_eq!(
            sanitize_player_panel_completion(PlayerPanel::Lyrics, "lyrics", "complete").unwrap(),
            json!({"panel":"lyrics","status":"complete"})
        );

        assert_eq!(
            parse_player_panel_request(&json!({"panel":"now-playing-details"})).unwrap(),
            PlayerPanel::NowPlayingDetails
        );
        assert_eq!(
            parse_player_panel_request(&json!({"panel":"now-playing"})).unwrap(),
            PlayerPanel::NowPlaying
        );
        assert_eq!(
            sanitize_player_panel_completion(PlayerPanel::NowPlaying, "now-playing", "complete")
                .unwrap(),
            json!({"panel":"now-playing","status":"complete"})
        );
        assert_eq!(
            parse_player_panel_request(&json!({"panel":"queue"})).unwrap(),
            PlayerPanel::Queue
        );
        assert_eq!(
            parse_player_panel_request(&json!({"panel":"info"})).unwrap(),
            PlayerPanel::Info
        );
        assert_eq!(
            parse_player_panel_request(&json!({"panel":"closed"})).unwrap(),
            PlayerPanel::Closed
        );
        for invalid in [
            json!({"panel":"downloads"}),
            json!({"panel":"queue","selector":"*"}),
            json!({"panel":2}),
        ] {
            assert!(parse_player_panel_request(&invalid).is_err());
        }
        assert_eq!(
            sanitize_player_panel_completion(PlayerPanel::Queue, "queue", "complete").unwrap(),
            json!({"panel":"queue","status":"complete"})
        );
        assert!(sanitize_player_panel_completion(PlayerPanel::Queue, "info", "complete").is_err());
        assert!(sanitize_player_panel_completion(PlayerPanel::Queue, "queue", "failed").is_err());
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "set_player_panel")
            .unwrap();
        assert_eq!(tool_scope("set_player_panel"), Some("control"));
        assert_eq!(
            tool["inputSchema"]["properties"]["panel"]["enum"],
            json!([
                "queue",
                "info",
                "now-playing",
                "now-playing-details",
                "lyrics",
                "closed"
            ])
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }

    #[test]
    fn public_spotify_duration_tools_have_strict_scopes_and_no_argument_schemas() {
        for (name, scope) in [
            ("repair_spotify_durations_public", "control"),
            ("cancel_public_spotify_duration_repair", "control"),
            ("public_spotify_duration_repair_running", "read"),
        ] {
            let tool = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            assert_eq!(tool_scope(name), Some(scope));
            assert_eq!(tool["scope"], scope);
            assert_eq!(tool["inputSchema"]["required"], json!([]));
            assert_eq!(tool["inputSchema"]["properties"], json!({}));
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(require_no_arguments(&json!({}), name).is_ok());
            assert!(require_no_arguments(&json!({"unexpected":true}), name).is_err());
            assert!(require_no_arguments(&json!(null), name).is_err());
        }
    }

    #[test]
    fn webview_media_inspection_is_read_only_no_argument_and_sanitizes_element_fields() {
        let sample = sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":null,"queueTrackId":"t","previewKind":"audio","currentSrc":"https://private.invalid/?token=secret",
                "media":{"present":true,"currentTime":10.25,"duration":131.0,"paused":false,"readyState":4,"networkState":2,"volume":1.0,"muted":false,"webAudioGainGraph":{"attached":true,"gainLinear":0.441,"userVolumeLinear":0.36,"contextState":"running","contextTimeSeconds":12.5},"errorCode":null,"sourcePresent":true,"sourceStable":true}
        })).unwrap();
        assert_eq!(sample["media"]["currentTime"], 10.25);
        assert_eq!(sample["media"]["volume"], 1.0);
        assert_eq!(sample["media"]["muted"], false);
        assert_eq!(sample["media"]["webAudioGainGraph"]["attached"], true);
        assert_eq!(sample["media"]["webAudioGainGraph"]["gainLinear"], 0.441);
        assert_eq!(
            sample["media"]["webAudioGainGraph"]["userVolumeLinear"],
            0.36
        );
        assert_eq!(
            sample["media"]["webAudioGainGraph"]["contextState"],
            "running"
        );
        let mut with_seek = sample.clone();
        with_seek["seekCompletion"] = json!({"target":80.,"elapsedMs":900.,"playbackRate":1.,
            "mediaPaused":false,"appPaused":false,"ownerCurrent":true,"hasError":false,"withinWindow":false,
            "privateUrl":"https://private.invalid/?token=secret"});
        let safe_seek = sanitize_webview_media_inspection(with_seek.clone()).unwrap();
        assert_eq!(safe_seek["seekCompletion"]["elapsedMs"], 900.);
        assert!(safe_seek["seekCompletion"].get("privateUrl").is_none());
        with_seek["seekCompletion"]["playbackRate"] = json!(33.);
        assert!(sanitize_webview_media_inspection(with_seek).is_err());
        let mut with_ranges = sample.clone();
        with_ranges["media"]["seeking"] = json!(true);
        with_ranges["media"]["buffered"] = json!([[0., 42.112]]);
        with_ranges["media"]["seekable"] = json!([[0., 257.]]);
        let safe = sanitize_webview_media_inspection(with_ranges.clone()).unwrap();
        assert_eq!(safe["media"]["seeking"], true);
        assert_eq!(safe["media"]["buffered"], json!([[0., 42.112]]));
        with_ranges["media"]["buffered"] = json!([[2., 1.]]);
        assert!(sanitize_webview_media_inspection(with_ranges.clone()).is_err());
        with_ranges["media"]["buffered"] = json!(vec![vec![0., 1.]; 9]);
        assert!(sanitize_webview_media_inspection(with_ranges).is_err());
        assert!(sample.get("currentSrc").is_none());
        assert!(!sample.to_string().contains("private.invalid"));
        assert!(!sample.to_string().contains("secret"));
        let mut invalid_volume = sample.clone();
        invalid_volume["media"]["volume"] = json!(1.01);
        assert!(sanitize_webview_media_inspection(invalid_volume).is_err());
        let mut invalid_graph = sample.clone();
        invalid_graph["media"]["webAudioGainGraph"]["gainLinear"] = json!(3.0);
        assert!(sanitize_webview_media_inspection(invalid_graph).is_err());
        let mut invalid_user_volume = sample.clone();
        invalid_user_volume["media"]["webAudioGainGraph"]["userVolumeLinear"] = json!(1.5);
        assert!(sanitize_webview_media_inspection(invalid_user_volume).is_err());
        let before_metadata = sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":null,"queueTrackId":"t","previewKind":"audio",
            "media":{"present":true,"currentTime":0.0,"duration":null,"paused":false,"readyState":0,"networkState":2,"errorCode":null,"sourcePresent":true,"sourceStable":true}
        })).unwrap();
        assert_eq!(before_metadata["media"]["duration"], Value::Null);
        let live_audio = sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":null,"queueTrackId":"t","previewKind":"audio",
            "media":{"present":true,"currentTime":4.0,"duration":null,"paused":false,"readyState":4,"networkState":2,"errorCode":null,"sourcePresent":true,"sourceStable":true}
        })).unwrap();
        assert_eq!(live_audio["media"]["duration"], Value::Null);
        let absent = sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":null,"sessionId":"s","sourceGeneration":null,"seekSerial":0,
            "currentIndex":-1,"queueTotal":0,"entryId":null,"queueTrackId":null,"previewKind":null,
                "media":{"present":false,"currentTime":null,"duration":null,"paused":null,"readyState":null,"networkState":null,"errorCode":null,"sourcePresent":false,"sourceStable":false}
        })).unwrap();
        assert_eq!(absent["media"]["present"], false);
        assert!(sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":null,"queueTrackId":"t","previewKind":"audio",
                "media":{"present":true,"currentTime":1e99,"duration":10,"paused":false,"readyState":4,"networkState":2,"errorCode":null,"sourcePresent":true,"sourceStable":true}
        })).is_err());
        assert!(sanitize_webview_media_inspection(json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":null,"queueTrackId":"t","previewKind":"audio",
            "media":{"present":true,"currentTime":4.0,"duration":1e99,"paused":false,"readyState":4,"networkState":2,"errorCode":null,"sourcePresent":true,"sourceStable":true}
        })).is_err());
        let before = json!({"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,"currentIndex":0,"queueTotal":1});
        let sample = before.clone();
        assert!(webview_media_identity_matches(
            &before,
            &before,
            &sample,
            &Value::Null,
            &Value::Null
        ));
        let changed = json!({"trackId":"t","sessionId":"s","sourceGeneration":8,"seekSerial":2,"currentIndex":0,"queueTotal":1});
        assert!(!webview_media_identity_matches(
            &before,
            &changed,
            &sample,
            &Value::Null,
            &Value::Null
        ));
        assert!(!webview_media_identity_matches(
            &before,
            &before,
            &sample,
            &json!("old-entry"),
            &Value::Null
        ));
    }

    #[test]
    fn live_bpm_tool_is_read_only_no_argument_and_returns_optional_estimate() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "get_live_bpm")
            .expect("live BPM tool");
        assert_eq!(tool_scope("get_live_bpm"), Some("read"));
        assert_eq!(tool["scope"], "read");
        assert_eq!(tool["inputSchema"]["properties"], json!({}));
        assert_eq!(tool["inputSchema"]["required"], json!([]));
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(require_no_arguments(&json!({}), "get_live_bpm").is_ok());
        assert!(require_no_arguments(&json!({"trackId":"arbitrary"}), "get_live_bpm").is_err());
        assert!(tool["description"]
            .as_str()
            .unwrap()
            .contains("returns null when disabled or unavailable"));
    }

    #[test]
    fn acquisition_preference_tools_are_narrow_and_updates_preserve_unrelated_settings() {
        let definitions = tool_definitions();
        for (name, scope) in [
            ("get_acquisition_preferences", "read"),
            ("set_live_bpm_enabled", "manage"),
            ("set_download_layout", "manage"),
        ] {
            let tool = definitions
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            assert_eq!(tool_scope(name), Some(scope));
            assert_eq!(tool["scope"], scope);
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        }
        let preferences_tool = definitions
            .iter()
            .find(|tool| tool["name"] == "get_acquisition_preferences")
            .unwrap();
        assert_eq!(preferences_tool["inputSchema"]["properties"], json!({}));
        assert!(require_no_arguments(&json!({}), "get_acquisition_preferences").is_ok());
        let live_bpm_tool = definitions
            .iter()
            .find(|tool| tool["name"] == "set_live_bpm_enabled")
            .unwrap();
        assert_eq!(live_bpm_tool["inputSchema"]["required"], json!(["enabled"]));
        assert_eq!(
            live_bpm_tool["inputSchema"]["properties"]["enabled"]["type"],
            "boolean"
        );
        let layout_tool = definitions
            .iter()
            .find(|tool| tool["name"] == "set_download_layout")
            .unwrap();
        assert_eq!(
            layout_tool["inputSchema"]["properties"]["layout"]["enum"],
            json!(["flat", "artistAlbum", "playlist", "lidarrJellyfin"])
        );

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("acquisition-preferences.sqlite")).unwrap();
        let mut original = Settings::default();
        original.theme = "midnight".into();
        original.music_directory = "/music/library".into();
        original.preferred_download_source = "youtube".into();
        store.save_settings(&original).unwrap();
        let initial = acquisition_preferences(&store.settings().unwrap());
        assert_eq!(
            initial,
            json!({"liveBpmEnabled":false,"downloadLayout":"lidarrJellyfin"})
        );

        let result =
            update_acquisition_preferences(&store, Some(true), Some(DownloadLayout::Playlist))
                .unwrap();
        assert_eq!(
            result,
            json!({"liveBpmEnabled":true,"downloadLayout":"playlist"})
        );
        let saved = store.settings().unwrap();
        assert!(saved.live_bpm_enabled);
        assert_eq!(saved.download_layout, DownloadLayout::Playlist);
        assert_eq!(saved.theme, "midnight");
        assert_eq!(saved.music_directory, "/music/library");
        assert_eq!(saved.preferred_download_source, "youtube");
    }

    #[test]
    fn webview_media_event_diagnostics_are_bounded_owned_and_redacted() {
        let base = json!({
            "engine":"webview","applicable":true,"trackId":"t","sessionId":"s","sourceGeneration":7,"seekSerial":2,
            "currentIndex":0,"queueTotal":1,"entryId":"e","queueTrackId":"t","previewKind":"audio",
            "media":{"present":true,"currentTime":10.0,"duration":131.0,"paused":false,"readyState":2,"networkState":2,"errorCode":null,"sourcePresent":true,"sourceStable":true},
            "diagnostics":{"owner":{"sessionId":"s","sourceGeneration":7,"entryId":"e","seekSerial":2},"sourceFormat":{"codec":"mp4a.40.2","mimeType":"audio/mp4","formatId":"140","hasVideo":false,"expectedContentLength":123456,"streamKind":"direct","url":"https://private.invalid/?token=secret"},"events":[{"atMs":20.5,"type":"watchdog-expired","readyState":2,"networkState":2,"paused":false,"currentTime":10.0,"buffered":[{"start":9.0,"end":12.0}],"url":"https://private.invalid/?token=secret","title":"private title","path":"/private/file"}]}
        });
        let mut base = base;
        base["startupDiagnostics"] = json!({
            "status":"playing", "url":"https://private.invalid/?token=secret",
            "startupFailures":(1..=10).map(|attempt| json!({"attempt":attempt,"phase":"play","mediaErrorCode":4,"elapsedMs":200,"url":"https://private.invalid/secret"})).collect::<Vec<_>>()
        });
        let safe = sanitize_webview_media_inspection(base.clone()).unwrap();
        assert_eq!(
            safe["startupDiagnostics"]["startupFailures"]
                .as_array()
                .unwrap()
                .len(),
            8
        );
        assert_eq!(
            safe["startupDiagnostics"]["startupFailures"][0]["mediaErrorCode"],
            4
        );
        assert_eq!(safe["diagnostics"]["events"][0]["type"], "watchdog-expired");
        assert_eq!(safe["diagnostics"]["events"][0]["buffered"][0]["end"], 12.0);
        assert_eq!(
            safe["diagnostics"]["sourceFormat"],
            json!({"codec":"mp4a.40.2","mimeType":"audio/mp4","formatId":"140","hasVideo":false,"expectedContentLength":123456,"streamKind":"direct"})
        );
        let mut null_format = base.clone();
        null_format["diagnostics"]["sourceFormat"] = json!({"codec":null,"mimeType":null,"formatId":null,"hasVideo":null,"expectedContentLength":null,"streamKind":"unavailable"});
        let null_safe = sanitize_webview_media_inspection(null_format).unwrap();
        assert_eq!(
            null_safe["diagnostics"]["sourceFormat"]["codec"],
            Value::Null
        );
        assert!(!safe.to_string().contains("private.invalid"));
        assert!(!safe.to_string().contains("secret"));
        assert!(!safe.to_string().contains("private title"));
        assert!(!safe.to_string().contains("/private/file"));
        let mut stale = base.clone();
        stale["diagnostics"]["owner"]["seekSerial"] = json!(1);
        assert!(sanitize_webview_media_inspection(stale).is_err());
        let mut oversized = base.clone();
        oversized["diagnostics"]["events"] = json!(vec![json!({"type":"playing"}); 65]);
        assert!(sanitize_webview_media_inspection(oversized).is_err());
        let mut malformed_format = base.clone();
        malformed_format["diagnostics"]["sourceFormat"]["codec"] =
            json!("codec\nhttps://private.invalid/token");
        assert!(sanitize_webview_media_inspection(malformed_format).is_err());
        let mut oversized_length = base;
        oversized_length["diagnostics"]["sourceFormat"]["expectedContentLength"] = json!(u64::MAX);
        assert!(sanitize_webview_media_inspection(oversized_length).is_err());
    }

    #[test]
    fn unsaved_spotify_playback_lookup_keeps_rate_limit_code() {
        let limited = remote_track_lookup_error(
            "spotify:4vQeG6xXH2uV1eD3FZvp8P",
            "RATE_LIMITED: Spotify is rate limiting requests (retry in 30 seconds, HTTP 429)",
        );
        assert_eq!(limited.code, "RATE_LIMITED");
        assert!(limited.message.contains("retry in 30 seconds"));
        assert!(limited.message.ends_with("spotify:4vQeG6xXH2uV1eD3FZvp8P"));
        assert_eq!(
            remote_track_lookup_error("spotify:4vQeG6xXH2uV1eD3FZvp8P", "network down").code,
            "OPERATION_FAILED"
        );
    }

    #[test]
    fn public_duration_repair_errors_are_sanitized() {
        assert_eq!(
            public_duration_repair_error("RATE_LIMITED: private retry metadata").code,
            "RATE_LIMITED"
        );
        assert_eq!(
            public_duration_repair_error("PUBLIC_FETCH_FAILED: https://private/path").message,
            "Public Spotify duration repair failed; check status before retrying"
        );
    }

    #[test]
    fn main_ui_capture_is_finite_and_read_only() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "capture_main_ui")
            .unwrap();
        assert_eq!(tool_scope("capture_main_ui"), Some("read"));
        assert_eq!(tool["scope"], "read");
        assert_eq!(tool["inputSchema"]["properties"], json!({}));
        assert_eq!(tool["inputSchema"]["required"], json!([]));
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(require_no_arguments(&json!({}), "capture_main_ui").is_ok());
        assert!(require_no_arguments(&json!({"window":"login"}), "capture_main_ui").is_err());
        assert!(require_no_arguments(&json!(null), "capture_main_ui").is_err());
    }

    #[test]
    fn artwork_diagnostics_redacts_private_fields_and_rejects_unbounded_data() {
        let fixture = || {
            json!({"artworkDiagnostics":{
                "urlScheme":"asset","blacklisted":true,"probeStatus":"failed",
                "probeWidth":0,"probeHeight":0,"cspBlocked":false,
                "privateUrl":"asset://localhost/private-artwork.jpg",
                "images":[
                    {"role":"footer","present":false,"complete":false,"naturalWidth":0,"naturalHeight":0,"urlScheme":"none","src":"private"},
                    {"role":"details","present":true,"complete":true,"naturalWidth":300,"naturalHeight":300,"urlScheme":"asset"}
                ]
            }})
        };
        let report = sanitize_artwork_diagnostics(&fixture()).unwrap();
        assert_eq!(report["blacklisted"], true);
        assert_eq!(report["images"][1]["naturalWidth"], 300.);
        assert!(!report.to_string().contains("private"));
        assert!(!report.to_string().contains("asset://"));
        assert!(report["probeSrcScheme"].is_null());
        assert!(report["images"][0]["srcScheme"].is_null());
        let mut fullscreen = fixture();
        fullscreen["artworkDiagnostics"]["images"].as_array_mut().unwrap().push(json!({"role":"fullscreen","present":true,"complete":true,"naturalWidth":1200,"naturalHeight":1200,"urlScheme":"https","src":"private-url"}));
        let sanitized = sanitize_artwork_diagnostics(&fullscreen).unwrap();
        assert_eq!(sanitized["images"][2]["naturalWidth"], 1200.);
        assert!(!sanitized.to_string().contains("private"));
        fullscreen["artworkDiagnostics"]["images"][2]["role"] = json!("arbitrary");
        assert!(sanitize_artwork_diagnostics(&fullscreen).is_err());
        let mut extended = fixture();
        extended["artworkDiagnostics"]["probeSrcScheme"] = json!("asset");
        extended["artworkDiagnostics"]["probeCurrentSrcScheme"] = json!("http");
        extended["artworkDiagnostics"]["probeSrcMatchesExpected"] = json!(true);
        extended["artworkDiagnostics"]["probeCurrentSrcMatchesExpected"] = json!(false);
        extended["artworkDiagnostics"]["probeOnError"] = json!(true);
        extended["artworkDiagnostics"]["privatePath"] = json!("/private/artwork.jpg");
        extended["artworkDiagnostics"]["images"][0]["srcScheme"] = json!("asset");
        extended["artworkDiagnostics"]["images"][0]["currentSrcScheme"] = json!("http");
        extended["artworkDiagnostics"]["images"][0]["srcMatchesExpected"] = json!(true);
        extended["artworkDiagnostics"]["images"][0]["currentSrcMatchesExpected"] = json!(false);
        extended["artworkDiagnostics"]["images"][0]["loadState"] = json!("failed");
        let extended_report = sanitize_artwork_diagnostics(&extended).unwrap();
        assert_eq!(extended_report["probeSrcScheme"], "asset");
        assert_eq!(extended_report["probeCurrentSrcScheme"], "http");
        assert_eq!(extended_report["probeSrcMatchesExpected"], true);
        assert_eq!(extended_report["probeCurrentSrcMatchesExpected"], false);
        assert_eq!(extended_report["probeOnError"], true);
        assert_eq!(extended_report["images"][0]["srcScheme"], "asset");
        assert_eq!(extended_report["images"][0]["currentSrcScheme"], "http");
        assert_eq!(extended_report["images"][0]["srcMatchesExpected"], true);
        assert_eq!(
            extended_report["images"][0]["currentSrcMatchesExpected"],
            false
        );
        assert_eq!(extended_report["images"][0]["loadState"], "failed");
        assert!(!extended_report.to_string().contains("private"));
        let mut invalid_extended = extended.clone();
        invalid_extended["artworkDiagnostics"]["probeCurrentSrcScheme"] = json!("file:///private");
        assert!(sanitize_artwork_diagnostics(&invalid_extended).is_err());
        let mut invalid_extended = extended.clone();
        invalid_extended["artworkDiagnostics"]["probeOnError"] = json!("true");
        assert!(sanitize_artwork_diagnostics(&invalid_extended).is_err());
        let mut invalid_extended = extended.clone();
        invalid_extended["artworkDiagnostics"]["images"][0]["srcMatchesExpected"] = json!("yes");
        assert!(sanitize_artwork_diagnostics(&invalid_extended).is_err());
        let mut invalid_extended = extended.clone();
        invalid_extended["artworkDiagnostics"]["images"][0]["loadState"] = json!("/private/path");
        assert!(sanitize_artwork_diagnostics(&invalid_extended).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["probeWidth"] = json!(32769);
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["images"][0]["naturalHeight"] = json!(-1);
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["images"][0]["urlScheme"] = json!("file:///private");
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["probeStatus"] = json!("private-error-text");
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["blacklisted"] = json!("true");
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
        let mut invalid = fixture();
        invalid["artworkDiagnostics"]["images"][0]["role"] = json!("login");
        assert!(sanitize_artwork_diagnostics(&invalid).is_err());
    }

    #[test]
    fn playback_layout_tool_is_read_only_and_requires_no_arguments() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "inspect_playback_layout")
            .unwrap();
        assert_eq!(tool["scope"], "read");
        assert_eq!(tool["inputSchema"]["required"], json!([]));
        assert_eq!(tool_scope("inspect_playback_layout"), Some("read"));
    }
    #[test]
    fn waveform_layout_diagnostics_are_bounded_and_drop_unapproved_fields() {
        let mut diagnostics = json!({
            "enabled":true,"backgroundAnalysisEnabled":false,"fullStreamAnalysisEligible":true,
            "fullStreamAnalysisState":"idle","reasonCode":"unsupported-audio-route",
            "snapshotPresent":true,"source":"observed-playback","complete":false,
            "generationMatches":true,"trackMatches":true,"durationMatches":true,
            "displayBindingMatches":true,"binCount":1200,"populatedBins":0,"coverageFraction":0.0,
            "route":"native","routeActive":false,"analyserAttached":false,
            "mediaVolume":1.0,"mediaMuted":false,"mediaGraphUserVolume":0.36,"sourceUrl":"https://private.invalid/token"
        });
        let sanitized = sanitize_waveform_diagnostics(&diagnostics).unwrap();
        assert_eq!(sanitized["reasonCode"], "unsupported-audio-route");
        assert_eq!(sanitized["route"], "native");
        for route in [
            "same-origin-relay",
            "unsupported",
            "https://private.invalid",
        ] {
            let mut invalid = diagnostics.clone();
            invalid["route"] = json!(route);
            assert!(sanitize_waveform_diagnostics(&invalid).is_err());
        }
        assert_eq!(sanitized["mediaGraphUserVolume"], 0.36);
        assert!(sanitized.get("sourceUrl").is_none());
        diagnostics["observedCache"] = json!({
            "resourceAvailable":true,"resourceStatus":"ready","bindingPrepared":true,
            "persistable":true,"trackMatches":true,"generationMatches":true,
            "memoryEntries":2,"persistentEntries":1,"sourceUrl":"https://private.invalid/token"
        });
        let sanitized = sanitize_waveform_diagnostics(&diagnostics).unwrap();
        assert_eq!(sanitized["observedCache"]["persistentEntries"], 1);
        assert!(sanitized["observedCache"].get("sourceUrl").is_none());
        for (key, value) in [
            ("persistentEntries", json!(17)),
            ("memoryEntries", json!(-1)),
            ("resourceStatus", json!("https://private.invalid")),
            ("persistable", json!("true")),
        ] {
            let mut invalid = diagnostics.clone();
            invalid["observedCache"][key] = value;
            assert!(sanitize_waveform_diagnostics(&invalid).is_err());
        }
        diagnostics["mediaMuted"] = Value::Null;
        assert!(sanitize_waveform_diagnostics(&diagnostics).unwrap()["mediaMuted"].is_null());
        diagnostics["mediaMuted"] = json!("false");
        assert!(sanitize_waveform_diagnostics(&diagnostics).is_err());
        diagnostics["mediaMuted"] = json!(false);
        diagnostics["coverageFraction"] = json!(0.75);
        assert!(sanitize_waveform_diagnostics(&diagnostics).is_err());
        diagnostics["coverageFraction"] = json!(0.0);
        diagnostics["source"] = json!("https://private.invalid");
        assert!(sanitize_waveform_diagnostics(&diagnostics).is_err());
    }
    #[test]
    fn expanded_player_layout_detects_footer_overlap_and_an_unreachable_close() {
        let mut elements = PLAYBACK_LAYOUT_ROLES.iter().map(|role| {
            let (x,y,width,height) = match *role {
                "footer" => (0.,700.,1000.,100.),
                "expanded_player" => (0.,0.,1000.,730.),
                "expanded_close" => (990.,10.,40.,40.),
                _ => (0.,0.,10.,10.),
            };
            json!({"role":role,"present":true,"visible":true,"x":x,"y":y,"width":width,"height":height,"clientWidth":width,"scrollWidth":width})
        }).collect::<Vec<_>>();
        let report = sanitize_playback_layout(
            json!({"viewport":{"width":1000,"height":800},"footerHeight":100,"elements":&elements}),
        )
        .unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert!(findings
            .iter()
            .any(|f| f["code"] == "expanded_player_footer_overlap"));
        assert!(findings
            .iter()
            .any(|f| f["code"] == "expanded_player_close_unreachable"));

        for element in &mut elements {
            if element["role"] == "expanded_close" {
                element["x"] = json!(900);
                element["y"] = json!(730);
            }
        }
        let report = sanitize_playback_layout(
            json!({"viewport":{"width":1000,"height":800},"footerHeight":100,"elements":elements}),
        )
        .unwrap();
        assert!(!report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "expanded_player_close_unreachable"));
    }

    #[test]
    fn playback_layout_reports_real_overlap_and_overflow_from_allowed_roles() {
        let elements = PLAYBACK_LAYOUT_ROLES.iter().map(|role| {
            let (x,y,width,height,client,scroll,present,visible) = match *role {
                "footer" => (0.,150.,320.,50.,320.,320.,true,true),
                "now_playing" => (0.,150.,180.,40.,180.,205.,true,true),
                "transport" => (164.,151.,140.,35.,140.,140.,true,true),
                "scrubber" => (0.,190.,180.,10.,180.,180.,true,true),
                "right" => (20.,175.,30.,10.,30.,30.,true,true),
                "quality" => (60.,170.,90.,10.,90.,108.,true,true),
                _ => (220.,24.,80.,24.,80.,80.,true,false),
            };
            json!({"role":role,"present":present,"visible":visible,"x":x,"y":y,"width":width,"height":height,"clientWidth":client,"scrollWidth":scroll})
        }).collect::<Vec<_>>();
        // The 16px overlap between the now-playing and transport rectangles is intentional test input.
        assert_eq!(elements.len(), PLAYBACK_LAYOUT_ROLES.len());
        let report = sanitize_playback_layout(
            json!({"viewport":{"width":320,"height":200},"footerHeight":50,"elements":elements}),
        )
        .unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert!(findings
            .iter()
            .any(|f| f["code"] == "overlap" && f["roles"] == json!(["now_playing", "transport"])));
        assert!(findings
            .iter()
            .any(|f| f["code"] == "overlap" && f["roles"] == json!(["now_playing", "right"])));
        assert!(!findings
            .iter()
            .any(|f| f["code"] == "overlap" && f["roles"] == json!(["now_playing", "quality"])));
        assert!(findings
            .iter()
            .any(|f| f["code"] == "horizontal_overflow" && f["roles"] == json!(["now_playing"])));
    }
    #[test]
    fn playback_layout_reports_queue_header_clipping_and_control_overlaps() {
        let elements = PLAYBACK_LAYOUT_ROLES.iter().map(|role| {
            let (x,y,width,height,present,visible) = match *role {
                "footer" => (0.,550.,320.,50.,true,true),
                "now_playing" => (0.,550.,80.,30.,true,true),
                "transport" => (100.,550.,80.,30.,true,true),
                "next_recording" => (150.,550.,30.,30.,true,true),
                "scrubber" => (0.,590.,180.,8.,true,true),
                "right" => (280.,590.,40.,8.,true,true),
                "quality" | "error" | "expanded_player" | "expanded_artwork" | "expanded_close" | "expanded_cards" => (0.,0.,0.,0.,false,false),
                "queue_panel" => (40.,0.,280.,500.,true,true),
                "queue_header" => (41.,1.,278.,64.,true,true),
                "queue_title" => (58.,20.,64.,22.,true,true),
                "identify" => (136.,18.,82.,34.,true,true),
                "queue_close" => (232.,18.,24.,34.,true,true),
                "panel_close" => (270.,82.,28.,34.,true,true),
                _ => unreachable!(),
            };
            json!({"role":role,"present":present,"visible":visible,"x":x,"y":y,"width":width,"height":height,"clientWidth":width,"scrollWidth":width})
        }).collect::<Vec<_>>();
        let report = sanitize_playback_layout(
            json!({"viewport":{"width":320,"height":600},"footerHeight":50,"elements":elements}),
        )
        .unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert!(!findings
            .iter()
            .any(|finding| finding["code"] == "queue_header_clipping"));
        assert!(!findings.iter().any(|finding| finding["code"] == "overlap"
            && finding["roles"] == json!(["queue_title", "identify"])));
        let clipped = PLAYBACK_LAYOUT_ROLES.iter().map(|role| {
            let mut item = json!({"role":role,"present":false,"visible":false,"x":0,"y":0,"width":0,"height":0,"clientWidth":0,"scrollWidth":0});
            match *role {
                "queue_panel" => item = json!({"role":role,"present":true,"visible":true,"x":40,"y":0,"width":280,"height":500,"clientWidth":280,"scrollWidth":280}),
                "queue_header" => item = json!({"role":role,"present":true,"visible":true,"x":41,"y":1,"width":278,"height":64,"clientWidth":278,"scrollWidth":278}),
                "queue_title" => item = json!({"role":role,"present":true,"visible":true,"x":58,"y":20,"width":64,"height":22,"clientWidth":64,"scrollWidth":64}),
                "identify" => item = json!({"role":role,"present":true,"visible":true,"x":270,"y":18,"width":82,"height":34,"clientWidth":82,"scrollWidth":82}),
                "panel_close" => item = json!({"role":role,"present":true,"visible":true,"x":270,"y":82,"width":28,"height":34,"clientWidth":28,"scrollWidth":28}),
                _ => {}
            }
            item
        }).collect::<Vec<_>>();
        let clipped = sanitize_playback_layout(
            json!({"viewport":{"width":400,"height":600},"footerHeight":50,"elements":clipped}),
        )
        .unwrap();
        assert!(clipped["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["code"] == "queue_header_clipping"
                && finding["roles"] == json!(["queue_header", "identify"])));
    }

    #[test]
    fn playback_layout_accepts_only_sanitized_track_state_counts() {
        let elements=PLAYBACK_LAYOUT_ROLES.iter().map(|role|json!({"role":role,"present":true,"visible":true,"x":0,"y":0,"width":10,"height":10,"clientWidth":10,"scrollWidth":10})).collect::<Vec<_>>();
        let track_lists = PLAYBACK_TRACK_LIST_ROLES.iter().map(|role| {
            json!({"role":role,"visibleRows":4,"playing":1,"paused":1,"buffering":1,"loadedLogicalRows":10000,"visibleSelectedRows":2,"visibleCheckboxes":4,"visibleCheckedCheckboxes":2,"visibleReorderHandles":4,"trackId":"PRIVATE-ID","title":"PRIVATE TITLE","url":"https://private.invalid","trackNames":["PRIVATE TITLE"]})
        }).collect::<Vec<_>>();
        let result = sanitize_playback_layout(
            json!({"viewport":{"width":100,"height":100},"footerHeight":10,"elements":elements,"trackListsCounts":track_lists}),
        ).unwrap();
        assert_eq!(
            result["trackListsCounts"].as_array().unwrap().len(),
            PLAYBACK_TRACK_LIST_ROLES.len()
        );
        assert_eq!(
            result["trackListsCounts"][0],
            json!({"role":"search","visibleRows":4,"playing":1,"paused":1,"buffering":1,"loadedLogicalRows":10000,"visibleSelectedRows":2,"visibleCheckboxes":4,"visibleCheckedCheckboxes":2,"visibleReorderHandles":4})
        );
        let serialized = result.to_string();
        assert!(!serialized.contains("PRIVATE-ID"));
        assert!(!serialized.contains("PRIVATE TITLE"));
        assert!(!serialized.contains("private.invalid"));
        assert!(!serialized.contains("trackNames"));
    }

    #[test]
    fn playback_layout_rejects_unknown_or_inconsistent_track_counts() {
        assert!(sanitize_track_list_counts(&json!({"trackListsCounts":[{"role":"custom","visibleRows":0,"playing":0,"paused":0,"buffering":0}]})).is_err());
        let inconsistent = json!({"trackListsCounts":[
            {"role":"search","visibleRows":0,"playing":1,"paused":0,"buffering":0},
            {"role":"library","visibleRows":0,"playing":0,"paused":0,"buffering":0},
            {"role":"history","visibleRows":0,"playing":0,"paused":0,"buffering":0},
            {"role":"artist","visibleRows":0,"playing":0,"paused":0,"buffering":0},
            {"role":"remote","visibleRows":0,"playing":0,"paused":0,"buffering":0}
        ]});
        assert!(sanitize_track_list_counts(&inconsistent).is_err());

        let base = json!({"role":"library","visibleRows":2,"playing":0,"paused":0,"buffering":0});
        let with_library = |library: Value| {
            json!({"trackListsCounts":PLAYBACK_TRACK_LIST_ROLES.iter().map(|role| {
                if *role == "library" { library.clone() }
                else { json!({"role":role,"visibleRows":0,"playing":0,"paused":0,"buffering":0}) }
            }).collect::<Vec<_>>()})
        };
        let legacy = sanitize_track_list_counts(&with_library(base.clone())).unwrap();
        assert!(legacy[1].get("loadedLogicalRows").is_none());
        assert!(legacy[1].get("visibleCheckboxes").is_none());
        let mut status_row_case = base.clone();
        status_row_case["loadedLogicalRows"] = json!(1);
        let sanitized = sanitize_track_list_counts(&with_library(status_row_case)).unwrap();
        assert_eq!(sanitized[1]["loadedLogicalRows"], json!(1));
        assert_eq!(sanitized[1]["visibleRows"], json!(2));
        let mut invalid = base.clone();
        invalid["loadedLogicalRows"] = json!(MAX_PLAYBACK_TRACK_LIST_ROWS + 1);
        assert!(sanitize_track_list_counts(&with_library(invalid)).is_err());
        let mut invalid = base.clone();
        invalid["visibleCheckboxes"] = json!(1);
        invalid["visibleCheckedCheckboxes"] = json!(2);
        assert!(sanitize_track_list_counts(&with_library(invalid)).is_err());
        let mut invalid = base.clone();
        invalid["visibleSelectedRows"] = json!(MAX_PLAYBACK_TRACK_LIST_ROWS + 1);
        assert!(sanitize_track_list_counts(&with_library(invalid)).is_err());
        let mut invalid = base;
        invalid["visibleReorderHandles"] = json!("unknown");
        assert!(sanitize_track_list_counts(&with_library(invalid)).is_err());
    }

    #[test]
    fn playback_layout_drops_nonallowlisted_payload_fields() {
        let elements=PLAYBACK_LAYOUT_ROLES.iter().map(|role|json!({"role":role,"present":true,"visible":true,"x":0,"y":0,"width":10,"height":10,"clientWidth":10,"scrollWidth":10,"title":"private"})).collect::<Vec<_>>();
        let result = sanitize_playback_layout(
            json!({"viewport":{"width":100,"height":100},"footerHeight":10,"elements":elements}),
        )
        .unwrap();
        assert!(result["elements"][0].get("title").is_none());
    }
    #[test]
    fn advertised_discovery_sources_are_accepted_by_request_validation() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "discover_music")
            .unwrap();
        let advertised = tool["inputSchema"]["properties"]["sourceIds"]["items"]["enum"]
            .as_array()
            .unwrap();
        assert!(advertised
            .iter()
            .any(|source| source.as_str() == Some("monochrome")));
        for source in advertised {
            assert!(validate_discovery_sources(&[source.as_str().unwrap().to_owned()]).is_ok());
        }
        assert!(validate_discovery_sources(&["unrecognized-provider".into()]).is_err());
    }
    #[test]
    fn discovery_cursor_schema_matches_the_decoder_protocol_limit() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "discover_music")
            .unwrap();
        assert_eq!(
            tool["inputSchema"]["properties"]["cursor"]["maxLength"],
            crate::discovery::MAX_DISCOVERY_CURSOR_LENGTH
        );
    }

    #[test]
    fn playing_audio_identification_tools_require_control_and_share_a_bounded_uuid() {
        let tools = tool_definitions();
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == "identify_playing_track")
            .expect("playing audio identification tool");
        let cancel = tools
            .iter()
            .find(|tool| tool["name"] == "cancel_playing_track_identification")
            .expect("identification cancellation tool");
        assert_eq!(tool_scope("identify_playing_track"), Some("control"));
        assert_eq!(
            tool_scope("cancel_playing_track_identification"),
            Some("control")
        );
        assert_eq!(tool["inputSchema"]["required"], json!([]));
        assert_eq!(
            tool["inputSchema"]["properties"]["captureId"]["maxLength"],
            36
        );
        assert_eq!(cancel["inputSchema"]["required"], json!(["captureId"]));
        assert_eq!(
            cancel["inputSchema"]["properties"]["captureId"]["maxLength"],
            36
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(cancel["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            parse_identification_capture_id(&json!({}), false).unwrap(),
            None
        );
        assert_eq!(
            parse_identification_capture_id(
                &json!({"captureId":"123e4567-e89b-12d3-a456-426614174000"}),
                false
            )
            .unwrap(),
            Some("123e4567-e89b-12d3-a456-426614174000".into())
        );
        for arguments in [
            json!({"captureId":"not-a-uuid"}),
            json!({"captureId":"123e4567e89b12d3a456426614174000"}),
            json!({"captureId":"123e4567-e89b-12d3-a456-426614174000","command":"other"}),
            json!({}),
        ] {
            assert!(parse_identification_capture_id(&arguments, true).is_err());
        }
    }

    #[test]
    fn mcp_identification_cancel_tombstones_both_backends_before_identify_arrives() {
        let capture_id = Uuid::parse_str("123e4567-e89b-12d3-a456-426614174000")
            .unwrap()
            .to_string();
        let native = crate::playing_track_identification::PlayingTrackIdentifications::default();
        let webview = crate::webview_identification::WebViewIdentification::default();
        assert!(cancel_identification_registries(
            &capture_id,
            |id| native.cancel(id),
            |id| webview.cancel_pcm_capture(id),
        ));
        assert!(native.begin(Some(capture_id.clone())).is_err());
        assert!(webview.begin_pcm_capture(capture_id).is_err());
    }

    #[test]
    fn app_status_exposes_only_sanitized_managed_provider_qualification() {
        let status = crate::managed_provider_session::ManagedProviderSessionStatus {
            native_login_available: true,
            enabled: true,
            running: true,
            mode: "background".into(),
            spotify_account_id: Some("private-account-id".into()),
            youtube_account_id: None,
            pending_youtube_account_id: None,
            pending_youtube_display_name: None,
            account_revisions: std::collections::BTreeMap::from([("spotify".into(), 2)]),
            connection_seen: true,
            message: "contains a friendly message".into(),
            transport: "native-webview-http".into(),
            credential_storage: "os-keyring".into(),
            youtube_login_page: Some("google-accounts".into()),
            youtube_reconnect_required: true,
        };
        let safe = managed_provider_qualification_status(&status);
        assert_eq!(safe["confirmedAccounts"]["spotify"], true);
        assert_eq!(safe["confirmedAccounts"]["youtube"], false);
        assert_eq!(safe["accountRevisions"]["spotify"], 2);
        assert_eq!(safe["mode"], "background");
        assert_eq!(safe["transport"], "native-webview-http");
        assert_eq!(safe["credentialStorage"], "os-keyring");
        assert_eq!(safe["youtubeLoginPage"], "google-accounts");
        assert_eq!(safe["youtubeReconnectRequired"], true);
        assert!(safe.get("spotifyAccountId").is_none());
        assert!(safe.get("youtubeAccountId").is_none());
        assert!(safe.get("message").is_none());
        assert!(!safe.to_string().contains("private-account-id"));
    }

    #[test]
    fn provider_session_tools_require_control_and_accept_no_credentials() {
        assert_eq!(
            tool_scope("get_managed_provider_session_status"),
            Some("read")
        );
        for name in [
            "start_managed_provider_login",
            "confirm_managed_provider_account",
            "start_managed_provider_background",
            "stop_managed_provider_session",
            "return_youtube_login_to_music",
        ] {
            assert_eq!(tool_scope(name), Some("control"));
            let definition = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            let properties = definition["inputSchema"]["properties"].as_object().unwrap();
            if name == "return_youtube_login_to_music"
                || name == "start_managed_provider_background"
                || name == "stop_managed_provider_session"
            {
                assert!(properties.is_empty());
            } else {
                assert!(properties.keys().all(|key| key == "provider"));
            }
            assert_eq!(definition["inputSchema"]["additionalProperties"], false);
        }
    }

    #[test]
    fn chapter_ids_and_ranges_are_stable_and_bounded() {
        let first = registered_chapter_id("recording-1", "chapter-2");
        assert_eq!(first, "chapter:recording-1:chapter-2");
        assert_eq!(first, registered_chapter_id("recording-1", "chapter-2"));
        let chapter = Chapter {
            id: "chapter-2".into(),
            title: "Part".into(),
            start_seconds: 5.0,
            end_seconds: 10.0,
            confidence: "high".into(),
            suggested_track: None,
            suggestion_confidence: None,
        };
        assert!(valid_chapter(&chapter, Some(10.0)));
        assert!(!valid_chapter(
            &Chapter {
                end_seconds: 11.0,
                ..chapter.clone()
            },
            Some(10.0)
        ));
        assert!(!valid_chapter(
            &Chapter {
                start_seconds: f64::NAN,
                ..chapter
            },
            None
        ));
    }
    #[test]
    fn new_automation_tools_have_explicit_scopes_and_schemas() {
        for (name, scope) in [
            ("discover_music", "read"),
            ("poll_music_search", "read"),
            ("inspect_source_chapters", "read"),
            ("get_autotag_status", "read"),
            ("retry_autotag", "manage"),
            ("repair_download_source_tags", "manage"),
            ("review_autotag_candidate", "manage"),
            ("apply_autotag_review", "manage"),
            ("play_chapter", "control"),
        ] {
            assert_eq!(tool_scope(name), Some(scope));
            let definition = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            assert_eq!(definition["scope"], scope);
            assert_eq!(definition["inputSchema"]["additionalProperties"], false);
            if name == "repair_download_source_tags" {
                assert_eq!(definition["inputSchema"]["required"], json!(["assetId"]));
                assert_eq!(
                    definition["inputSchema"]["properties"]["assetId"]["maxLength"],
                    300
                );
            }
        }
    }
    #[test]
    fn radio_mcp_tools_have_narrow_scopes_bounded_inputs_and_stable_track_identity() {
        for (name, scope) in [
            ("list_radio_stations", "read"),
            ("get_radio_playlist_option", "read"),
            ("list_radio_playlist_targets", "read"),
            ("set_radio_playlist_option", "control"),
            ("search_radio_stations", "read"),
            ("get_station_details", "read"),
            ("play_radio_station", "control"),
            ("add_radio_station", "control"),
            ("add_custom_radio_station", "control"),
            ("edit_radio_station_url", "control"),
            ("remove_radio_station", "control"),
            ("rename_radio_station", "control"),
        ] {
            assert_eq!(tool_scope(name), Some(scope));
            let definition = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .expect("radio tool definition");
            assert_eq!(definition["scope"], scope);
            assert_eq!(definition["inputSchema"]["additionalProperties"], false);
        }
        let capture = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "set_radio_playlist_option")
            .unwrap();
        assert_eq!(
            capture["inputSchema"]["required"],
            json!(["stationId", "enabled"])
        );
        assert_eq!(
            capture["inputSchema"]["properties"]["enabled"]["type"],
            "boolean"
        );
        assert_eq!(
            capture["inputSchema"]["properties"]["collectionId"]["maxLength"],
            120
        );
        let targets = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "list_radio_playlist_targets")
            .unwrap();
        assert_eq!(targets["inputSchema"]["required"], json!([]));
        let search = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "search_radio_stations")
            .unwrap();
        assert_eq!(search["inputSchema"]["properties"]["limit"]["maximum"], 50);
        assert_eq!(
            search["inputSchema"]["properties"]["query"]["maxLength"],
            100
        );
        assert_eq!(search["inputSchema"]["anyOf"].as_array().unwrap().len(), 3);
        let definitions = tool_definitions();
        let custom = definitions
            .iter()
            .find(|tool| tool["name"] == "add_custom_radio_station")
            .unwrap();
        assert_eq!(custom["inputSchema"]["required"], json!(["name", "url"]));
        assert_eq!(custom["inputSchema"]["additionalProperties"], false);
        let edit = definitions
            .iter()
            .find(|tool| tool["name"] == "edit_radio_station_url")
            .unwrap();
        assert_eq!(edit["inputSchema"]["required"], json!(["stationId", "url"]));
        assert_eq!(edit["inputSchema"]["properties"]["url"]["maxLength"], 2048);
        assert_eq!(edit["inputSchema"]["additionalProperties"], false);
        let add = definitions
            .iter()
            .find(|tool| tool["name"] == "add_radio_station")
            .unwrap();
        assert_eq!(add["inputSchema"]["required"], json!(["station"]));
        assert_eq!(add["inputSchema"]["additionalProperties"], false);

        let station = crate::radio::get_radio_stations()
            .into_iter()
            .find(|station| station.id == "main")
            .unwrap();
        let track = radio_station_track(&station);
        assert_eq!(track.id, "radio:main");
        assert_eq!(track.provider, "radio");
        assert_eq!(track.provider_id, "main");
        assert_eq!(track.provenance["sourceKind"], "radio");
        assert_eq!(track.provenance["radioStreamUrl"], station.stream_url);

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let saved = store.save_track(&track).unwrap();
        assert_eq!(saved.id, "radio:main");
        assert_eq!(saved.provider, "radio");
        assert_eq!(saved.provider_id, "main");
        assert_eq!(saved.provenance["sourceKind"], "radio");
        assert_eq!(saved.provenance["radioStreamUrl"], station.stream_url);

        let station = crate::radio::get_radio_stations()
            .into_iter()
            .find(|station| station.id == "the-north")
            .unwrap();
        let track = radio_station_track(&station);
        assert_eq!(track.id, "radio:the-north");
        assert_eq!(track.provider, "radio");
        assert_eq!(track.artist, "Internet Radio");
    }
    #[test]
    fn chapter_candidate_urls_are_provider_scoped() {
        let candidate = Candidate {
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abc".into(),
            ..Candidate::default()
        };
        assert!(validate_public_candidate(&candidate).is_ok());
        assert!(validate_public_candidate(&Candidate {
            url: "http://www.youtube.com/watch?v=abc".into(),
            ..candidate.clone()
        })
        .is_err());
        assert!(validate_public_candidate(&Candidate {
            url: "https://127.0.0.1/".into(),
            ..candidate
        })
        .is_err());
    }
    #[test]
    fn queue_modes_are_explicit_and_validated() {
        assert_eq!(
            queue_mode(&json!({"mode":"replace"})).unwrap(),
            Some("replace".into())
        );
        assert!(queue_mode(&json!({})).unwrap().is_none());
        assert_eq!(
            queue_mode(&json!({"mode":"unsupported"})).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
        let tools = tool_definitions();
        let queue = tools
            .iter()
            .find(|tool| tool["name"] == "queue_tracks")
            .unwrap();
        assert_eq!(
            queue["inputSchema"]["properties"]["mode"]["enum"],
            json!(["append", "replace", "next"])
        );
    }
    #[test]
    fn origins_are_restricted() {
        let mut h = HeaderMap::new();
        assert!(origin_allowed(&h));
        h.insert("origin", "https://example.com".parse().unwrap());
        assert!(!origin_allowed(&h));
        h.insert("origin", "tauri://localhost".parse().unwrap());
        assert!(origin_allowed(&h));
        h.insert("origin", "http://localhost:43321".parse().unwrap());
        assert!(origin_allowed(&h));
        h.insert("origin", "http://localhost.attacker.test".parse().unwrap());
        assert!(!origin_allowed(&h));
    }
    #[test]
    fn bearer_token_is_required() {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer abc".parse().unwrap());
        assert!(authorized(&h, "abc"));
        assert!(!authorized(&h, "abd"));
    }
    #[test]
    fn permission_defaults_are_scoped() {
        assert!(AutomationPermissions::default().read);
        assert!(AutomationPermissions::default().control);
        assert!(!AutomationPermissions::default().manage);
    }
    #[test]
    fn tool_names_have_explicit_scopes() {
        for v in tool_definitions() {
            let n = v["name"].as_str().unwrap();
            assert!(tool_scope(n).is_some());
        }
        for name in [
            "search_audio_sources",
            "download_jobs",
            "analysis_status",
            "playback_state",
            "get_app_status",
        ] {
            assert_eq!(tool_scope(name), Some("read"));
        }
        assert_eq!(tool_scope("list_remote_playlists"), Some("read"));
        let exact_track = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "get_remote_track")
            .expect("exact remote track tool");
        assert_eq!(tool_scope("get_remote_track"), Some("read"));
        assert_eq!(
            exact_track["inputSchema"]["required"],
            json!(["provider", "trackId"])
        );
        assert_eq!(
            exact_track["inputSchema"]["properties"]["trackId"]["pattern"],
            "^[A-Za-z0-9]{22}$"
        );
        assert_eq!(exact_track["inputSchema"]["additionalProperties"], false);
        let crosswalk = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "prepare_spotify_recording_crosswalk")
            .expect("Spotify recording crosswalk tool");
        assert_eq!(
            tool_scope("prepare_spotify_recording_crosswalk"),
            Some("read")
        );
        assert_eq!(
            crosswalk["inputSchema"]["required"],
            json!(["trackId", "requestId"])
        );
        assert_eq!(
            crosswalk["inputSchema"]["properties"]["trackId"]["pattern"],
            "^[A-Za-z0-9]{22}$"
        );
        assert_eq!(
            crosswalk["inputSchema"]["properties"]["musicBrainzRecordingIdHint"]["pattern"],
            "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"
        );
        assert_eq!(crosswalk["inputSchema"]["additionalProperties"], false);
        for (name, id_key) in [
            ("get_remote_artist", "artistId"),
            ("browse_remote_artist_tracks", "artistId"),
            ("get_remote_album_tracks", "albumId"),
        ] {
            let tool = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .expect("Spotify browse tool");
            assert_eq!(tool_scope(name), Some("read"));
            assert_eq!(tool["inputSchema"]["required"], json!([id_key]));
            assert_eq!(
                tool["inputSchema"]["properties"][id_key]["pattern"],
                "^[A-Za-z0-9]{22}$"
            );
            assert_eq!(
                tool["inputSchema"]["properties"]["cursor"]["type"],
                json!(["string", "null"])
            );
            assert_eq!(
                tool["inputSchema"]["properties"]["cursor"]["pattern"],
                "^[0-9]{1,6}$"
            );
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        }
        assert_eq!(tool_scope("get_playlist_sync_preview"), Some("read"));
        assert_eq!(tool_scope("import_remote_playlists"), Some("control"));
        assert_eq!(tool_scope("apply_playlist_sync_preview"), Some("manage"));
        assert_eq!(tool_scope("list_track_files"), Some("read"));
        assert_eq!(tool_scope("set_preferred_track_file"), Some("control"));
        assert_eq!(tool_scope("choose_play_anyway_source"), Some("manage"));
        assert_eq!(
            tool_scope("clear_user_chosen_playback_source"),
            Some("manage")
        );
        let tools = tool_definitions();
        let choose = tools
            .iter()
            .find(|tool| tool["name"] == "choose_play_anyway_source")
            .unwrap();
        assert_eq!(choose["scope"], "manage");
        assert_eq!(
            choose["inputSchema"]["required"],
            json!(["trackId", "candidateId"])
        );
        for name in [
            "search_playback_history",
            "list_playback_history",
            "get_playback_history_entry",
        ] {
            assert_eq!(tool_scope(name), Some("read"));
            assert!(playback_history_tool(name).is_some());
            let tool = tool_definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .expect("history tool is registered");
            assert_eq!(tool["scope"], "read");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        }
        let search = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "search_playback_history")
            .unwrap();
        for key in [
            "query",
            "provider",
            "stationId",
            "from",
            "to",
            "sort",
            "offset",
            "limit",
        ] {
            assert!(search["inputSchema"]["properties"].get(key).is_some());
        }
        assert_eq!(
            search["inputSchema"]["properties"]["sort"]["enum"],
            json!(["newest", "oldest"])
        );
        let get_entry = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "get_playback_history_entry")
            .unwrap();
        assert_eq!(get_entry["inputSchema"]["required"], json!(["sessionId"]));
        let playlist = tool_definitions()
            .into_iter()
            .find(|v| v["name"] == "get_playlist")
            .unwrap();
        for key in ["playlistId", "snapshotId", "offset", "limit"] {
            assert!(playlist["inputSchema"]["properties"].get(key).is_some());
        }
        for name in ["download_jobs", "analysis_status"] {
            let tool = tool_definitions()
                .into_iter()
                .find(|v| v["name"] == name)
                .unwrap();
            assert!(tool["inputSchema"]["properties"].get("offset").is_some());
            assert!(tool["inputSchema"]["properties"].get("limit").is_some());
        }
    }
    #[test]
    fn spotify_browse_arguments_validate_ids_and_numeric_cursors() {
        assert!(spotify_id_arg(&json!({"id":"0123456789ABCDEFGHIJKL"}), "id").is_ok());
        assert!(spotify_id_arg(&json!({"id":"too-short"}), "id").is_err());
        assert!(spotify_id_arg(&json!({"id":"0123456789ABCDEFGHIJK!"}), "id").is_err());
        assert_eq!(
            numeric_spotify_cursor_arg(&json!({"cursor":"30"}))
                .unwrap()
                .as_deref(),
            Some("30")
        );
        assert_eq!(numeric_spotify_cursor_arg(&json!({})).unwrap(), None);
        assert_eq!(
            numeric_spotify_cursor_arg(&json!({"cursor":null})).unwrap(),
            None
        );
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"100001"})).is_err());
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"3.5"})).is_err());
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"030"})).is_err());
    }
    #[test]
    fn playback_history_search_options_are_bounded_and_validated() {
        let options = playback_history_search_options(&json!({
            "query":"  Night Drive ", "provider":"youtube", "stationId":"station-1", "from":"2026-01-02",
            "to":"2026-01-05T12:30:00Z", "sort":"oldest", "sortField":"duration", "direction":"desc",
            "minDurationSeconds":60, "maxDurationSeconds":240, "offset":4, "limit":9
        }))
        .unwrap();
        assert_eq!(options.query.as_deref(), Some("Night Drive"));
        assert_eq!(options.provider.as_deref(), Some("youtube"));
        assert_eq!(options.station_id.as_deref(), Some("station-1"));
        assert_eq!(options.sort.as_deref(), Some("oldest"));
        assert_eq!(options.sort_field.as_deref(), Some("duration"));
        assert_eq!(options.direction.as_deref(), Some("desc"));
        assert_eq!(options.min_duration_seconds, Some(60.0));
        assert_eq!(options.max_duration_seconds, Some(240.0));
        assert_eq!((options.limit, options.offset), (9, 4));
        assert!(playback_history_search_options(&json!({
            "from":"2026-01-02T12:30:00Z", "to":"2026-01-02"
        }))
        .is_ok());
        assert!(playback_history_search_options(&json!({"from":"yesterday"})).is_err());
        assert!(playback_history_search_options(&json!({"sort":"random"})).is_err());
        assert!(playback_history_search_options(&json!({"sortField":"title desc"})).is_err());
        assert!(playback_history_search_options(&json!({"direction":"sideways"})).is_err());
        assert!(playback_history_search_options(&json!({"minDurationSeconds":-1})).is_err());
        assert!(playback_history_search_options(
            &json!({"minDurationSeconds":120,"maxDurationSeconds":60})
        )
        .is_err());
        assert!(
            playback_history_search_options(&json!({"from":"2026-03-03","to":"2026-03-02"}))
                .is_err()
        );
        assert!(playback_history_search_options(&json!({"limit":101})).is_err());
        assert!(playback_history_search_options(&json!({"limit":0})).is_err());
        assert!(playback_history_search_options(&json!({"offset":1000001})).is_err());
        assert!(playback_history_search_options(&json!({"sql":"select *"})).is_err());
        assert!(playback_history_search_options(&Value::Null).is_ok());
        assert!(playback_history_search_options(&json!({"provider":"you\ntube"})).is_err());
        assert_eq!(
            playback_history_session_id(&json!({"sessionId":"session-123"})).unwrap(),
            "session-123"
        );
        assert_eq!(
            playback_history_session_id(&json!({"sessionId":"session-123","clear":true}))
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    #[test]
    fn playback_history_output_hides_local_paths_and_keeps_stable_ids() {
        let entry = crate::playback_history::PlaybackHistoryEntry {
            session_id: "stable-session-id".into(),
            played_at: "2026-10-14T12:00:00Z".into(),
            provider: "local".into(),
            track: Track {
                id: "recording:stable-id".into(),
                artwork_url: Some(
                    "asset://localhost/%2Fhome%2Flistener%2FMusic%2Fcover.jpg".into(),
                ),
                local_path: Some("/secret/music/file.flac".into()),
                provenance: json!({"sourcePath":"/secret/music/file.flac","safe":"kept"}),
                ..Track::default()
            },
            chapter: Some(json!({"chapterId":"c1","path":"/secret/music/file.flac"})),
        };
        let value = safe_playback_history_entry(entry.clone());
        assert_eq!(value["sessionId"], "stable-session-id");
        assert_eq!(value["track"]["id"], "recording:stable-id");
        assert_eq!(value["track"]["provenance"]["safe"], "kept");
        assert!(value["track"].get("localPath").is_none());
        assert!(value["track"].get("artworkUrl").is_none());
        assert!(value["track"]["provenance"].get("sourcePath").is_none());
        assert!(value["chapter"].get("path").is_none());
        let page = crate::playback_history::PlaybackHistoryPage {
            items: vec![entry],
            total: 1,
            has_more: false,
        };
        let page = safe_playback_history_page(page);
        assert!(page["items"][0]["track"]["provenance"]
            .get("sourcePath")
            .is_none());
        assert!(page["items"][0]["chapter"].get("path").is_none());

        let remote = safe_track(Track {
            artwork_url: Some("https://cdn.example.test/cover.jpg".into()),
            ..Track::default()
        });
        assert_eq!(remote["artworkUrl"], "https://cdn.example.test/cover.jpg");
        let file_url = safe_track(Track {
            artwork_url: Some("file:///secret/music/cover.jpg".into()),
            ..Track::default()
        });
        assert!(file_url.get("artworkUrl").is_none());
    }
    #[test]
    fn release_tracks_tool_requires_release_and_artist_references() {
        let tool = tool_definitions()
            .into_iter()
            .find(|v| v["name"] == "get_release_tracks")
            .unwrap();
        assert_eq!(tool["scope"], "read");
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["release", "artist"])
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["release"]["properties"]["release"]["required"],
            json!(["provider", "id"])
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);

        let args = json!({
            "artist":{"provider":"musicbrainz","id":"artist-id"},
            "release":{
                "release":{"provider":"musicbrainz","id":"release-id"},
                "title":"Example release","sourceUrl":"https://musicbrainz.org/release/release-id",
                "credits":[]
            }
        });
        assert_eq!(artist_arg(&args).unwrap().id, "artist-id");
        assert_eq!(release_arg(&args).unwrap().release.id, "release-id");
        assert_eq!(
            release_arg(&json!({"release":{}})).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
    }

    #[test]
    fn slow_artist_catalog_tools_are_read_scoped_and_paged() {
        let definitions = tool_definitions();
        let discography = definitions
            .iter()
            .find(|tool| tool["name"] == "get_artist_discography")
            .unwrap();
        assert_eq!(tool_scope("get_artist_discography"), Some("read"));
        assert_eq!(discography["scope"], "read");
        assert_eq!(discography["inputSchema"]["required"], json!(["artist"]));
        assert_eq!(discography["inputSchema"]["additionalProperties"], false);

        let editions = definitions
            .iter()
            .find(|tool| tool["name"] == "get_release_editions")
            .unwrap();
        assert_eq!(tool_scope("get_release_editions"), Some("read"));
        assert_eq!(editions["scope"], "read");
        assert_eq!(
            editions["inputSchema"]["required"],
            json!(["release", "artist"])
        );
        assert_eq!(
            editions["inputSchema"]["properties"]["cursor"]["type"],
            "string"
        );
        assert_eq!(editions["inputSchema"]["additionalProperties"], false);

        let args = json!({
            "artist":{"provider":"musicbrainz","id":"00000000-0000-4000-8000-000000000001"},
            "release":{
                "release":{"provider":"musicbrainz","id":"00000000-0000-4000-8000-000000000002"},
                "title":"Example release",
                "sourceUrl":"https://musicbrainz.org/release-group/00000000-0000-4000-8000-000000000002",
                "credits":[]
            },
            "cursor":"opaque-page-token"
        });
        assert_eq!(
            artist_arg(&args).unwrap().id,
            "00000000-0000-4000-8000-000000000001"
        );
        assert_eq!(
            release_arg(&args).unwrap().release.id,
            "00000000-0000-4000-8000-000000000002"
        );
        assert_eq!(cursor_arg(&args).unwrap(), Some("opaque-page-token"));
        assert_eq!(
            cursor_arg(&json!({"cursor":42})).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
    }

    #[test]
    fn assess_download_source_is_read_only_and_uses_saved_track_identity() {
        assert_eq!(tool_scope("assess_download_source"), Some("read"));
        let tool = tool_definitions()
            .into_iter()
            .find(|v| v["name"] == "assess_download_source")
            .expect("download assessment tool is registered");
        assert_eq!(tool["scope"], "read");
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["trackId", "candidate"])
        );
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }

    #[test]
    fn assess_download_source_uses_saved_flexible_matching_options() {
        use crate::recording_match::{
            AlternativeKind, FlexibleMatchingOptions, MatchAction, MatchLevel, MatchRelationship,
        };

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("automation-assess.sqlite")).unwrap();
        let track = Track {
            id: "musicbrainz:11111111-1111-4111-8111-111111111111".into(),
            provider: "musicbrainz".into(),
            provider_id: "11111111-1111-4111-8111-111111111111".into(),
            artist: "Main Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            isrc: Some("USABC2600001".into()),
            provenance: json!({"catalogProvider":"musicbrainz","recordingId":"11111111-1111-4111-8111-111111111111"}),
            ..Track::default()
        };
        store.save_track(&track).unwrap();

        let options = FlexibleMatchingOptions {
            allow_other_performances: true,
            allow_different_lengths: true,
            max_shorter_by_seconds: 10,
            max_longer_by_seconds: 60,
            ..Default::default()
        };
        let settings = Settings {
            matching_level: MatchLevel::Flexible,
            flexible_matching: options,
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();

        let candidate = Candidate {
            id: "monochrome:1234567".into(),
            provider: "monochrome".into(),
            url: "https://tracks.monochrome.st/track/1234567".into(),
            title: "Song (Live)".into(),
            duration_seconds: Some(250.0),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"1234567",
                "catalogTitle":"Song (Live)",
                "artistNames":["Main Artist"],
                "artistCount":1,
                "performerCreditsComplete":true,
                "duration":250.0,
                "isrc":"USABC2600001"
            })),
            ..Candidate::default()
        };

        let saved_track = required_track(&store, &track.id).unwrap();
        let default_context_assessment = crate::recording_match_context::assess(
            &store,
            &saved_track,
            &candidate,
            MatchLevel::Flexible,
            crate::recording_match::MatchStage::Resolved,
        );
        assert_eq!(
            default_context_assessment.action,
            MatchAction::Reject,
            "the assessment context default does not contain the saved options: {default_context_assessment:?}"
        );

        let accepted = assess_download_source_with_saved_settings(&store, &track.id, &candidate)
            .expect("saved track and settings are available");
        assert_eq!(accepted.action, MatchAction::Accept, "{accepted:?}");
        assert_eq!(
            accepted.relationship,
            MatchRelationship::Alternative,
            "{accepted:?}"
        );
        assert_eq!(
            accepted.alternative_kind,
            Some(AlternativeKind::Performance)
        );
        assert_eq!(
            accepted.dimensions.runtime,
            crate::recording_match::Comparison::Conflict
        );

        let mut disabled_options = options;
        disabled_options.allow_other_performances = false;
        store
            .save_settings(&Settings {
                flexible_matching: disabled_options,
                ..settings.clone()
            })
            .unwrap();
        let disabled = assess_download_source_with_saved_settings(&store, &track.id, &candidate)
            .expect("saved track and settings are available");
        assert_eq!(disabled.action, MatchAction::Reject, "{disabled:?}");

        store.save_settings(&settings).unwrap();
        let mut duration_outside_saved_limit = options;
        duration_outside_saved_limit.max_longer_by_seconds = 49;
        store
            .save_settings(&Settings {
                flexible_matching: duration_outside_saved_limit,
                ..settings.clone()
            })
            .unwrap();
        let duration_outside_saved_limit =
            assess_download_source_with_saved_settings(&store, &track.id, &candidate)
                .expect("saved track and settings are available");
        assert_eq!(
            duration_outside_saved_limit.action,
            MatchAction::Reject,
            "{duration_outside_saved_limit:?}"
        );

        store.save_settings(&settings).unwrap();
        let mut wrong_artist = candidate.clone();
        wrong_artist.title = "Wrong Artist - Song (Live)".into();
        wrong_artist.source_metadata.as_mut().unwrap()["artistNames"] = json!(["Wrong Artist"]);
        let wrong_artist =
            assess_download_source_with_saved_settings(&store, &track.id, &wrong_artist)
                .expect("saved track and settings are available");
        assert_eq!(wrong_artist.action, MatchAction::Reject, "{wrong_artist:?}");

        let mut source_binding_track = track.clone();
        source_binding_track.id = "musicbrainz:22222222-2222-4222-8222-222222222222".into();
        source_binding_track.provider_id = "22222222-2222-4222-8222-222222222222".into();
        source_binding_track.provenance["recordingId"] =
            json!("22222222-2222-4222-8222-222222222222");
        source_binding_track.isrc = None;
        store.save_track(&source_binding_track).unwrap();
        let mut mismatched_source_id = candidate.clone();
        mismatched_source_id.source_metadata.as_mut().unwrap()["trackId"] = json!("7654321");
        let mismatched_source_id = assess_download_source_with_saved_settings(
            &store,
            &source_binding_track.id,
            &mismatched_source_id,
        )
        .expect("saved track and settings are available");
        assert_ne!(
            mismatched_source_id.action,
            MatchAction::Accept,
            "{mismatched_source_id:?}"
        );
    }
    #[test]
    fn malformed_arguments_are_rejected_and_missing_tracks_are_typed() {
        assert_eq!(
            str_arg(&json!({}), "query", 50).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            string_array(&json!({"ids":[4]}), "ids", 5)
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("automation-test.sqlite")).unwrap();
        assert_eq!(
            required_track(&store, "missing:id").unwrap_err().code,
            "NOT_FOUND"
        );
    }
    #[test]
    fn idempotency_keys_reject_conflicting_signatures() {
        let db =
            json!({"k":{"operation":"create_playlist","signature":{"name":"One"},"id":"id-1"}});
        assert_eq!(
            idempotent_id(&db, "k", "create_playlist", &json!({"name":"One"}))
                .unwrap()
                .as_deref(),
            Some("id-1")
        );
        assert_eq!(
            idempotent_id(&db, "k", "create_playlist", &json!({"name":"Two"}))
                .unwrap_err()
                .code,
            "IDEMPOTENCY_CONFLICT"
        );
    }
    #[test]
    fn download_idempotency_binds_playlist_context_and_treats_legacy_absence_as_none() {
        let old_signature = json!({"trackId":"track","candidateId":"candidate"});
        let old_db = json!({"old":{"operation":"download_candidate","signature":old_signature,"id":"job-old"}});
        let no_context =
            json!({"trackId":"track","candidateId":"candidate","playlistContext":null});
        assert_eq!(
            idempotent_id(&old_db, "old", "download_candidate", &no_context)
                .unwrap()
                .as_deref(),
            Some("job-old")
        );

        let playlist = json!({"id":"local-1","name":"Road Trip"});
        let signature =
            json!({"trackId":"track","candidateId":"candidate","playlistContext":playlist});
        let db =
            json!({"key":{"operation":"download_candidate","signature":signature,"id":"job-1"}});
        assert_eq!(
            idempotent_id(&db, "key", "download_candidate", &signature)
                .unwrap()
                .as_deref(),
            Some("job-1")
        );
        let other_playlist = json!({"trackId":"track","candidateId":"candidate","playlistContext":{"id":"local-2","name":"Road Trip"}});
        assert_eq!(
            idempotent_id(&db, "key", "download_candidate", &other_playlist)
                .unwrap_err()
                .code,
            "IDEMPOTENCY_CONFLICT"
        );
    }

    #[test]
    fn download_playlist_context_is_typed_bounded_and_rejects_unknown_fields() {
        assert_eq!(
            download_playlist_context(
                &json!({"playlistContext":{"id":"local-1","name":"Road Trip"}})
            )
            .unwrap()
            .unwrap()
            .id,
            "local-1"
        );
        assert!(download_playlist_context(&json!({"playlistContext":{"id":"local-1"}})).is_err());
        assert!(download_playlist_context(
            &json!({"playlistContext":{"id":"local-1","name":"Road Trip","extra":true}})
        )
        .is_err());
        assert!(
            download_playlist_context(&json!({"playlistContext":{"id":"local-1","name":" "}}))
                .is_err()
        );
        assert!(download_playlist_context(&json!({})).unwrap().is_none());
    }

    #[test]
    fn download_candidate_schema_declares_strict_optional_playlist_context() {
        let tool = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == "download_candidate")
            .unwrap();
        let context = &tool["inputSchema"]["properties"]["playlistContext"];
        assert_eq!(context["type"], "object");
        assert_eq!(context["required"], json!(["id", "name"]));
        assert_eq!(context["additionalProperties"], false);
        assert_eq!(context["properties"]["id"]["maxLength"], 300);
        assert_eq!(context["properties"]["name"]["maxLength"], 160);
        assert!(!tool["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "playlistContext"));
    }
    #[test]
    fn native_playback_automation_payload_redacts_paths_and_private_or_signed_urls() {
        let mut payload = json!({
            "track": {
                "id": "track-1",
                "localPath": "/private/music/song.flac",
                "sourceUrl": "https://media.example.test/audio?signature=secret",
                "provenance": {
                    "registeredPath": "/private/music/song.flac",
                    "stream": "http://192.168.1.10:9000/audio",
                    "page": "https://www.youtube.com/watch?v=public-id"
                }
            },
            "queue": [{
                "id": "track-2",
                "localPath": "/private/music/next.flac",
                "sourceUrl": "https://media.example.test/audio?token=private"
            }],
            "candidate": {"url": "https://cdn.example.test/audio?lsig=private"},
            "quality": {"codec": "flac"}
        });

        strip_native_playback_fields(&mut payload);

        assert!(payload["track"].get("localPath").is_none());
        assert!(payload["track"]["provenance"]
            .get("registeredPath")
            .is_none());
        assert!(payload["track"].get("sourceUrl").is_none());
        assert!(payload["track"]["provenance"].get("stream").is_none());
        assert_eq!(
            payload["track"]["provenance"]["page"],
            "https://www.youtube.com/watch?v=public-id"
        );
        assert!(payload["queue"][0].get("localPath").is_none());
        assert!(payload["queue"][0].get("sourceUrl").is_none());
        assert!(payload["candidate"].get("url").is_none());
        assert_eq!(payload["quality"]["codec"], "flac");
    }
    #[test]
    fn public_track_payload_removes_local_paths_but_keeps_availability() {
        let track = Track {
            local_path: Some("/music/private.mp3".into()),
            local_availability: "present".into(),
            provenance: json!({"filePath":"/private/file","metadataSource":"MusicBrainz"}),
            ..Track::default()
        };
        let safe = safe_track(track);
        assert!(safe.get("localPath").is_none());
        assert_eq!(safe["localAvailability"], "present");
        assert!(safe["provenance"].get("filePath").is_none());
        assert_eq!(safe["provenance"]["metadataSource"], "MusicBrainz");
    }

    fn history_protocol_packet(
        client: &str,
        sequence: u64,
        queue: &str,
        history: &str,
        full_queue: bool,
        full_history: bool,
    ) -> Value {
        let mut packet = json!({"protocolVersion":1,"clientId":client,"stateSequence":sequence,"queueRevision":queue,"queueUpdate":if full_queue {json!({"kind":"full"})} else {json!({"kind":"unchanged","queueRevision":queue})},"position":sequence,"failureHistoryRevision":history,"failureHistoryUpdate":if full_history {json!({"kind":"full"})} else {json!({"kind":"unchanged","failureHistoryRevision":history})}});
        if full_queue {
            packet["queue"] = json!([{"id":"track-a"}]);
            packet["queueEntryIds"] = json!(["entry-a"]);
        }
        if full_history {
            packet["diagnostics"] = json!({"recentTrackFailures":[{"queueRevision":queue,"generation":1,"entryId":"entry-a","trackId":"track-a","reason":"No playable audio match was found","outcome":"skipped"}]});
        }
        packet
    }

    #[test]
    fn acknowledged_history_pulses_move_the_same_array_and_keep_status_dto() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        let initial = history_protocol_packet("page-a", 1, "queue-a", "h1", true, true);
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, initial),
            (true, false)
        );
        assert_eq!(
            playback_update_ack(true, false, protocol.failure_history_revision.as_deref())
                ["failureHistoryRevision"],
            "h1"
        );
        assert!(
            playback_update_ack(false, true, protocol.failure_history_revision.as_deref())
                .get("failureHistoryRevision")
                .is_none()
        );
        let history = current.fields["diagnostics"]["recentTrackFailures"]
            .as_array()
            .unwrap()
            .as_ptr();
        let queue = Arc::clone(&current.queue);
        for sequence in 2..=101 {
            let pulse = history_protocol_packet("page-a", sequence, "queue-a", "h1", false, false);
            assert!(pulse.to_string().len() < 400);
            assert_eq!(
                accept_playback_update(&mut protocol, &mut current, pulse),
                (true, false)
            );
            assert_eq!(
                current.fields["diagnostics"]["recentTrackFailures"]
                    .as_array()
                    .unwrap()
                    .as_ptr(),
                history
            );
            assert!(Arc::ptr_eq(&queue, &current.queue));
        }
        assert_eq!(
            current.page(0, 10)["diagnostics"]["recentTrackFailures"][0]["entryId"],
            "entry-a"
        );
        assert_eq!(
            current.page(0, 10)["diagnostics"]["recentTrackFailures"][0]["category"],
            "no_playable_match"
        );
        assert!(current.watch_snapshot()["diagnostics"]
            .get("recentTrackFailures")
            .is_none());
        assert!(current.fields.get("failureHistoryRevision").is_none());
        assert!(current.fields.get("failureHistoryUpdate").is_none());
    }

    #[test]
    fn history_revision_mismatch_rejects_without_mutation_and_full_resync_restores_it() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        assert!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 1, "queue-a", "h1", true, true)
            )
            .0
        );
        let before = current.page(0, 10);
        let queue = Arc::clone(&current.queue);
        for packet in [
            history_protocol_packet("page-a", 2, "queue-a", "wrong", false, false),
            history_protocol_packet("page-a", 2, "queue-b", "h1", true, false),
            history_protocol_packet("page-b", 1, "queue-a", "h1", true, false),
            history_protocol_packet("page-a", 2, "queue-a", "h1", true, false),
        ] {
            assert_eq!(
                accept_playback_update(&mut protocol, &mut current, packet),
                (false, true)
            );
            assert_eq!(current.page(0, 10), before);
            assert!(Arc::ptr_eq(&queue, &current.queue));
            assert_eq!(protocol.last_sequence, 1);
            assert_eq!(protocol.queue_revision.as_deref(), Some("queue-a"));
            assert_eq!(protocol.failure_history_revision.as_deref(), Some("h1"));
        }
        let resync = history_protocol_packet("page-a", 2, "queue-a", "h2", true, true);
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, resync),
            (true, false)
        );
        assert_eq!(protocol.failure_history_revision.as_deref(), Some("h2"));
        assert_eq!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 3, "queue-a", "h2", false, false)
            ),
            (true, false)
        );
        let stale = history_protocol_packet("page-a", 1, "queue-a", "h1", true, true);
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, stale),
            (false, false)
        );
        assert_eq!(protocol.failure_history_revision.as_deref(), Some("h2"));
    }

    #[test]
    fn history_source_and_client_resets_require_full_owned_history_and_clear_old_records() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        assert!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 1, "queue-a", "h1", true, true)
            )
            .0
        );
        let mut source_reset = history_protocol_packet("page-a", 2, "queue-a", "h2", false, true);
        source_reset["diagnostics"]["recentTrackFailures"] = json!([]);
        assert!(accept_playback_update(&mut protocol, &mut current, source_reset).0);
        assert_eq!(
            current.page(0, 10)["diagnostics"]["recentTrackFailures"],
            json!([])
        );
        assert_eq!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 3, "queue-a", "h1", false, false)
            ),
            (false, true)
        );
        assert!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-b", 1, "queue-b", "h1", true, true)
            )
            .0
        );
        assert_eq!(
            current.page(0, 10)["diagnostics"]["recentTrackFailures"][0]["queueRevision"],
            "queue-b"
        );
        assert_eq!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 4, "queue-a", "h2", true, true)
            ),
            (false, true)
        );
        assert_eq!(protocol.active_client.as_deref(), Some("page-b"));
        assert_eq!(protocol.queue_revision.as_deref(), Some("queue-b"));
    }

    #[test]
    fn malformed_history_full_packets_do_not_commit_queue_or_sequence() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        assert!(
            accept_playback_update(
                &mut protocol,
                &mut current,
                history_protocol_packet("page-a", 1, "queue-a", "h1", true, true)
            )
            .0
        );
        let before = current.page(0, 10);
        let mut malformed = history_protocol_packet("page-a", 2, "queue-b", "h2", true, true);
        malformed["diagnostics"]["recentTrackFailures"][0]["queueRevision"] = json!("stale-owner");
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, malformed),
            (false, true)
        );
        assert_eq!(current.page(0, 10), before);
        assert_eq!(protocol.last_sequence, 1);
        let mut missing = history_protocol_packet("page-a", 2, "queue-b", "h2", true, true);
        missing.as_object_mut().unwrap().remove("diagnostics");
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, missing),
            (false, true)
        );
        assert_eq!(current.page(0, 10), before);
        let mut oversized = history_protocol_packet("page-a", 2, "queue-b", "h2", true, true);
        let record = oversized["diagnostics"]["recentTrackFailures"][0].clone();
        oversized["diagnostics"]["recentTrackFailures"] = json!(vec![record; 65]);
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, oversized),
            (false, true)
        );
        assert_eq!(current.page(0, 10), before);
        let mut unexpected = history_protocol_packet("page-a", 2, "queue-a", "h1", false, false);
        unexpected["diagnostics"] = json!({"recentTrackFailures":[]});
        assert_eq!(
            accept_playback_update(&mut protocol, &mut current, unexpected),
            (false, true)
        );
        assert_eq!(current.page(0, 10), before);
    }

    #[test]
    fn playback_failure_history_is_allowlisted_redacted_and_preserved_in_status_pages() {
        let revision = json!("queue-a");
        let raw = json!([{"queueRevision":"queue-a","generation":12,"operationId":"retry-12","entryId":"duplicate-second","trackId":"same-track","title":"Title https://private.invalid/?sig=secret","artist":"Artist","reason":"HTTP 404 unavailable /home/private/music.flac C:\\private\\audio.flac token=token-secret cookie=cookie-secret Authorization: Bearer bearer-secret","outcome":"skipped","category":"no_playable_match","sourceUrl":"https://private.invalid/?token=secret","private":{"token":"secret"}}]);
        let safe = sanitize_recent_track_failures(&raw, Some(&revision)).unwrap();
        assert_eq!(safe[0]["category"], "failed_with_reason");
        assert_eq!(safe[0]["entryId"], "duplicate-second");
        assert_eq!(safe[0]["operationId"], "retry-12");
        let encoded = safe.to_string();
        for secret in [
            "private.invalid",
            "music.flac",
            "audio.flac",
            "token-secret",
            "cookie-secret",
            "bearer-secret",
            "sourceUrl",
        ] {
            assert!(!encoded.contains(secret));
        }
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut state = WebViewPlaybackState::default();
        let packet = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":1,"queueRevision":"queue-a","queueUpdate":{"kind":"full"},"queue":[{"id":"same-track"}],"queueEntryIds":["duplicate-second"],"diagnostics":{"recentTrackFailures":raw}});
        assert_eq!(
            accept_playback_update(&mut protocol, &mut state, packet),
            (true, false)
        );
        assert_eq!(
            state.page(0, 10)["diagnostics"]["recentTrackFailures"],
            safe
        );
        assert!(state.watch_snapshot()["diagnostics"]
            .get("recentTrackFailures")
            .is_none());
    }

    #[test]
    fn webview_watch_projection_skips_history_before_cloning_and_explicit_pages_keep_it() {
        let mut state = WebViewPlaybackState::default();
        state.fields = json!({"position":7,"status":"playing","diagnostics":{"metric":12,"lastSkippedTrackFailure":{"reason":"earlier failure"},"recentTrackFailures":[]}});
        let empty_watch = state.watch_snapshot();
        let record = json!({"queueRevision":"queue-a","generation":12,"entryId":"entry-a","trackId":"track-a","title":"T".repeat(160),"artist":"A".repeat(160),"reason":"r".repeat(250),"outcome":"skipped","category":"failed_with_reason"});
        state.fields["diagnostics"]["recentTrackFailures"] = json!(vec![record; 64]);
        for _ in 0..100 {
            let watch = state.watch_snapshot();
            assert_eq!(watch, empty_watch);
            assert!(watch["diagnostics"].get("recentTrackFailures").is_none());
            assert_eq!(watch["diagnostics"]["metric"], 12);
            assert_eq!(
                watch["diagnostics"]["lastSkippedTrackFailure"]["reason"],
                "earlier failure"
            );
            assert!(watch.to_string().len() < 1000);
        }
        let page = state.page(0, 50);
        assert_eq!(
            page["diagnostics"]["recentTrackFailures"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
        assert!(page.to_string().len() > 30_000);
        assert_eq!(
            state.fields["diagnostics"]["recentTrackFailures"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn playback_failure_history_rejects_unbounded_stale_and_malformed_records() {
        let revision = json!("queue-a");
        let record = json!({"queueRevision":"queue-a","generation":12,"entryId":"first","reason":"No playable audio match was found","outcome":"queue_exhausted"});
        assert!(
            sanitize_recent_track_failures(&json!(vec![record.clone(); 65]), Some(&revision))
                .is_none()
        );
        assert!(
            sanitize_recent_track_failures(&json!([record.clone()]), Some(&json!("queue-b")))
                .is_none()
        );
        for (key, value) in [
            ("generation", json!(-1)),
            ("entryId", json!("https://private.invalid/entry")),
            ("outcome", json!("cancelled")),
            ("reason", json!("x".repeat(2049))),
        ] {
            let mut malformed = record.clone();
            malformed[key] = value;
            assert!(sanitize_recent_track_failures(&json!([malformed]), Some(&revision)).is_none());
        }
        let mut state = WebViewPlaybackState::default();
        let mut incoming =
            json!({"queueRevision":"queue-b","diagnostics":{"recentTrackFailures":[record]}});
        replace_playback_fields(&mut state, &mut incoming);
        assert!(state.page(0, 10)["diagnostics"]
            .get("recentTrackFailures")
            .is_none());
    }

    #[test]
    fn playback_queue_pulses_reuse_arc_and_reject_mismatched_revisions_wholesale() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        let initial = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":1,"queueRevision":"rev-a","queueUpdate":{"kind":"full"},"queue":[{"id":"a"}],"position":0,"currentIndex":0});
        let (ok, need_full) = accept_playback_update(&mut protocol, &mut current, initial);
        assert!(ok && !need_full);
        assert_eq!(current.page(0, 10)["queue"][0]["id"], "a");
        let queue = Arc::clone(&current.queue);
        for sequence in 2..102 {
            let pulse = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":sequence,"queueRevision":"rev-a","queueUpdate":{"kind":"unchanged","queueRevision":"rev-a"},"position":sequence,"currentIndex":0});
            let (ok, need_full) = accept_playback_update(&mut protocol, &mut current, pulse);
            assert!(ok && !need_full);
            assert!(Arc::ptr_eq(&queue, &current.queue));
        }
        assert_eq!(current.fields["position"], 101);
        let same_revision_full = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":102,"queueRevision":"rev-a","queueUpdate":{"kind":"full"},"queue":[{"id":"a"}],"position":102,"currentIndex":0});
        assert!(accept_playback_update(&mut protocol, &mut current, same_revision_full).0);
        assert!(
            Arc::ptr_eq(&queue, &current.queue),
            "same-revision completion full snapshots keep the existing queue Arc"
        );
        let mismatch = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":103,"queueRevision":"rev-b","queueUpdate":{"kind":"unchanged","queueRevision":"rev-b"},"position":77,"currentIndex":99});
        let (ok, need_full) = accept_playback_update(&mut protocol, &mut current, mismatch);
        assert!(!ok && need_full);
        assert_eq!(
            current.fields["position"], 102,
            "mismatch must reject the entire control snapshot"
        );
        assert!(Arc::ptr_eq(&queue, &current.queue));
    }

    #[test]
    fn playback_pages_remain_bounded_and_preserve_duplicate_occurrences_without_full_queue_watch_updates(
    ) {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        let queue = (0..20_000)
            .map(|slot| json!({"id":"duplicate-track","slot":slot}))
            .collect::<Vec<_>>();
        let entry_ids = (0..20_000)
            .map(|slot| json!(format!("entry-{slot}")))
            .collect::<Vec<_>>();
        let full = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":1,"queueRevision":"large","queueUpdate":{"kind":"full"},"queue":queue,"queueEntryIds":entry_ids,"status":"playing"});
        let (ok, need_full) = accept_playback_update(&mut protocol, &mut current, full);
        assert!(ok && !need_full);
        let saved_queue = Arc::clone(&current.queue);
        let watch = current.watch_snapshot();
        assert!(watch.get("queue").is_none());
        assert_eq!(watch["queueTotal"], 20_000);
        let page = current.page(19_995, 200);
        assert_eq!(page["queue"].as_array().unwrap().len(), 5);
        assert_eq!(page["queueEntryIds"][0], "entry-19995");
        assert_eq!(page["queue"][4]["slot"], 19_999);
        for sequence in 2..102 {
            let pulse = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":sequence,"queueRevision":"large","queueUpdate":{"kind":"unchanged","queueRevision":"large"},"position":sequence});
            assert!(accept_playback_update(&mut protocol, &mut current, pulse).0);
            assert!(Arc::ptr_eq(&saved_queue, &current.queue));
        }
    }

    #[test]
    fn playback_publisher_rejects_reordered_sequences_and_retired_page_ids() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        let full = |client: &str, seq: u64, rev: &str| json!({"protocolVersion":1,"clientId":client,"stateSequence":seq,"queueRevision":rev,"queueUpdate":{"kind":"full"},"queue":[{"id":client}],"position":seq});
        assert!(accept_playback_update(&mut protocol, &mut current, full("page-a", 5, "a")).0);
        let old_fields = current.fields.clone();
        let (ok, need_full) =
            accept_playback_update(&mut protocol, &mut current, full("page-a", 4, "old"));
        assert!(!ok && !need_full);
        assert_eq!(current.fields, old_fields);
        assert!(accept_playback_update(&mut protocol, &mut current, full("page-b", 1, "a")).0);
        let new_fields = current.fields.clone();
        let (ok, need_full) =
            accept_playback_update(&mut protocol, &mut current, full("page-a", 6, "late"));
        assert!(!ok && need_full);
        assert_eq!(current.fields, new_fields);
    }

    #[test]
    fn legacy_playback_snapshots_remain_accepted_before_protocol_negotiation() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut current = WebViewPlaybackState::default();
        let legacy = json!({"status":"playing","queue":[{"id":"legacy"}]});
        assert!(accept_playback_update(&mut protocol, &mut current, legacy.clone()).0);
        assert_eq!(current.page(0, 10)["queue"][0]["id"], "legacy");
        assert!(accept_playback_update(&mut protocol, &mut current, legacy).0);
        let full = json!({"protocolVersion":1,"clientId":"page-a","stateSequence":1,"queueRevision":"r","queueUpdate":{"kind":"full"},"queue":[{"id":"a"}]});
        assert!(accept_playback_update(&mut protocol, &mut current, full).0);
        let (ok, need_full) = accept_playback_update(
            &mut protocol,
            &mut current,
            json!({"status":"idle","queue":[]}),
        );
        assert!(!ok && !need_full);
        assert_eq!(current.page(0, 10)["queue"][0]["id"], "a");
    }

    #[test]
    fn publisher_transition_follows_queue_revision_and_ignores_stale_pulse() {
        let mut protocol = PlaybackPublisherProtocol::default();
        let mut state = WebViewPlaybackState::default();
        let mut first = history_protocol_packet("page-a", 1, "q1", "h1", true, true);
        first["queue"] = json!([{"id":"one"},{"id":"two"}]);
        first["queueEntryIds"] = json!(["a", "b"]);
        first["entryId"] = json!("b");
        first["currentIndex"] = json!(1);
        first["transition"] =
            json!({"fromEntryId":"a","toEntryId":"b","progress":0.4,"extra":"secret"});
        assert_eq!(
            accept_playback_update(&mut protocol, &mut state, first),
            (true, false)
        );
        assert_eq!(
            state.watch_snapshot()["transition"],
            json!({"fromEntryId":"a","toEntryId":"b","progress":0.4})
        );
        let mut stale = history_protocol_packet("page-a", 1, "q1", "h1", false, false);
        stale["transition"] = Value::Null;
        assert_eq!(
            accept_playback_update(&mut protocol, &mut state, stale),
            (false, false)
        );
        assert_eq!(state.fields["transition"]["progress"], json!(0.4));
        let mut changed = history_protocol_packet("page-a", 2, "q2", "h2", true, true);
        changed["entryId"] = json!("entry-a");
        changed["currentIndex"] = json!(0);
        changed["transition"] = json!({"fromEntryId":"a","toEntryId":"b","progress":0.9});
        assert_eq!(
            accept_playback_update(&mut protocol, &mut state, changed),
            (true, false)
        );
        assert!(state.fields["transition"].is_null());
    }
    #[test]
    fn transition_projection_requires_owned_entries_and_bounded_progress() {
        let ids = vec![json!("a"), json!("b")];
        let raw = json!({"fromEntryId":"a","toEntryId":"b","progress":0.5,"secret":"discard"});
        let expected = json!({"fromEntryId":"a","toEntryId":"b","progress":0.5});
        assert_eq!(
            sanitize_playback_transition(&raw, Some("a"), &ids),
            Some(expected.clone())
        );
        assert_eq!(
            sanitize_playback_transition(&raw, Some("b"), &ids),
            Some(expected)
        );
        assert!(sanitize_playback_transition(&raw, Some("stale"), &ids).is_none());
        assert!(sanitize_playback_transition(
            &raw,
            Some("a"),
            &[json!("a"), json!("a"), json!("b")]
        )
        .is_none());
        for invalid in [
            json!({"fromEntryId":"a","toEntryId":"a","progress":0.5}),
            json!({"fromEntryId":"a","toEntryId":"b","progress":1.1}),
            json!({"fromEntryId":"a","toEntryId":"c","progress":0.5}),
        ] {
            assert!(sanitize_playback_transition(&invalid, Some("a"), &ids).is_none());
        }
    }
    #[test]
    fn playback_state_pages_bound_queue_and_preserve_control_metadata() {
        let queue = (0..4500)
            .map(|index| json!({"id":format!("track-{index}")}))
            .collect::<Vec<_>>();
        let entries = (0..4500)
            .map(|index| json!(format!("entry-{index}")))
            .collect::<Vec<_>>();
        let snapshot = json!({
            "status":"playing", "queueRevision":7, "currentIndex":2140,
            "queue":queue, "queueEntryIds":entries
        });
        let page = page_playback_snapshot(&snapshot, 2100, 50);
        assert_eq!(page["status"], "playing");
        assert_eq!(page["queueRevision"], 7);
        assert_eq!(page["currentIndex"], 2140);
        assert_eq!(page["queueTotal"], 4500);
        assert_eq!(page["queueOffset"], 2100);
        assert_eq!(page["queue"].as_array().unwrap().len(), 50);
        assert_eq!(page["queue"][0]["id"], "track-2100");
        assert_eq!(page["queueEntryIds"][0], "entry-2100");
        assert_eq!(page["queueHasMore"], true);

        let oversized = page_playback_snapshot(&snapshot, 4499, 500);
        assert_eq!(oversized["queue"].as_array().unwrap().len(), 1);
        assert_eq!(oversized["queueHasMore"], false);
    }
    #[test]
    fn spotify_artist_inspector_is_read_scoped_and_rejects_extra_arguments() {
        assert_eq!(tool_scope("inspect_spotify_artist_page"), Some("read"));
        assert!(
            serde_json::from_value::<crate::remote_playlists::SpotifyArtistInspectionRequest>(
                json!({"artistId":"0123456789ABCDEFGHIJKL","raw":true})
            )
            .is_err()
        );
    }
}

#[cfg(test)]
#[test]
fn youtube_library_inspector_is_read_only_and_has_no_identifier_arguments() {
    assert_eq!(tool_scope("inspect_youtube_library_page"), Some("read"));
    let tools = tool_definitions();
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "inspect_youtube_library_page")
        .unwrap();
    assert_eq!(tool["inputSchema"]["properties"], json!({}));
}

#[cfg(test)]
#[test]
fn exact_playlist_and_history_navigation_are_finite_route_only_targets() {
    let id = "0123456789ABCDEFGHIJKL";
    assert_eq!(
        parse_ui_navigation_request(&json!({"spotifyPlaylistId":id})).unwrap(),
        UiNavigationTarget::SpotifyPlaylist(id.into())
    );
    for direction in ["back", "forward"] {
        let target = parse_ui_navigation_request(&json!({"historyDirection":direction})).unwrap();
        assert_eq!(
            target.payload(),
            json!({"kind":"history","historyDirection":direction})
        );
        assert_eq!(
            sanitize_ui_navigation_completion(&target, direction, "complete").unwrap()
                ["completionScope"],
            "route_transition"
        );
        assert!(sanitize_ui_navigation_completion(&target, "library", "complete").is_err());
    }
    for args in [
        json!({"spotifyPlaylistId":"https://open.spotify.com/playlist/0123456789ABCDEFGHIJKL"}),
        json!({"spotifyPlaylistId":"0123456789ABCDEFGHIJK!"}),
        json!({"spotifyPlaylistId":id,"view":"library"}),
        json!({"historyDirection":"back","spotifyPlaylistId":id}),
        json!({"historyDirection":"javascript:history.back()"}),
        json!({"historyDirection":-1}),
    ] {
        assert!(parse_ui_navigation_request(&args).is_err());
    }
}

#[cfg(test)]
mod writeback_mcp_parity_tests {
    use super::*;
    #[test]
    fn reviewed_preview_parser_preserves_tokens_and_rejects_unreviewed_payloads() {
        let token = "123e4567-e89b-42d3-a456-426614174000";
        assert!(parse_writeback_preview(&json!({"bindingId":"binding"}))
            .unwrap()
            .reviewed_matches
            .is_none());
        let item = json!({"localTrackId":"local","candidateToken":token});
        let parsed = parse_writeback_preview(
            &json!({"bindingId":"binding","reviewedMatches":[item.clone()]}),
        )
        .unwrap();
        assert_eq!(parsed.reviewed_matches.unwrap()[0].candidate_token, token);
        for value in [
            json!({"bindingId":"binding","reviewedMatches":[{"localTrackId":"local","candidateToken":token,"uri":"spotify:track:injected"}]}),
            json!({"bindingId":"binding","reviewedMatches":[item.clone(),item]}),
            json!({"bindingId":"binding","reviewedMatches":[{"localTrackId":"local","candidateToken":"not-a-token"}]}),
            json!({"bindingId":"binding","enableWrites":true}),
            json!({"bindingId":"binding","reviewedMatches":null}),
            json!({"bindingId":" "}),
        ] {
            assert!(parse_writeback_preview(&value).is_err());
        }
    }
    #[test]
    fn candidate_search_parser_is_bounded_and_read_only() {
        assert!(
            parse_writeback_candidates(&json!({"bindingId":"binding","localTrackId":"local"}))
                .is_ok()
        );
        for value in [
            json!({"bindingId":"binding"}),
            json!({"bindingId":"binding","localTrackId":""}),
            json!({"bindingId":"binding","localTrackId":"x".repeat(301)}),
            json!({"bindingId":"binding","localTrackId":"local","provider":"spotify"}),
        ] {
            assert!(parse_writeback_candidates(&value).is_err());
        }
        assert_eq!(
            tool_scope("search_remote_playlist_writeback_candidates"),
            Some("read")
        );
        assert_eq!(tool_scope("get_playlist_sync_preview"), Some("read"));
    }
}

#[cfg(test)]
mod verification_intent_mcp_tests {
    use super::*;
    #[test]
    fn creation_requires_explicit_complete_approval() {
        assert!(parse_verification_intent_approval(&json!({"provider":"spotify"}), false).is_ok());
        assert!(parse_verification_intent_approval(&json!({"provider":"spotify"}), true).is_err());
        let good = json!({"provider":"youtube","intentId":"123e4567-e89b-42d3-a456-426614174000","reviewToken":"a".repeat(64),"contractHash":"b".repeat(64)});
        assert!(parse_verification_intent_approval(&good, true).is_ok());
        let mut bad = good;
        bad["title"] = json!("arbitrary");
        assert!(parse_verification_intent_approval(&bad, true).is_err());
        assert_eq!(
            tool_scope("apply_verification_playlist_intent"),
            Some("manage")
        );
        assert_eq!(
            tool_scope("preview_verification_playlist_intent"),
            Some("control")
        );
    }
}
