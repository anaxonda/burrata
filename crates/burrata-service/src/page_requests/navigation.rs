//! What each UI request may ask for, and what the page may answer: navigation, downloads, panels, search.
use super::*;

pub const SEARCH_UI_SOURCE_IDS: &[&str] = &[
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
pub const SEARCH_UI_KINDS: &[&str] = &[
    "all",
    "tracks",
    "artists",
    "albums",
    "videos",
    "playlists",
    "profiles",
    "channels",
];
pub const SEARCH_UI_ERROR_CODES: &[&str] = &[
    "no_sources",
    "source_unavailable",
    "request_failed",
    "cancelled",
    "invalid_request",
];
pub const MAX_SEARCH_UI_RESULT_COUNT: u64 = 10_000;
pub const UI_NAVIGATION_VIEWS: &[&str] = &[
    "library",
    "favorites",
    "history",
    "downloads",
    "settings",
    "radio",
];

pub const UI_SETTINGS_CATEGORIES: &[&str] = &[
    "general",
    "playback",
    "library",
    "downloads",
    "connections",
    "advanced",
];

/// Automation targets from settings search and their categories.
/// A test keeps this list equal to the frontend catalog, which excludes UI-only entries.
pub const UI_SETTINGS_SEARCH_TARGETS: &[(&str, &str)] = &[
    ("appearance-theme", "general"),
    ("appearance-print-theme", "general"),
    ("animations-setting", "general"),
    ("provider-counts-setting", "general"),
    ("compact-playback-setting", "general"),
    ("np-cover-tint-setting", "general"),
    ("np-background-setting", "general"),
    ("np-movement-setting", "general"),
    ("np-hide-controls-setting", "general"),
    ("np-slim-keep-setting", "general"),
    ("np-side-lyrics-setting", "general"),
    ("keep-playing-closed-setting", "playback"),
    ("radio-lyrics-timing-setting", "playback"),
    ("lyrics-lookup-setting", "playback"),
    ("search-suggestions-setting", "general"),
    ("preferred-streaming-source", "playback"),
    ("audio-quality-settings-title", "playback"),
    ("streaming-quality-setting", "playback"),
    ("recording-matching", "playback"),
    ("other-version", "playback"),
    ("ai-matching-setting", "playback"),
    ("crossfade-settings", "playback"),
    ("soft-next-setting", "playback"),
    ("soft-track-selection-setting", "playback"),
    ("fade-on-pause-setting", "playback"),
    ("loudness-title", "playback"),
    ("loudness-online-setting", "playback"),
    ("output-delay", "playback"),
    ("output-buffer", "playback"),
    ("auto-preview-setting", "playback"),
    ("radio-recognition-setting", "playback"),
    ("radio-check-seconds-setting", "playback"),
    ("recognition-pause-setting", "playback"),
    ("radio-on-click-setting", "playback"),
    ("radio-history-setting", "playback"),
    ("playback-startup-timeout", "playback"),
    ("playlist-source-preference-setting", "playback"),
    ("album-youtube-music-linking-setting", "playback"),
    ("album-playlist-lengths", "playback"),
    ("radio-source-preparation-setting", "playback"),
    ("loudness-idle-setting", "playback"),
    ("open-song-source-settings", "playback"),
    ("audio-analysis-settings", "playback"),
    ("live-bpm-setting", "playback"),
    ("np-pulse", "playback"),
    ("np-ring", "playback"),
    ("np-grid", "playback"),
    ("dual-tempo-setting", "playback"),
    ("live-key-setting", "playback"),
    ("beat-detection-setting", "playback"),
    ("radio-beat-delay-setting", "playback"),
    ("np-analyze-ahead-setting", "playback"),
    ("playlist-settings-title", "library"),
    ("playlist-mirroring-setting", "library"),
    ("playlist-snapshot-history-setting", "library"),
    ("playlist-export-settings", "library"),
    ("group-unspecified-release-types-setting", "library"),
    ("library-catalog-filter-setting", "library"),
    ("mark-missing-downloads-setting", "library"),
    ("playlist-shortcuts-settings", "library"),
    ("dj-xml-settings", "library"),
    ("history-mirror-settings-title", "library"),
    ("playlist-enrichment-setting", "library"),
    ("playlist-folders-title", "library"),
    ("backup-settings", "library"),
    ("music-directory-setting", "downloads"),
    ("download-layout-setting", "downloads"),
    ("preferred-download-source", "playback"),
    ("allow-lossy-setting", "playback"),
    ("embed-lyrics-setting", "downloads"),
    ("autotag-title", "downloads"),
    ("autotag-shazam-setting", "downloads"),
    ("soulseek-policy-settings", "downloads"),
    ("guest-radio-stations", "connections"),
    ("guest-remove-songs", "connections"),
    ("guest-connected-services", "connections"),
    ("guest-conversions", "connections"),
    ("party-catalog-pages", "connections"),
    ("party-lyrics", "connections"),
    ("party-beats", "connections"),
    ("guest-permissions", "connections"),
    ("guest-resume", "connections"),
    ("guests-parties-title", "connections"),
    ("devices-sharing-title", "connections"),
    ("sync-ai-key", "connections"),
    ("remote-account-title", "connections"),
    ("subsonic-settings", "connections"),
    ("jellyfin-settings", "connections"),
    ("ai-connection", "connections"),
    ("ai-task-models", "connections"),
    ("ai-artist-texts", "connections"),
    ("lyrics-translation-connection", "connections"),
    ("soulseek-connection", "connections"),
    ("discogs-connection", "connections"),
    ("lastfm-connection", "connections"),
    ("acoustid-connection", "connections"),
    ("credential-session-setting", "connections"),
    ("connections-advanced", "connections"),
    ("browser-companion-title", "connections"),
    ("assistant-settings-title", "connections"),
    ("assistant-permissions-settings", "connections"),
    ("burrata-update-setting", "advanced"),
    ("release-setup-title", "advanced"),
    ("playback-diagnostics-settings", "advanced"),
    ("tool-setup-title", "advanced"),
];

/// Library tabs automation can open, by internal id. "composers" is the
/// visible name of the "works" tab.
pub const UI_LIBRARY_TABS: &[&str] = &["tracks", "artists", "albums", "works", "bookmarks"];

pub fn library_tab_id(value: &str) -> Option<&'static str> {
    match value {
        "composers" => Some("works"),
        other => UI_LIBRARY_TABS.iter().copied().find(|tab| *tab == other),
    }
}

/// A composer or work key of the classical library index, or a composer
/// name: plain bounded text.
pub fn library_classical_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= 300 && !text.chars().any(char::is_control))
        .map(str::to_owned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerTarget {
    Key(String),
    Name(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerPanel {
    NowPlaying,
    NowPlayingDetails,
    Lyrics,
    Queue,
    Info,
    Closed,
}

impl PlayerPanel {
    pub fn as_str(self) -> &'static str {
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
pub struct DiscographyOptions {
    pub kind: Option<String>,
    pub source: Option<String>,
    pub shared: Option<bool>,
    pub sort: Option<String>,
}
impl DiscographyOptions {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.source.is_none() && self.shared.is_none() && self.sort.is_none()
    }
    pub fn to_value(&self) -> Value {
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
pub const UI_ARTIST_SECTIONS: [(&str, &str); 6] = [
    ("overview", "overview"),
    ("discography", "releases"),
    ("tracks", "tracks"),
    ("collaborations", "collaborations"),
    ("local", "local"),
    ("history", "history"),
];

pub fn parse_discography_options(value: &Value) -> Result<DiscographyOptions, ToolError> {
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
pub enum UiNavigationTarget {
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
    pub fn kind(&self) -> &'static str {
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
    pub fn ack_key(&self) -> &str {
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
    pub fn payload(&self) -> Value {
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
pub fn parse_ui_navigation_request(arguments: &Value) -> Result<UiNavigationTarget, ToolError> {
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
            "youtube-music" => burrata_providers::youtube_music::catalog::valid_artist_id(id),
            "bandcamp" => {
                burrata_providers::bandcamp_artist_http::native_artist_origin(id).is_some()
            }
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
        let request = burrata_providers::remote_playlists::SpotifyProfileInspectionRequest {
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
pub fn sanitize_navigation_timings(timings: &Value) -> Option<Value> {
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

pub fn sanitize_ui_navigation_completion(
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

pub const MAX_CLASSICAL_PAGE_WORKS: usize = 200;

/// The composer (and work) page the UI opened: identities and titles only,
/// so a caller can follow up with an exact composerKey or workKey.
pub fn sanitize_classical_page(value: &Value) -> Option<Value> {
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

pub const MAX_RELEASE_DOWNLOAD_OPERATIONS: usize = 128;

pub fn parse_catalog_release_identity(
    value: &Value,
    is_release: bool,
) -> Result<ArtistRef, ToolError> {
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
        "bandcamp" => burrata_providers::bandcamp_artist_http::native_artist_origin(id)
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

pub fn validate_release_revision(value: &str) -> Result<(), ToolError> {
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

pub fn validate_playlist_revision(value: &str, allow_empty: bool) -> Result<(), ToolError> {
    playlist_revision_count(value, allow_empty, 500).map(|_| ())
}

pub const MAX_LOCAL_PLAYLIST_NAVIGATION_ROWS: usize = 100_000;

pub fn playlist_revision_count(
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

pub fn validate_playlist_navigation_revision(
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

pub fn prepare_local_playlist_download_request(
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

pub fn prepare_release_download_request(arguments: &Value) -> Result<(String, Value), ToolError> {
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
                    burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS.contains(provider)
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

pub fn parse_release_download_operation_id(arguments: &Value) -> Result<String, ToolError> {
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

pub fn register_release_download_operation(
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

pub fn safe_receipt_id(value: &Value, allow_empty: bool) -> Option<String> {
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

pub fn sanitize_release_download_receipt(report: &Value) -> Result<Value, String> {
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

pub fn parse_player_panel_request(arguments: &Value) -> Result<PlayerPanel, ToolError> {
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

pub fn complete_identify_pending(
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

pub fn validate_playing_identification_snapshot(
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

pub fn validate_playing_identification_result(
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

pub fn sanitize_identification_result(result: Value) -> Result<Value, String> {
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
    let artwork_url = burrata_providers::radio::safe_recognition_artwork_url(
        text("artworkUrl", 4096)?.as_deref(),
    );
    Ok(
        json!({"trackId":track_id,"title":title,"artist":artist,"artworkUrl":artwork_url,"note":note}),
    )
}

pub fn sanitize_player_panel_completion(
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
pub struct SearchUiRequest {
    pub query: String,
    pub source_id: String,
    pub kind: String,
}

pub fn parse_search_ui_request(arguments: &Value) -> Result<SearchUiRequest, ToolError> {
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

pub fn sanitize_search_ui_completion(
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

pub fn sanitize_search_ui_completion_with_coverage(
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
