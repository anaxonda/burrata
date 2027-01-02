//! Guest listening: what one guest browser session may do, as per-guest
//! permission switches (no access levels). A guest starts with nothing.
//!
//! Records without a permission set are the older read-only browser guests
//! and keep their behaviour ([`crate::remote::guest_allows`]). A guest that
//! carries a [`GuestPermissions`] is held to exactly these switches: every
//! tool and every stream is denied unless a switch allows it, whatever else
//! the guest's token could reach. Delete, settings, sign-ins, history and
//! other guests are never reachable: they are not in any switch's tool list.
//! A party is a preset of the same set ([`GuestPermissions::party_preset`]).

use burrata_service::{CommandError, CommandSpec, ErrorCode, Scope, ServiceCtx};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How much of a set of playlists a switch covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    #[default]
    None,
    Selected,
    All,
}

/// Library visibility or playlist editing: none, only the listed playlists, or all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaylistAccess {
    pub mode: Reach,
    /// Playlist ids when `mode` is `selected`.
    pub playlists: Vec<String>,
}

/// Explicit source access and playlist visibility for a listening guest.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestLibraryAccess {
    pub saved_library: bool,
    pub jellyfin: bool,
    pub subsonic: bool,
    pub playlists: PlaylistAccess,
}

impl PlaylistAccess {
    pub fn all() -> Self {
        Self {
            mode: Reach::All,
            playlists: Vec::new(),
        }
    }
    pub fn covers(&self, playlist_id: &str) -> bool {
        match self.mode {
            Reach::None => false,
            Reach::All => true,
            Reach::Selected => self.playlists.iter().any(|id| id == playlist_id),
        }
    }
}

/// What a guest may do to the host's playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackAccess {
    #[default]
    None,
    Queue,
    Full,
}

/// How far a guest may use the host's Spotify sign-in. The host makes the calls; the guest never
/// receives the credential. Each step includes the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpotifyAccess {
    #[default]
    Off,
    /// Use it for matching and metadata.
    Matching,
    /// Also search Spotify.
    Search,
    /// Also browse the host's own Spotify playlists.
    Playlists,
}

/// How far a guest may use the host's YouTube sign-in (YouTube search needs no sign-in: it is
/// part of "Search online").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YoutubeAccess {
    #[default]
    Off,
    Playlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GuestDuration {
    OneHour,
    #[default]
    Today,
    UntilStopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RadioAccess {
    pub mode: Reach,
    pub stations: Vec<String>,
}
impl RadioAccess {
    pub fn covers(&self, id: &str) -> bool {
        self.mode == Reach::All
            || (self.mode == Reach::Selected && self.stations.iter().any(|s| s == id))
    }
}

/// One guest's switches. The default is the minimal guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "GuestPermissions", rename_all = "camelCase", default)]
pub struct GuestPermissions {
    #[serde(getter = "GuestPermissions::legacy_library_projection")]
    pub library: PlaylistAccess,
    #[serde(
        default,
        deserialize_with = "deserialize_library_access",
        skip_serializing_if = "Option::is_none"
    )]
    pub library_access: Option<GuestLibraryAccess>,
    /// Search online sources through the host's matching (never the host's accounts).
    pub search_online: bool,
    pub playback: PlaybackAccess,
    /// Start a Party using the host’s saved Party settings.
    pub can_start_party: bool,
    /// The guest keeps playlists in their own browser (no server effect).
    pub browser_playlists: bool,
    pub save_playlists_on_server: bool,
    pub export_playlists: bool,
    pub edit_playlists: PlaylistAccess,
    /// The guest's browser may use the download route to keep a copy.
    pub save_to_device: bool,
    pub download_on_server: bool,
    pub spotify: SpotifyAccess,
    pub youtube: YoutubeAccess,
    pub duration: GuestDuration,
    /// The guest link needs the typed code (default: open).
    pub require_code: bool,
    /// Beat views and BPM for the songs the guest plays in its browser. The
    /// host analyses the audio it serves; its saved analysis is never used.
    pub beats: bool,
    pub ai_matching: bool,
    pub connected_services: bool,
    pub remove_songs: bool,
    pub radio_stations: RadioAccess,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_conversions: Option<usize>,
    /// Read only from the host policy, never from an individual grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_ai_requests: Option<u32>,
}

impl Default for GuestPermissions {
    fn default() -> Self {
        Self {
            library: Default::default(),
            library_access: None,
            search_online: false,
            playback: PlaybackAccess::None,
            can_start_party: false,
            browser_playlists: false,
            save_playlists_on_server: false,
            export_playlists: false,
            edit_playlists: Default::default(),
            save_to_device: false,
            download_on_server: false,
            spotify: SpotifyAccess::Matching,
            connected_services: true,
            remove_songs: false,
            radio_stations: Default::default(),
            guest_conversions: None,
            youtube: YoutubeAccess::Off,
            duration: GuestDuration::Today,
            require_code: false,
            beats: false,
            ai_matching: true,
            daily_ai_requests: None,
        }
    }
}

fn deserialize_library_access<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<GuestLibraryAccess>, D::Error> {
    GuestLibraryAccess::deserialize(deserializer).map(Some)
}

impl Serialize for GuestPermissions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for GuestPermissions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut permissions = Self::deserialize(deserializer)?;
        if permissions.library_access.is_some() {
            permissions.library = PlaylistAccess::default();
        }
        Ok(permissions)
    }
}

impl GuestPermissions {
    /// What a NEW guest gets when the host has not saved a guest policy: search online, the host's
    /// media-server libraries (they only matter when connected), playlists kept in the guest's own
    /// browser, songs saved to their device, AI matching and beats. `Default` stays the minimal guest.
    /// Catalog matching and AI matching also default on for older records.
    pub fn new_guest_default() -> Self {
        Self {
            search_online: true,
            browser_playlists: true,
            save_to_device: true,
            beats: true,
            library_access: Some(GuestLibraryAccess {
                saved_library: false,
                jellyfin: true,
                subsonic: true,
                playlists: PlaylistAccess::default(),
            }),
            duration: GuestDuration::Today,
            require_code: false,
            ..Self::default()
        }
    }

    fn legacy_library_projection(&self) -> PlaylistAccess {
        if self.library_access.is_some() {
            PlaylistAccess::default()
        } else {
            self.library.clone()
        }
    }

    /// Old-style switches in the current form. It only narrows: an old "all" is the saved
    /// library and every playlist, never a media server.
    pub fn mapped(mut self) -> Self {
        if self.library_access.is_none() {
            let playlists = std::mem::take(&mut self.library);
            self.library_access = Some(GuestLibraryAccess {
                saved_library: playlists.mode == Reach::All,
                jellyfin: false,
                subsonic: false,
                playlists,
            });
        }
        self
    }

    pub fn has_explicit_library_access(&self) -> bool {
        self.library_access.is_some()
    }

    pub fn playlists_access(&self) -> &PlaylistAccess {
        self.library_access
            .as_ref()
            .map_or(&self.library, |access| &access.playlists)
    }

    pub fn shares_saved_library(&self) -> bool {
        self.library_access
            .as_ref()
            .map_or(self.library.mode == Reach::All, |access| {
                access.saved_library
            })
    }

    pub fn shares_media_server(&self, provider: &str) -> bool {
        self.library_access
            .as_ref()
            .is_some_and(|access| match provider {
                "jellyfin" => access.jellyfin,
                "subsonic" => access.subsonic,
                _ => false,
            })
    }

    /// A playlist this guest just saved on the host: the guest may then see and edit that one
    /// playlist (and nothing else it was not already given).
    pub fn with_own_playlist(&self, playlist_id: &str) -> Self {
        let mut next = self.clone();
        let view = match &mut next.library_access {
            Some(access) => &mut access.playlists,
            None => &mut next.library,
        };
        for access in [view, &mut next.edit_playlists] {
            match access.mode {
                Reach::All => {}
                Reach::None => {
                    access.mode = Reach::Selected;
                    access.playlists = vec![playlist_id.to_string()];
                }
                Reach::Selected => {
                    if !access.playlists.iter().any(|id| id == playlist_id) {
                        access.playlists.push(playlist_id.to_string());
                    }
                }
            }
        }
        next
    }

    /// A party guest: online search and queueing, plus exactly the library the host's party
    /// record shares. Media servers are not part of a party.
    pub fn party_preset(access: &GuestLibraryAccess) -> Self {
        Self {
            library_access: Some(GuestLibraryAccess {
                saved_library: access.saved_library,
                playlists: access.playlists.clone(),
                ..Default::default()
            }),
            search_online: true,
            playback: PlaybackAccess::Queue,
            spotify: SpotifyAccess::Off,
            connected_services: false,
            browser_playlists: true,
            ..Self::default()
        }
    }
}

/// Catalog pages that always use the host's Spotify sign-in.
const SPOTIFY_ACCOUNT_TOOLS: &[&str] = &[
    "browse_remote_artist_tracks",
    "get_remote_album_tracks",
    "get_remote_artist",
    "get_remote_track",
];

/// Tools any permissioned guest needs to start (its own limited settings view).
const BASELINE: &[&str] = &["get_settings", "get_my_permissions"];
const SEARCH_TOOLS: &[&str] = &[
    "list_search_sources",
    "search_source",
    "catalog_artist_suggestions",
];
/// Public-catalog reads that open what Search online returned (album and artist pages, artwork). They read
/// MusicBrainz/Discogs/Bandcamp/etc. and write only the shared catalog cache; none reads the host's library,
/// notes, history or playback. Lyrics are excluded: `get_lyrics` reads the host's current playback.
const CATALOG_PAGE_TOOLS: &[&str] = &[
    "get_release_tracks",
    "get_release_editions",
    "get_discogs_master_versions",
    "get_remote_album_tracks",
    "get_remote_track",
    "get_remote_artist",
    "get_artist_profile",
    "get_artist_discography",
    "get_artist_releases",
    "get_artist_top_tracks",
    "get_artist_tracks",
    "get_artist_artwork",
    "get_artist_ai_text",
    "get_artist_collaborations",
    "browse_remote_artist_tracks",
    "lookup_recording_artwork",
];
const QUEUE_TOOLS: &[&str] = &["queue_tracks", "play_tracks_queued"];
const FULL_PLAYBACK_TOOLS: &[&str] = &[
    "playback_command",
    "pause_playback",
    "set_pause_after",
    "resume_playback",
    "seek_playback",
    "play_tracks",
    "play_search_result",
    "play_chapter",
    "restore_queue",
];
const PLAYBACK_READ_TOOLS: &[&str] = &["playback_state", "get_playback_snapshot"];
const PLAYLIST_EDIT_TOOLS: &[&str] = &[
    "add_tracks_to_playlist",
    "append_playlist_entries",
    "move_playlist_entry",
    "remove_playlist_entries",
];
const EXPORT_TOOLS: &[&str] = &[
    "preview_portable_playlist_export",
    "render_portable_playlist_export",
];
/// Reads of the host's signed-in Spotify or YouTube account (the `provider` argument says which).
pub(crate) const ACCOUNT_PLAYLIST_TOOLS: &[&str] = &[
    "list_remote_playlists",
    "get_remote_playlist",
    "search_remote_playlists",
];
/// Guests may start a server download, never read the host's queue: the list,
/// status and server-status tools show other people's jobs and target paths,
/// and operations carry no owner a guest could be held to.
const SERVER_DOWNLOAD_TOOLS: &[&str] = &["download_on_server"];
/// Tools that read the host's download queue; refused to every guest.
pub const GUEST_DOWNLOAD_QUEUE_READS: &[&str] = &[
    "list_download_operations",
    "get_download_operation",
    "download_server_status",
];
/// Render-only reads with no host data: open to every permissioned guest. The dictionaries are
/// public files; a guest looks up words in those the host has, and never adds or removes one.
const OPEN_TOOLS: &[&str] = &[
    "get_capabilities",
    "get_sidebar_layout",
    "list_dictionaries",
    "lookup_dictionary_word",
];
/// Public catalog tools added to [`CATALOG_PAGE_TOOLS`]'s family: search results, radio, transcripts,
/// identity links. They read public services and the shared catalog cache, never the host's library.
pub(crate) const CATALOG_MORE_TOOLS: &[&str] = &[
    // Which public catalogs list the artist on screen (MusicBrainz relations); no host choices or files.
    "catalog_artist_crosswalk",
    "resolve_classical_work_composer",
    "catalog_search_identity_links",
    "catalog_search_release_links",
    "resolve_bandcamp_artist_alias",
    "browse_youtube_channel_videos",
    "get_station_details",
    "search_radio_stations",
    "resolve_youtube_display_artist",
    // One public video's description, read without any account and stored nowhere.
    "load_youtube_video_description",
    "get_song_radio",
    "search_albums",
    "search_artists",
    "search_tracks",
    "youtube_upload_dates",
];
const LIVE_CONCERT_TOOLS: &[&str] = &[
    "search_live_artists",
    "list_live_shows",
    "list_live_venues",
    "get_live_show",
    "search_live_songs",
];

const COMPOSED_WORK_TOOLS: &[&str] = &[
    "list_composer_works",
    "get_catalog_work",
    "list_work_recordings",
];

const ARTIST_PLACE_TOOLS: &[&str] = &[
    "search_artist_areas",
    "list_artists_by_area",
    "get_artist_popularity",
];

const REGIONAL_CHART_TOOLS: &[&str] = &["get_regional_song_chart", "get_period_popularity"];

pub(crate) fn public_music_metadata(name: &str) -> bool {
    LIVE_CONCERT_TOOLS.contains(&name)
        || COMPOSED_WORK_TOOLS.contains(&name)
        || ARTIST_PLACE_TOOLS.contains(&name)
        || REGIONAL_CHART_TOOLS.contains(&name)
}

/// Tools that would otherwise read the host's playback or library to know the track: a guest must
/// name the track itself (`track` for album lookups, `visibleTrack` for lyrics), never a host id.
const NAMED_TRACK_TOOLS: &[(&str, &str)] = &[
    ("resolve_track_album", "track"),
    ("get_cached_track_album", "track"),
    ("get_lyrics", "visibleTrack"),
    ("search_lyric_candidates", "visibleTrack"),
    ("select_lyric_candidate", "visibleTrack"),
];

/// Whether a reply to `name` lists public search, catalog or account rows,
/// whose public addresses a guest needs to open them. Every other reply holds
/// what the host saved or queued, and its song rows carry no address.
pub(crate) fn lists_public_rows(name: &str) -> bool {
    [
        SEARCH_TOOLS,
        CATALOG_PAGE_TOOLS,
        CATALOG_MORE_TOOLS,
        LIVE_CONCERT_TOOLS,
        COMPOSED_WORK_TOOLS,
        ARTIST_PLACE_TOOLS,
        REGIONAL_CHART_TOOLS,
        ACCOUNT_PLAYLIST_TOOLS,
        SERVER_DOWNLOAD_TOOLS,
    ]
    .iter()
    .any(|tools| tools.iter().any(|tool| *tool == name))
        || NAMED_TRACK_TOOLS.iter().any(|(tool, _)| *tool == name)
}

/// The generic refusal a guest sees (the tool name stays in the host's log only).
fn not_shared(name: &str) -> CommandError {
    eprintln!("burrata-daemon: guest tool refused: {name}");
    denied("The host has not shared this with guests")
}

/// The track ids a `get_track` / `get_tracks` call asks for.
pub fn track_ids_of(args: &Value) -> Vec<String> {
    arg_ids(args, &["trackId", "ids"])
}

/// The argument object a guest names a track with, when it is complete enough to use.
fn named_track<'a>(name: &str, args: &'a Value) -> Option<&'a Value> {
    let key = NAMED_TRACK_TOOLS.iter().find(|(tool, _)| *tool == name)?.1;
    let track = args.get(key)?;
    (names(track, &["title", "trackName"]) && names(track, &["artist", "artistName"]))
        .then_some(track)
}

fn names(track: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| track[*key].as_str().is_some_and(|v| !v.trim().is_empty()))
}

/// The refusal for a call that names its song by title only. It is about the arguments alone:
/// nothing is looked up, so it says nothing about what the host has.
fn missing_artist(name: &str, args: &Value) -> Option<CommandError> {
    let key = NAMED_TRACK_TOOLS.iter().find(|(tool, _)| *tool == name)?.1;
    let track = args.get(key)?;
    if !names(track, &["title", "trackName"]) || names(track, &["artist", "artistName"]) {
        return None;
    }
    Some(CommandError::invalid_argument(if key == "track" {
        "This song has no artist, so its album can't be looked up."
    } else {
        "This song has no artist, so its lyrics can't be looked up."
    }))
}

/// Rewrite a guest's arguments so a handler never reads a host track or the host's playback:
/// the named track stands alone (no host `trackId`, local path or detection context).
pub fn sanitize_named_track_args(name: &str, args: &Value) -> Value {
    let mut args = args.clone();
    // The radio's first song is the one the guest names, never a record of the host's.
    if name == "get_song_radio" {
        if let Some(object) = args.as_object_mut() {
            object.remove("trackId");
        }
    }
    if let Some((_, key)) = NAMED_TRACK_TOOLS.iter().find(|(tool, _)| *tool == name) {
        if let Some(object) = args.as_object_mut() {
            object.remove("trackId");
            if let Some(track) = object.get_mut(*key).and_then(Value::as_object_mut) {
                for field in ["trackId", "localPath", "detection"] {
                    track.remove(field);
                }
            }
        }
    }
    args
}

/// Opening one YouTube playlist by id or link without the host's YouTube grant: allowed with Search online,
/// and then only as a public playlist read with no account ([`sanitize_guest_args`] forces it).
fn public_playlist_read(perms: &GuestPermissions, name: &str, args: &Value) -> bool {
    name == "get_remote_playlist"
        && args["provider"] == "youtube"
        && perms.search_online
        && perms.youtube < YoutubeAccess::Playlists
}

/// Spotify Search gets public search results without bindings, and exact pages
/// only through the public verifier.
pub(crate) fn public_spotify_playlist_read(
    perms: &GuestPermissions,
    name: &str,
    args: &Value,
) -> bool {
    matches!(name, "get_remote_playlist" | "search_remote_playlists")
        && args["provider"] == "spotify"
        && perms.spotify == SpotifyAccess::Search
}

/// The arguments a guest's call really runs with.
pub fn sanitize_guest_args(perms: &GuestPermissions, name: &str, args: &Value) -> Value {
    let mut args = sanitize_named_track_args(name, args);
    if public_playlist_read(&perms.clone().mapped(), name, &args) {
        args["publicOnly"] = Value::Bool(true);
    }
    if public_spotify_playlist_read(perms, name, &args) {
        if let Some(object) = args.as_object_mut() {
            object.remove("publicOnly");
        }
    }
    args
}

fn guest_artist_provider_granted(perms: &GuestPermissions, provider: &str) -> bool {
    match provider {
        "spotify" => perms.spotify >= SpotifyAccess::Search,
        "musicbrainz" | "discogs" | "monochrome" | "youtube-music" | "bandcamp" => {
            perms.search_online
        }
        _ => false,
    }
}

/// Cut a reply down to what this guest may go on to use: the sources it may search, and no Spotify
/// artist links without the host's Spotify choice (their pages would be refused).
pub fn project_guest_sources(
    perms: &GuestPermissions,
    search_source: &CommandSpec,
    name: &str,
    result: &mut Value,
) {
    // The two link searches return maps keyed by the input identity, not rows.
    burrata_service::tracks::project_guest_catalog_links(
        name,
        result,
        guest_artist_provider_granted(perms, "spotify"),
    );
    if name == "get_artist_profile" {
        if let Some(links) = result["links"].as_array_mut() {
            links.retain(|link| {
                link["provider"] != "spotify" || guest_artist_provider_granted(perms, "spotify")
            });
        }
        return;
    }
    let Some(rows) = result.as_array_mut() else {
        return;
    };
    match name {
        "list_search_sources" => rows
            .retain(|row| gate(perms, search_source, &json!({"sourceIds": [row["id"]]})).is_ok()),
        "catalog_artist_crosswalk" => rows.retain(|row| {
            row["provider"]
                .as_str()
                .is_some_and(|provider| guest_artist_provider_granted(perms, provider))
        }),
        _ => {}
    }
}

fn denied(message: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::TokenScopeDenied, message)
}

fn arg_ids(args: &Value, keys: &[&str]) -> Vec<String> {
    let mut ids = Vec::new();
    for key in keys {
        match args.get(*key) {
            Some(Value::String(id)) => ids.push(id.clone()),
            Some(Value::Array(list)) => {
                ids.extend(list.iter().filter_map(|v| v.as_str().map(str::to_owned)))
            }
            _ => {}
        }
    }
    ids
}

pub(crate) fn connected_catalog(name: &str) -> bool {
    CATALOG_PAGE_TOOLS.contains(&name)
        || matches!(
            name,
            "catalog_artist_suggestions"
                | "search_source"
                | "search_artists"
                | "search_albums"
                | "search_tracks"
                | "resolve_track_album"
                | "catalog_artist_crosswalk"
                | "catalog_search_identity_links"
                | "catalog_search_release_links"
                | "resolve_classical_work_composer"
        )
}

pub(crate) fn playlist_write(name: &str) -> bool {
    name == "create_playlist" || PLAYLIST_EDIT_TOOLS.contains(&name)
}

// Use the same destination the handler will edit. Ambiguous aliases, raw
// client metadata and the handler's global replay key are never accepted.
fn scoped_playlist_gate(
    perms: &GuestPermissions,
    name: &str,
    args: &Value,
) -> Result<(), CommandError> {
    let refuse = || denied("Guests can only edit shared tracks in permitted playlists");
    if args.get("idempotencyKey").is_some()
        || args.get("tracks").is_some()
        || args.get("undoTokens").is_some()
    {
        return Err(refuse());
    }
    if name == "create_playlist" {
        return perms
            .save_playlists_on_server
            .then_some(())
            .ok_or_else(refuse);
    }
    let id = match (args.get("playlistId"), args.get("collectionId")) {
        (Some(id), None) => id,
        (None, Some(id)) if name != "add_tracks_to_playlist" => id,
        _ => return Err(refuse()),
    };
    let id = id.as_str().ok_or_else(refuse)?;
    if id.trim() != id
        || id.is_empty()
        || id.chars().count() > 300
        || !perms.edit_playlists.covers(id)
        // Moving an entry answers about what the playlist holds: it also needs the view grant.
        || (name == "move_playlist_entry" && !perms.playlists_access().covers(id))
    {
        return Err(refuse());
    }
    if name == "remove_playlist_entries" {
        return (perms.remove_songs
            && perms.playlists_access().covers(id)
            && args.get("playlistId").is_some()
            && args.get("trackIds").is_none()
            && ((args["undoGuestRemoval"] == true && args.get("entries").is_none())
                || (args.get("undoGuestRemoval").is_none()
                    && args["entries"]
                        .as_array()
                        .is_some_and(|rows| (1..=500).contains(&rows.len())))))
        .then_some(())
        .ok_or_else(refuse);
    }
    if name != "move_playlist_entry" {
        let ids = args["trackIds"].as_array().ok_or_else(refuse)?;
        let max = if name == "append_playlist_entries" {
            300
        } else {
            500
        };
        if !(1..=500).contains(&ids.len())
            || !ids.iter().all(|v| {
                v.as_str().is_some_and(|id| {
                    !id.is_empty()
                        && id.len() <= max
                        && id.trim() == id
                        && !id.chars().any(char::is_control)
                })
            })
        {
            return Err(refuse());
        }
    }
    // The transport checks current destination eligibility and track access.
    Ok(())
}

fn explicit_library_gate(
    perms: &GuestPermissions,
    name: &str,
    args: &Value,
) -> Result<(), CommandError> {
    let playlists = perms.playlists_access();
    let shares_library = perms.shares_saved_library()
        || perms.shares_media_server("jellyfin")
        || perms.shares_media_server("subsonic");
    let permitted = match name {
        "list_playlists" | "list_collections" => playlists.mode != Reach::None,
        // The handler limits these to shared playlists; each track id is authorized by the transport.
        "get_playlist" => args["playlistId"]
            .as_str()
            .or_else(|| args["collectionId"].as_str())
            .is_some_and(|id| playlists.covers(id)),
        "get_playlist_artwork" => {
            let ids = arg_ids(args, &["collectionIds"]);
            playlists.mode != Reach::None
                && !ids.is_empty()
                && ids.iter().all(|id| playlists.covers(id))
        }
        "get_track" | "get_tracks" => {
            perms.search_online || perms.shares_saved_library() || playlists.mode != Reach::None
        }
        "list_tracks_page" | "ui_list_tracks_page" => match args["view"].as_str() {
            Some("library") => shares_library && args["collectionId"].is_null(),
            Some("collection" | "collections") => args["collectionId"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && playlists.covers(id)),
            _ => false,
        },
        "ui_list_library_entities" | "list_library_entity_tracks" | "get_library_entity" => {
            shares_library
        }
        _ => false,
    };
    if permitted {
        Ok(())
    } else {
        Err(denied(
            "The host has not shared that library view with guests",
        ))
    }
}

pub(crate) fn catalog_browse_provider(tool: &str) -> Option<&'static str> {
    match tool {
        "browse_jellyfin" => Some("jellyfin"),
        "browse_subsonic" => Some("subsonic"),
        _ => None,
    }
}

pub(crate) fn catalog_artwork_provider(tool: &str) -> Option<&'static str> {
    match tool {
        "get_jellyfin_track_artwork" => Some("jellyfin"),
        "get_subsonic_track_artwork" => Some("subsonic"),
        _ => None,
    }
}

/// A sort that orders by the host's listening history. No guest switch allows it: the order
/// alone would tell a guest what the host plays.
pub(crate) fn refuse_listening_sort(args: &Value) -> Result<(), CommandError> {
    let listening = ["sortField", "sort"].iter().any(|key| {
        args[*key]
            .as_str()
            .is_some_and(burrata_store::storage::is_listening_sort)
    });
    if listening {
        Err(denied("Guests cannot see the host's listening history"))
    } else {
        Ok(())
    }
}

/// The arguments a listening guest may give a track list, by name and value. Anything else could
/// filter or order by something private: listening history, when tracks were added, the host's
/// files, notes or tempo edits, likes. Unknown names are refused.
pub(crate) fn refuse_private_page_arguments(name: &str, args: &Value) -> Result<(), CommandError> {
    let entities = matches!(
        name,
        "ui_list_library_entities" | "list_library_entity_tracks" | "get_library_entity"
    );
    if !entities && !matches!(name, "list_tracks_page" | "ui_list_tracks_page") {
        return Ok(());
    }
    let one_of = |value: &Value, allowed: &[&str]| {
        value.is_null() || value.as_str().is_some_and(|v| allowed.contains(&v))
    };
    let track_sorts = [
        "sourceOrder",
        "title",
        "artist",
        "album",
        "duration",
        "durationSeconds",
        "releaseDate",
        "rank",
    ];
    let allowed = args.as_object().is_some_and(|args| {
        args.iter().all(|(key, value)| match key.as_str() {
            // Albums and artists, and the tracks of one.
            "kind" if entities => one_of(value, &["album", "artist"]),
            "id" | "artistId" | "descending" | "minDuration" | "maxDuration" | "savedOnly"
                if entities =>
            {
                true
            }
            // Says how to group artists; the guest's lists group by the track's own artist.
            "artistGrouping" if entities => true,
            "source" if entities => public_source(value),
            "sort" if name == "ui_list_library_entities" => {
                one_of(value, &["name", "artist", "year", "tracks", "source"])
            }
            "sort" if entities => one_of(value, &track_sorts),
            "year" | "familyListingId" if entities => value.is_null(),
            "includeDerived" if entities => value.is_null() || value == &Value::Bool(false),
            "releaseFrom" | "releaseTo"
                if matches!(
                    name,
                    "list_tracks_page" | "ui_list_tracks_page" | "list_library_entity_tracks"
                ) =>
            {
                value.is_null() || value.as_str().is_some_and(|s| s.len() <= 10)
            }
            "collectionId" | "limit" | "offset" | "query" | "direction" | "minDurationSeconds"
            | "maxDurationSeconds" => true,
            "view" => one_of(value, &["library", "collection", "collections"]),
            // "rank" is the list's own order.
            "sortField" => one_of(value, &track_sorts),
            "availability" => one_of(value, &["all"]),
            "provider" => public_source(value),
            "hasNote" => value.is_null() || value == &Value::Bool(false),
            "addedFrom" => value.is_null(),
            _ => false,
        })
    });
    if allowed {
        Ok(())
    } else {
        Err(denied("The host has not shared this with guests"))
    }
}

/// Library sources, alone or combined. "local" would filter by the host's files.
fn public_source(value: &Value) -> bool {
    value.is_null()
        || value.as_str().is_some_and(|value| {
            matches!(value, "" | "all" | "none" | "personal")
                || value
                    .split(',')
                    .all(|part| matches!(part, "saved" | "__saved__" | "jellyfin" | "subsonic"))
        })
}

/// Authorize the provider fields the handler uses. Names, titles and query
/// text do not select an account or widen a guest's search grant.
fn catalog_request_allowed(perms: &GuestPermissions, name: &str, args: &Value) -> bool {
    let spotify_allowed = perms.spotify >= SpotifyAccess::Search;
    if SPOTIFY_ACCOUNT_TOOLS.contains(&name) {
        return spotify_allowed && (name != "get_remote_track" || args["provider"] == "spotify");
    }
    let selector_allowed =
        |selector: &Value, allow_spotify: bool| match selector["provider"].as_str() {
            Some("musicbrainz" | "discogs" | "youtube-music" | "bandcamp" | "monochrome") => {
                perms.search_online
            }
            Some("spotify") => allow_spotify && spotify_allowed,
            _ => false,
        };
    match name {
        "get_artist_artwork" => {
            selector_allowed(&args["artist"], true)
                && (args["origin"].is_null() || selector_allowed(&args["origin"], true))
        }
        "catalog_artist_crosswalk" => selector_allowed(&args["artist"], true),
        "get_artist_profile"
        | "get_artist_discography"
        | "get_artist_releases"
        | "get_artist_top_tracks"
        | "get_artist_tracks"
        | "get_artist_collaborations" => selector_allowed(&args["artist"], false),
        "get_release_tracks" | "get_release_editions" => {
            let release = &args["release"];
            selector_allowed(&release["release"], false)
                && release
                    .get("provider")
                    .is_none_or(|outer| outer == &release["release"]["provider"])
                && ((name == "get_release_tracks" && args.get("artist").is_none())
                    || selector_allowed(&args["artist"], false))
        }
        _ => perms.search_online,
    }
}

/// Whether a guest with `perms` may call `spec` with `args`. Deny by default.
pub fn gate(
    perms: &GuestPermissions,
    spec: &CommandSpec,
    args: &Value,
) -> Result<(), CommandError> {
    let name = spec.name.as_str();
    let perms = &perms.clone().mapped();
    // Rows sent by a guest would become the host's catalog rows: songs are named by id.
    if playlist_write(name) && args.get("tracks").is_some_and(|rows| !rows.is_null()) {
        return Err(denied("Guests can only add songs by their id"));
    }
    refuse_listening_sort(args)?;
    refuse_private_page_arguments(name, args)?;
    if name == "resolve_youtube_link" {
        return (perms.search_online
            || perms.shares_saved_library()
            || perms.shares_media_server("jellyfin")
            || perms.shares_media_server("subsonic")
            || perms.playlists_access().mode != Reach::None)
            .then_some(())
            .ok_or_else(|| not_shared(name));
    }
    if BASELINE.contains(&name) {
        return Ok(());
    }
    // The ticket in the arguments is bound to this guest and one song it may play.
    if name == "list_radio_stations" {
        return (perms.radio_stations.mode != Reach::None)
            .then_some(())
            .ok_or_else(|| not_shared(name));
    }
    if matches!(
        name,
        "get_station_details" | "resolve_radio_station_artwork"
    ) {
        let id = args["stationId"].as_str().unwrap_or_default();
        let shared = id
            .strip_prefix("shared:")
            .is_some_and(|s| perms.radio_stations.covers(s));
        let public = perms.search_online
            && (burrata_providers::radio::is_directory_station_id(id)
                || (name == "get_station_details"
                    && burrata_providers::radio::get_radio_stations()
                        .iter()
                        .any(|s| s.id == id)));
        return (shared || public)
            .then_some(())
            .ok_or_else(|| not_shared(name));
    }
    if name == "get_stream_beats" {
        return if perms.beats {
            Ok(())
        } else {
            Err(not_shared(name))
        };
    }
    if let Some(provider) = catalog_browse_provider(name) {
        return if perms.shares_media_server(provider) {
            Ok(())
        } else {
            Err(denied(
                "The host has not shared that library source with guests",
            ))
        };
    }
    if let Some(provider) = catalog_artwork_provider(name) {
        let playlists = perms.playlists_access();
        let possible = perms.has_explicit_library_access()
            && (perms.shares_media_server(provider)
                || perms.shares_saved_library()
                || playlists.mode == Reach::All
                || (playlists.mode == Reach::Selected && !playlists.playlists.is_empty()));
        let exact_id = args["trackId"].as_str().is_some_and(|id| {
            id.len() <= 2000
                && !id.chars().any(char::is_control)
                && id
                    .split_once(':')
                    .is_some_and(|(prefix, item)| prefix == provider && !item.is_empty())
        });
        return if possible && exact_id {
            Ok(()) // The transport must still check the exact track.
        } else {
            Err(denied("The host has not shared artwork for this track"))
        };
    }
    if name == "party_control" && perms.can_start_party {
        // Only the session that actually started this party can pass the membership check.
        return Ok(());
    }
    if name == "party_start" {
        if !perms.can_start_party {
            return Err(denied(
                "The host has not allowed this guest to start a Party",
            ));
        }
        // Besides settings, a browser may name itself, so that a block holds.
        if !args
            .as_object()
            .is_some_and(|args| args.keys().all(|key| key == "client"))
        {
            return Err(denied(
                "Guests can start a Party only with the host’s saved settings",
            ));
        }
        return Ok(());
    }
    if ACCOUNT_PLAYLIST_TOOLS.contains(&name) {
        let provider = args.get("provider").and_then(Value::as_str).unwrap_or("");
        let allowed = match provider {
            "spotify" => {
                perms.spotify
                    >= if name == "search_remote_playlists" {
                        SpotifyAccess::Search
                    } else {
                        SpotifyAccess::Playlists
                    }
            }
            "youtube" => perms.youtube >= YoutubeAccess::Playlists,
            _ => false,
        };
        return if allowed
            || public_playlist_read(perms, name, args)
            || public_spotify_playlist_read(perms, name, args)
        {
            Ok(())
        } else {
            Err(denied("The host has not shared that account with guests"))
        };
    }
    if name == "catalog_artist_suggestions" {
        let provider = args.get("provider").and_then(Value::as_str).unwrap_or("");
        return match provider {
            id if perms.search_online && crate::party::guest_suggestion_provider(id) => Ok(()),
            "spotify" if perms.spotify >= SpotifyAccess::Matching => Ok(()),
            _ => Err(denied("Guests cannot search that source")),
        };
    }
    // Server-private reads stay closed whatever the switches say.
    let switched = SEARCH_TOOLS.contains(&name)
        || EXPORT_TOOLS.contains(&name)
        || SERVER_DOWNLOAD_TOOLS.contains(&name)
        || PLAYBACK_READ_TOOLS.contains(&name);
    if crate::remote::GUEST_DENIED_READ.contains(&name) && !switched {
        return Err(not_shared(name));
    }
    if crate::party::is_library_read_tool(name) {
        return explicit_library_gate(perms, name, args);
    }
    if SEARCH_TOOLS.contains(&name) {
        if name == "search_source" {
            // Spotify is the host's sign-in (its own choice); every other source is "Search online".
            let ids = args
                .get("sourceIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let (spotify, others): (Vec<_>, Vec<_>) =
                ids.iter().partition(|id| id.as_str() == Some("spotify"));
            if !spotify.is_empty() && perms.spotify < SpotifyAccess::Search {
                return Err(denied("The host has not shared Spotify search with guests"));
            }
            if (!others.is_empty() || spotify.is_empty()) && !perms.search_online {
                return Err(denied("Online search is not allowed for guests"));
            }
            let mut rest = args.clone();
            rest["sourceIds"] = Value::Array(others.into_iter().cloned().collect());
            let settings = crate::party::PartySettings {
                library_access: GuestLibraryAccess {
                    saved_library: !perms.has_explicit_library_access()
                        && perms.shares_saved_library(),
                    ..Default::default()
                },
                ..Default::default()
            };
            if rest["sourceIds"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
                || spotify.is_empty()
            {
                crate::party::check_guest_search_source(&settings, &rest)?;
            } else if args.get("searchId").is_some_and(|v| !v.is_null()) {
                return Err(denied("Guests cannot poll a running search"));
            }
            return Ok(());
        }
        return if perms.search_online || perms.spotify >= SpotifyAccess::Search {
            Ok(())
        } else {
            Err(denied("Online search is not allowed for guests"))
        };
    }
    if PLAYBACK_READ_TOOLS.contains(&name) {
        return if perms.playback > PlaybackAccess::None {
            Ok(())
        } else {
            Err(denied("Guests may not see the host's playback"))
        };
    }
    // Persisted playback grants cannot authorize host mutations. Ordinary
    // guests play locally; Party mutations use the separately gated Party tools.
    if QUEUE_TOOLS.contains(&name) || FULL_PLAYBACK_TOOLS.contains(&name) {
        return Err(denied(
            "Guests may not control the host's playback or queue",
        ));
    }
    if name == "remove_playlist_entries"
        || (perms.has_explicit_library_access() && playlist_write(name))
    {
        return scoped_playlist_gate(perms, name, args);
    }
    if name == "create_playlist" {
        return if perms.save_playlists_on_server {
            Ok(())
        } else {
            Err(denied("Guests may not save playlists on the host"))
        };
    }
    if PLAYLIST_EDIT_TOOLS.contains(&name) {
        let ids = arg_ids(args, &["playlistId", "collectionId"]);
        return if !ids.is_empty() && ids.iter().all(|id| perms.edit_playlists.covers(id)) {
            Ok(())
        } else {
            Err(denied("Guests may not edit that playlist"))
        };
    }
    if EXPORT_TOOLS.contains(&name) {
        let ids = arg_ids(args, &["collectionId"]);
        return if perms.export_playlists
            && !ids.is_empty()
            && ids.iter().all(|id| perms.playlists_access().covers(id))
        {
            Ok(())
        } else {
            Err(denied("Guests may not export that playlist"))
        };
    }
    if SERVER_DOWNLOAD_TOOLS.contains(&name) {
        return if perms.download_on_server {
            Ok(())
        } else {
            Err(denied("Guests may not download on the host's server"))
        };
    }
    if name == "lookup_word_online" {
        return if perms.search_online {
            Ok(())
        } else {
            Err(not_shared(name))
        };
    }
    if OPEN_TOOLS.contains(&name) {
        return Ok(());
    }
    // Waveform jobs and cached bins are indexed by host asset, never public listing.
    if name == "get_waveform_analysis" {
        return Err(not_shared(name));
    }
    if NAMED_TRACK_TOOLS.iter().any(|(tool, _)| *tool == name) {
        if name == "select_lyric_candidate"
            && (!args["text"].is_null()
                || matches!(args["candidateId"].as_str(), Some("paste" | "online")))
        {
            return Err(not_shared(name));
        }
        if !perms.search_online {
            return Err(not_shared(name));
        }
        return if named_track(name, args).is_some() {
            Ok(())
        } else {
            Err(missing_artist(name, args).unwrap_or_else(|| not_shared(name)))
        };
    }
    if name == "catalog_artist_crosswalk" {
        // Cross-provider identity lookups require the public catalog plus the anchor's own grant.
        return (perms.search_online
            && args["artist"]["provider"]
                .as_str()
                .is_some_and(|provider| guest_artist_provider_granted(perms, provider)))
        .then_some(())
        .ok_or_else(|| not_shared(name));
    }
    if public_music_metadata(name) {
        return if perms.search_online {
            Ok(())
        } else {
            Err(denied("Online search is not allowed for guests"))
        };
    }
    if CATALOG_PAGE_TOOLS.contains(&name) || CATALOG_MORE_TOOLS.contains(&name) {
        if name == "search_tracks" {
            crate::party::check_guest_track_search(args)?;
        }
        return if catalog_request_allowed(perms, name, args) {
            Ok(())
        } else {
            Err(denied("Online search is not allowed for guests"))
        };
    }
    Err(not_shared(name))
}

/// Whether this tool, once allowed to a permissioned guest, runs with the full principal
/// (the guest's token is read-only, but these control tools were just allowed by a switch).
pub fn needs_full_principal(spec: &CommandSpec) -> bool {
    spec.scope != Scope::Read
}

/// Whether a guest may receive a bus event. Deny by default: no host-private event
/// (downloads, library edits, settings, other guests) ever reaches an ordinary guest.
/// `perms` is `None` for a party guest or a legacy guest.
pub fn guest_may_see_event(perms: Option<&GuestPermissions>, party: bool, name: &str) -> bool {
    if party {
        return name.starts_with("party");
    }
    let Some(perms) = perms else { return false };
    match name {
        // Native playback state is the same data as the playback-read tools.
        "native-playback-state" | "native-playback-position" => {
            perms.playback > PlaybackAccess::None
        }
        // Only the shared scopes change under the guest.
        "library-changed" | "automation-library-changed" => {
            perms.shares_saved_library() || perms.playlists_access().mode != Reach::None
        }
        _ => false,
    }
}

/// Providers of public online audio a "Search online" guest may play on its own device.
/// Host-library, Soulseek, Spotify (the host's sign-in) and media-server ids are never here.
pub const ONLINE_STREAM_PROVIDERS: &[&str] = &[
    "youtube",
    "youtube-music",
    "soundcloud",
    "bandcamp",
    "monochrome",
    "itunes",
    "deezer",
    "relisten",
];

/// A guest with Search online at a Spotify level that allows `get_remote_track` may play (and, with
/// Save to device, keep) any public Spotify song, from public audio: never from the host's account.
pub fn may_stream_spotify(perms: &GuestPermissions, track_id: &str, download: bool) -> bool {
    perms.search_online
        && perms.spotify >= SpotifyAccess::Search
        && is_spotify_song_id(track_id)
        && (!download || perms.save_to_device)
}

/// `spotify:` and Spotify's 22 letters or digits.
pub fn is_spotify_song_id(track_id: &str) -> bool {
    track_id
        .strip_prefix("spotify:")
        .is_some_and(|item| item.len() == 22 && item.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// A song a guest gets from the internet, not from the host's library.
pub fn is_guest_online_song(track_id: &str) -> bool {
    is_online_stream_id(track_id) || is_spotify_song_id(track_id)
}

/// Whether `track_id` is a public online catalog id. A `catalog:` id (an album
/// page row) additionally has to have been shown to a guest: see
/// `Store::remember_guest_catalog_track`.
pub fn is_online_stream_id(track_id: &str) -> bool {
    if burrata_store::storage::guest_catalog_id(track_id) {
        return true;
    }
    track_id.len() <= 2000
        && !track_id.chars().any(char::is_control)
        && track_id.split_once(':').is_some_and(|(provider, item)| {
            !item.is_empty() && ONLINE_STREAM_PROVIDERS.contains(&provider)
        })
}

/// A guest with Search online may stream (and, with Save to device, keep) a public online result.
pub fn may_stream_online(perms: &GuestPermissions, track_id: &str, download: bool) -> bool {
    perms.search_online && is_online_stream_id(track_id) && (!download || perms.save_to_device)
}

/// The public directory ID of a station's track ID (`radio:rb:<uuid>`). The host's custom and
/// built-in stations have none.
pub fn directory_station(track_id: &str) -> Option<&str> {
    track_id
        .strip_prefix("radio:")
        .filter(|id| burrata_providers::radio::is_directory_station_id(id))
}

/// A guest with Search online may listen to a station of the public directory, never save it.
pub fn may_stream_station(perms: &GuestPermissions, track_id: &str, download: bool) -> bool {
    !download
        && ((perms.search_online && directory_station(track_id).is_some())
            || track_id
                .strip_prefix("radio:shared:")
                .is_some_and(|id| perms.radio_stations.covers(id)))
}

/// Whether a permissioned guest may stream (or, with `download`, keep a copy of) `track_id`.
pub fn may_stream(
    perms: &GuestPermissions,
    ctx: &ServiceCtx,
    track_id: &str,
    download: bool,
) -> bool {
    if download && !perms.save_to_device {
        return false;
    }
    if may_stream_online(perms, track_id, download) {
        return true;
    }
    if perms.has_explicit_library_access() {
        // Explicit guests are authorized per listing by the stream layer, never by the legacy field.
        return false;
    }
    match perms.library.mode {
        Reach::All => true,
        Reach::None => false,
        Reach::Selected => perms.library.playlists.iter().any(|id| {
            ctx.store
                .list_tracks("collection", Some(id))
                .is_ok_and(|tracks| tracks.iter().any(|t| t.id == track_id))
        }),
    }
}

#[cfg(test)]
pub(crate) mod catalog_fixtures {
    use serde_json::{json, Value};

    pub(crate) const SPOTIFY_ID: &str = "0123456789abcdefghijkl";

    pub(crate) fn public_artist() -> Value {
        json!({"provider":"musicbrainz","id":"550e8400-e29b-41d4-a716-446655440000"})
    }

    pub(crate) fn public_release() -> Value {
        json!({
            "release":{"provider":"musicbrainz","id":"550e8400-e29b-41d4-a716-446655440001"},
            "title":"Spotify sessions",
            "year":null,"releaseDate":null,"country":null,"label":null,
            "catalogNumber":null,"format":null,"primaryType":null,"trackCount":null,
            "tracks":[],"credits":[],
            "sourceUrl":"https://musicbrainz.org/release/550e8400-e29b-41d4-a716-446655440001"
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_guest_searches_only_named_public_catalogs_and_names_the_radio_song() {
        use serde_json::json;
        let check = crate::party::check_guest_track_search;
        for ids in [json!(["youtube"]), json!(["beatport", "traxsource"])] {
            assert!(check(&json!({"query":"a","providers":ids})).is_ok());
        }
        for args in [
            json!({"query":"a"}),
            json!({"query":"a","providers":[]}),
            json!({"query":"a","providers":["library"]}),
            json!({"query":"a","providers":["beatport","library"]}),
            json!({"query":"a","providers":["soulseek"]}),
            json!({"query":"a","providers":["jellyfin"]}),
        ] {
            assert!(check(&args).is_err(), "{args}");
        }
        let args = super::sanitize_named_track_args(
            "get_song_radio",
            &json!({"trackId":"local:1","track":{"title":"T","artist":"A"}}),
        );
        assert!(args.get("trackId").is_none() && args["track"]["title"] == "T");
        for tool in ["get_track_details", "discover_music", "resolve_any"] {
            assert!(!super::CATALOG_MORE_TOOLS.contains(&tool), "{tool}");
        }
    }

    #[test]
    fn new_guest_default_shares_public_music_and_nothing_personal() {
        let p = GuestPermissions::new_guest_default();
        assert!(p.search_online && p.browser_playlists && p.save_to_device && p.beats);
        assert!(p.shares_media_server("jellyfin") && p.shares_media_server("subsonic"));
        assert!(!p.shares_saved_library());
        assert_eq!(p.duration, GuestDuration::Today);
        assert!(!p.require_code && !p.can_start_party && !p.save_playlists_on_server);
        assert!(!p.export_playlists && !p.download_on_server);
        assert_eq!(p.playback, PlaybackAccess::None);
        assert_eq!(p.spotify, SpotifyAccess::Matching);
        assert_eq!(p.youtube, YoutubeAccess::Off);
        // Fields missing from an already stored policy still fall back to the minimal guest.
        let stored: GuestPermissions =
            serde_json::from_value(serde_json::json!({"requireCode": true})).unwrap();
        assert!(
            !stored.search_online && !stored.browser_playlists && stored.library_access.is_none()
        );
        assert!(!stored.save_to_device && !stored.beats);
        assert!(stored.ai_matching && p.ai_matching);
        assert!(stored.connected_services && !stored.remove_songs);
        assert_eq!(stored.spotify, SpotifyAccess::Matching);
        let off: GuestPermissions =
            serde_json::from_value(json!({"spotify":"off","connectedServices":false})).unwrap();
        assert_eq!(off.spotify, SpotifyAccess::Off);
        assert!(!off.connected_services);
        assert_eq!(stored.daily_ai_requests, None);
    }

    use super::*;

    /// The party preset sharing nothing, or everything.
    fn party(share: bool) -> GuestPermissions {
        GuestPermissions::party_preset(&GuestLibraryAccess {
            saved_library: share,
            playlists: if share {
                PlaylistAccess::all()
            } else {
                PlaylistAccess::default()
            },
            ..Default::default()
        })
    }
    use serde_json::json;

    #[test]
    fn no_guest_switch_allows_a_sort_by_the_hosts_listening_history() {
        let registry = burrata_service::catalog::registry();
        let shared_everything = GuestPermissions {
            library_access: Some(GuestLibraryAccess {
                saved_library: true,
                jellyfin: true,
                subsonic: true,
                playlists: PlaylistAccess::all(),
            }),
            ..party(false)
        };
        for perms in [shared_everything, party(true)] {
            for (tool, args) in [
                ("list_tracks_page", json!({"view":"library"})),
                ("ui_list_tracks_page", json!({"view":"library"})),
                ("query_tracks", json!({"view":"library"})),
                ("ui_list_library_entities", json!({"kind":"album"})),
                ("list_library_entities", json!({"kind":"artist"})),
                ("list_library_entity_tracks", json!({"id":"album:1"})),
                ("list_playlists", json!({})),
                ("list_collections", json!({})),
                ("list_track_prefix", json!({"view":"library"})),
            ] {
                let spec = registry.lookup(tool).expect(tool);
                for key in ["sortField", "sort"] {
                    for sort in ["lastPlayed", "myPlays"] {
                        let mut args = args.clone();
                        args[key] = sort.into();
                        assert!(gate(&perms, spec, &args).is_err(), "{tool} {key} {sort}");
                    }
                }
            }
            // The same listing stays open under an ordinary sort.
            let page = registry.lookup("list_tracks_page").unwrap();
            assert!(gate(&perms, page, &json!({"view":"library","sortField":"title"})).is_ok());
        }
    }

    #[test]
    fn guest_ownership_probes_share_a_single_denial_code() {
        let p = GuestPermissions {
            search_online: true,
            library_access: Some(Default::default()),
            ..Default::default()
        };
        for name in [
            "match_artist_playback_sources",
            "list_artist_local_assets_page",
            "get_playlist_hierarchy",
            "list_collections",
        ] {
            let spec = burrata_service::catalog::registry().lookup(name).unwrap();
            assert_eq!(
                gate(&p, spec, &json!({})).unwrap_err().code.as_str(),
                "TOKEN_SCOPE_DENIED"
            );
        }
    }

    #[test]
    fn legacy_library_policy_keeps_its_existing_scope() {
        let legacy: GuestPermissions = serde_json::from_value(json!({
            "library": {"mode": "all"}
        }))
        .unwrap();
        assert!(!legacy.has_explicit_library_access());
        assert!(legacy.shares_saved_library());
        assert_eq!(legacy.playlists_access().mode, Reach::All);
        assert!(!legacy.shares_media_server("jellyfin"));
        assert!(serde_json::to_value(&legacy)
            .unwrap()
            .get("libraryAccess")
            .is_none());
    }

    #[test]
    fn explicit_library_policy_ignores_and_never_projects_broad_legacy_grants() {
        let mut guest: GuestPermissions = serde_json::from_value(json!({
            "library": {"mode": "all"},
            "libraryAccess": {
                "jellyfin": true,
                "playlists": {"mode": "selected", "playlists": ["shared"]}
            }
        }))
        .unwrap();
        assert_eq!(guest.library, PlaylistAccess::default());
        assert!(!guest.shares_saved_library());
        assert!(guest.shares_media_server("jellyfin"));
        assert!(!guest.shares_media_server("subsonic"));
        assert!(guest.playlists_access().covers("shared"));
        assert!(!guest.playlists_access().covers("private"));

        // A Rust caller can populate the legacy field but cannot put it on the wire.
        guest.library = PlaylistAccess::all();
        let output = serde_json::to_value(&guest).unwrap();
        assert_eq!(output["library"], json!({"mode": "none", "playlists": []}));
        assert_eq!(
            output["libraryAccess"]["playlists"],
            json!({"mode": "selected", "playlists": ["shared"]})
        );
        assert!(serde_json::from_value::<GuestPermissions>(json!({
            "library": {"mode": "all"},
            "libraryAccess": null
        }))
        .is_err());
    }

    #[test]
    fn an_own_playlist_extends_only_the_effective_visibility_and_edit_grants() {
        let guest: GuestPermissions = serde_json::from_value(json!({
            "libraryAccess": {
                "savedLibrary": true, "subsonic": true,
                "playlists": {"mode": "selected", "playlists": ["shared"]}
            }
        }))
        .unwrap();
        let updated = guest
            .with_own_playlist("created")
            .with_own_playlist("created");
        assert_eq!(updated.playlists_access().playlists, ["shared", "created"]);
        assert_eq!(updated.edit_playlists.playlists, ["created"]);
        assert_eq!(updated.library.mode, Reach::None);
        assert!(updated.shares_saved_library());
        assert!(updated.shares_media_server("subsonic"));
    }

    #[test]
    fn scoped_guest_playlist_and_saved_library_queries_are_independent() {
        let mut guest: GuestPermissions = serde_json::from_value(json!({
            "libraryAccess": {
                "playlists": {"mode": "selected", "playlists": ["shared"]}
            }
        }))
        .unwrap();
        for tool in ["list_tracks_page", "ui_list_tracks_page"] {
            assert!(ok(
                &guest,
                tool,
                json!({"view":"collections","collectionId":"shared"})
            ));
            assert!(!ok(
                &guest,
                tool,
                json!({"view":"collections","collectionId":"private"})
            ));
            assert!(!ok(&guest, tool, json!({"view":"library"})));
            assert!(!ok(
                &guest,
                tool,
                json!({"view":"collections","collectionId":"shared","hasNote":true})
            ));
        }
        assert!(ok(&guest, "list_playlists", json!({})));
        assert!(ok(&guest, "get_playlist", json!({"playlistId":"shared"})));
        assert!(!ok(&guest, "get_playlist", json!({"playlistId":"private"})));
        let scope = guest.library_access.as_mut().unwrap();
        scope.saved_library = true;
        scope.playlists.mode = Reach::None;
        assert!(ok(&guest, "ui_list_tracks_page", json!({"view":"library"})));
        assert!(!ok(&guest, "list_collections", json!({})));
        assert!(!ok(
            &guest,
            "ui_list_tracks_page",
            json!({"view":"collections","collectionId":"shared"})
        ));
    }

    fn spec(name: &str) -> &'static CommandSpec {
        burrata_service::catalog::registry()
            .lookup(name)
            .unwrap_or_else(|| panic!("no tool {name}"))
    }
    fn ok(perms: &GuestPermissions, name: &str, args: Value) -> bool {
        gate(perms, spec(name), &args).is_ok()
    }

    #[test]
    fn scoped_artwork_is_track_specific_and_can_follow_a_playlist_grant() {
        let guest = GuestPermissions {
            library_access: Some(GuestLibraryAccess {
                playlists: PlaylistAccess {
                    mode: Reach::Selected,
                    playlists: vec!["shared".into()],
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let args = json!({"trackId":"jellyfin:exact"});
        assert!(ok(&guest, "get_jellyfin_track_artwork", args.clone()));
        assert!(!ok(&guest, "get_subsonic_track_artwork", args.clone()));
        assert!(!ok(&guest, "browse_jellyfin", json!({})));
        assert!(!ok(
            &GuestPermissions::default(),
            "get_jellyfin_track_artwork",
            args
        ));
    }

    #[test]
    fn a_new_guest_can_do_nothing_but_read_its_own_settings() {
        let none = GuestPermissions::default();
        assert!(ok(&none, "get_settings", json!({})));
        for tool in [
            "list_tracks",
            "list_playlists",
            "search_source",
            "playback_state",
            "queue_tracks",
            "playback_command",
            "add_tracks_to_playlist",
            "download_on_server",
            "get_party",
            "list_playback_history",
        ] {
            assert!(
                !ok(
                    &none,
                    tool,
                    json!({"playlistId":"p1","collectionId":"p1","sourceIds":["youtube"]})
                ),
                "{tool}"
            );
        }
    }

    #[test]
    fn guests_may_only_filter_and_sort_track_lists_by_public_fields() {
        let shared = GuestPermissions {
            library_access: Some(GuestLibraryAccess {
                saved_library: true,
                playlists: PlaylistAccess::all(),
                ..Default::default()
            }),
            ..GuestPermissions::default()
        };
        let library = json!({"view":"library"});
        let playlist = json!({"view":"collections","collectionId":"p1"});
        for tool in ["list_tracks_page", "ui_list_tracks_page"] {
            for view in [&library, &playlist] {
                let with = |key: &str, value: Value| {
                    let mut args = view.clone();
                    args[key] = value;
                    ok(&shared, tool, args)
                };
                // What the guest page sends, and the public orders.
                assert!(with("query", json!("a")) && with("offset", json!(100)));
                assert!(with("limit", json!(100)) && with("availability", json!("all")));
                assert!(with("availability", Value::Null) && with("provider", json!("all")));
                assert!(with("provider", json!("saved,jellyfin")));
                assert!(!with("provider", json!("saved,local")));
                for sort in [
                    "sourceOrder",
                    "title",
                    "artist",
                    "album",
                    "duration",
                    "durationSeconds",
                    "releaseDate",
                    "rank",
                ] {
                    assert!(with("sortField", json!(sort)), "{tool} {sort}");
                }
                for sort in [
                    "dateAdded",
                    "bpm",
                    "key",
                    "plays",
                    "views",
                    "lastPlayed",
                    "myPlays",
                ] {
                    assert!(!with("sortField", json!(sort)), "{tool} {sort}");
                }
                for availability in ["local", "not-local", "missing", ""] {
                    assert!(
                        !with("availability", json!(availability)),
                        "{tool} {availability}"
                    );
                }
                assert!(!with("provider", json!("local")), "{tool}");
                assert!(!with("hasNote", json!(true)));
                assert!(!with("addedFrom", json!("youtube")));
                assert!(!with("favoritesOnly", json!(true)));
                assert!(!with("sort", json!("title")));
            }
        }
    }

    #[test]
    fn library_switch_none_selected_all() {
        let mut p = GuestPermissions::default();
        p.library = PlaylistAccess {
            mode: Reach::Selected,
            playlists: vec!["p1".into()],
        };
        assert!(ok(&p, "list_playlists", json!({})));
        assert!(ok(&p, "get_playlist", json!({"playlistId":"p1"})));
        assert!(
            !ok(&p, "get_playlist", json!({"playlistId":"p2"})),
            "a hidden playlist"
        );
        assert!(!ok(&p, "get_playlist", json!({})), "no id is refused");
        assert!(ok(
            &p,
            "get_playlist_artwork",
            json!({"collectionIds":["p1"]})
        ));
        assert!(!ok(
            &p,
            "get_playlist_artwork",
            json!({"collectionIds":["p1","p2"]})
        ));
        for whole in [
            "list_tracks",
            "search_library",
            "list_library_entities",
            "query_tracks",
        ] {
            assert!(
                !ok(&p, whole, json!({})),
                "{whole} exposes the whole library"
            );
        }
        // An old "all" is now the saved library and every playlist, through the listed reads only.
        p.library = PlaylistAccess::all();
        assert!(!ok(&p, "list_tracks", json!({})));
        assert!(ok(&p, "get_playlist", json!({"playlistId":"p9"})));
        assert!(ok(&p, "list_tracks_page", json!({"view":"library"})));
        assert!(ok(&p, "ui_list_library_entities", json!({"kind":"album"})));
    }

    #[test]
    fn search_online_works_with_the_library_hidden_and_never_reaches_the_library_unless_shared() {
        let mut p = GuestPermissions::default();
        p.search_online = true;
        let q = |sources: Value| json!({"query":"x","kinds":["track"],"sourceIds":sources});
        assert!(ok(&p, "search_source", q(json!(["youtube"]))));
        assert!(
            !ok(&p, "search_source", q(json!(["library"]))),
            "library source needs the full library"
        );
        assert!(!ok(&p, "search_source", q(json!(["soulseek"]))));
        assert!(!ok(
            &p,
            "search_source",
            json!({"query":"x","kinds":["track"],"sourceIds":["youtube"],"searchId":"s"})
        ));
        assert!(!ok(&p, "list_tracks", json!({})));
        // As for every guest with switches, search does not reach into the library.
        p.library = PlaylistAccess::all();
        assert!(!ok(&p, "search_source", q(json!(["library"]))));
        p.search_online = false;
        assert!(!ok(&p, "search_source", q(json!(["youtube"]))));
    }

    #[test]
    fn guest_playback_isolation_stored_grants() {
        let mut p = GuestPermissions::default();
        assert!(!ok(&p, "playback_state", json!({})));
        p.playback = PlaybackAccess::Queue;
        assert!(
            ok(&p, "playback_state", json!({}))
                && !ok(&p, "queue_tracks", json!({"trackIds":["a"]}))
        );
        for control in [
            "playback_command",
            "pause_playback",
            "set_pause_after",
            "seek_playback",
            "play_tracks",
            "restore_queue",
        ] {
            assert!(!ok(&p, control, json!({})), "{control} must be denied");
        }
        p.playback = PlaybackAccess::Full;
        let p: GuestPermissions = serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
        for &tool in QUEUE_TOOLS.iter().chain(FULL_PLAYBACK_TOOLS) {
            assert!(!ok(&p, tool, json!({})), "stored full grant: {tool}");
        }
        assert!(!ok(&p, "party_add_to_queue", json!({})));
        for action in ["play", "resolve_artist_library"] {
            assert!(!ok(
                &p,
                "playback_command",
                json!({
                    "command":{"action":action,"fromView":{"view":"artistLibrary"}}
                })
            ));
        }
    }

    #[test]
    fn scoped_playlist_edits_require_ids_and_reject_ambiguous_or_replayed_writes() {
        let p = GuestPermissions {
            library_access: Some(GuestLibraryAccess::default()),
            save_playlists_on_server: true,
            edit_playlists: PlaylistAccess::all(),
            ..Default::default()
        };
        let append = "append_playlist_entries";
        assert!(ok(&p, append, json!({"collectionId":"p","trackIds":["a"]})));
        for args in [
            json!({"collectionId":"p","tracks":[],"trackIds":["a"]}),
            json!({"collectionId":"p","undoTokens":["token"],"trackIds":["a"]}),
            json!({"collectionId":"p","playlistId":"q","trackIds":["a"]}),
            json!({"collectionId":"p","trackIds":[""]}),
            json!({"collectionId":"p","trackIds":vec!["a";501]}),
        ] {
            assert!(!ok(&p, append, args));
        }
        assert!(!ok(
            &p,
            "create_playlist",
            json!({"name":"New","idempotencyKey":"old"})
        ));
    }

    #[test]
    fn moving_an_entry_needs_the_view_grant_as_well_as_the_edit_grant() {
        let chosen = || PlaylistAccess {
            mode: Reach::Selected,
            playlists: vec!["p1".into()],
        };
        let guest = |view: PlaylistAccess| GuestPermissions {
            library_access: Some(GuestLibraryAccess {
                playlists: view,
                ..Default::default()
            }),
            edit_playlists: chosen(),
            ..Default::default()
        };
        let args = json!({"collectionId":"p1","from":0,"to":1});
        let edit_only = guest(PlaylistAccess::default());
        assert!(!ok(&edit_only, "move_playlist_entry", args.clone()));
        assert!(ok(&guest(chosen()), "move_playlist_entry", args));
        let args = json!({"playlistId":"p1","entries":[{"trackId":"a","ordinal":0}]});
        let mut p = guest(chosen());
        let legacy = GuestPermissions {
            library: chosen(),
            edit_playlists: chosen(),
            ..Default::default()
        };
        assert!(!ok(&legacy, "remove_playlist_entries", args.clone()));
        let remove = |p: &GuestPermissions| ok(p, "remove_playlist_entries", args.clone());
        assert!(!remove(&p));
        p.remove_songs = true;
        assert!(remove(&p));
        assert!(!ok(
            &p,
            "remove_playlist_entries",
            json!({"playlistId":"p1","trackIds":["a"]})
        ));
        p.edit_playlists = Default::default();
        assert!(!remove(&p));
        assert!(!remove(&party(true)));
    }

    #[test]
    fn edit_playlists_is_none_selected_or_all_and_never_deletes() {
        let mut p = GuestPermissions::default();
        assert!(!ok(
            &p,
            "add_tracks_to_playlist",
            json!({"playlistId":"p1","trackIds":["a"]})
        ));
        p.edit_playlists = PlaylistAccess {
            mode: Reach::Selected,
            playlists: vec!["p1".into()],
        };
        assert!(ok(
            &p,
            "add_tracks_to_playlist",
            json!({"playlistId":"p1","trackIds":["a"]})
        ));
        assert!(!ok(
            &p,
            "add_tracks_to_playlist",
            json!({"playlistId":"p2","trackIds":["a"]})
        ));
        let moving = json!({"playlistId":"p1","from":0,"to":1});
        assert!(
            !ok(&p, "move_playlist_entry", moving.clone()),
            "moving also needs the view grant"
        );
        p.library = PlaylistAccess {
            mode: Reach::Selected,
            playlists: vec!["p1".into()],
        };
        assert!(ok(&p, "move_playlist_entry", moving));
        p.edit_playlists = PlaylistAccess::all();
        assert!(ok(
            &p,
            "append_playlist_entries",
            json!({"playlistId":"p2","trackIds":["a"]})
        ));
        for destructive in [
            "remove_playlist_entries",
            "create_playlist",
            "set_favorite",
            "clear_playback_history",
        ] {
            assert!(
                !ok(&p, destructive, json!({"playlistId":"p1"})),
                "{destructive}"
            );
        }
    }

    #[test]
    fn export_and_server_download_need_their_own_switch() {
        let mut p = GuestPermissions::default();
        p.library = PlaylistAccess {
            mode: Reach::Selected,
            playlists: vec!["p1".into()],
        };
        assert!(!ok(
            &p,
            "render_portable_playlist_export",
            json!({"collectionId":"p1"})
        ));
        p.export_playlists = true;
        assert!(ok(
            &p,
            "render_portable_playlist_export",
            json!({"collectionId":"p1"})
        ));
        assert!(
            !ok(
                &p,
                "render_portable_playlist_export",
                json!({"collectionId":"p2"})
            ),
            "only a visible playlist"
        );
        assert!(!ok(&p, "download_on_server", json!({})));
        p.download_on_server = true;
        assert!(ok(&p, "download_on_server", json!({})));
        p.save_playlists_on_server = true;
        for tool in ["create_playlist", "add_tracks_to_playlist"] {
            assert!(!ok(
                &p,
                tool,
                json!({"playlistId":"p","tracks":[{"id":"x"}]})
            ));
        }
    }

    #[test]
    fn owner_data_settings_accounts_and_other_guests_stay_closed_with_every_switch_on() {
        let all = GuestPermissions {
            library: PlaylistAccess::all(),
            search_online: true,
            playback: PlaybackAccess::Full,
            browser_playlists: true,
            save_playlists_on_server: true,
            export_playlists: true,
            edit_playlists: PlaylistAccess::all(),
            save_to_device: true,
            download_on_server: true,
            spotify: SpotifyAccess::Playlists,
            youtube: YoutubeAccess::Playlists,
            ..Default::default()
        };
        for tool in [
            "list_playback_history",
            "get_connections",
            "get_release_setup",
            "save_settings",
            "set_network_share",
            "get_network_share",
            "revoke_paired_device",
            "set_guest_access",
            "create_share_invite",
            "list_notes",
            "list_bookmarks",
            "get_device_sync_status",
            "start_device_sync",
            "party_start",
            "remove_playlist_entries",
            "delete_playlist",
            "clear_playback_history",
            "local_ownership",
            // Host-only actions the guest UI must not offer either: likes, bookmarks, notes.
            "set_favorite",
            "create_track_bookmark",
            "delete_track_bookmark",
            "set_note",
            "delete_note",
        ] {
            if let Some(s) = burrata_service::catalog::registry().lookup(tool) {
                assert!(
                    gate(&all, s, &json!({"playlistId":"p1"})).is_err(),
                    "{tool} must stay closed"
                );
            }
        }
    }

    #[test]
    fn saving_a_playlist_on_the_host_is_its_own_switch_and_grants_only_that_playlist() {
        let mut p = GuestPermissions::default();
        assert!(!ok(&p, "create_playlist", json!({"name":"Mine"})));
        p.save_playlists_on_server = true;
        assert!(ok(&p, "create_playlist", json!({"name":"Mine"})));
        // Saving does not by itself open anything that already exists.
        assert!(!ok(
            &p,
            "add_tracks_to_playlist",
            json!({"playlistId":"p1","trackIds":["t"]})
        ));
        let own = p.with_own_playlist("p9");
        assert!(ok(
            &own,
            "add_tracks_to_playlist",
            json!({"playlistId":"p9","trackIds":["t"]})
        ));
        assert!(!ok(
            &own,
            "add_tracks_to_playlist",
            json!({"playlistId":"p1","trackIds":["t"]})
        ));
        assert!(own.library.covers("p9") && !own.library.covers("p1"));
    }

    #[test]
    fn search_online_opens_public_catalog_pages_but_nothing_private() {
        let public = GuestPermissions {
            search_online: true,
            spotify: SpotifyAccess::Off,
            ..Default::default()
        };
        let spotify = GuestPermissions {
            search_online: false,
            spotify: SpotifyAccess::Search,
            ..Default::default()
        };
        let both = GuestPermissions {
            search_online: true,
            ..spotify.clone()
        };
        use super::catalog_fixtures::{public_artist, public_release, SPOTIFY_ID};
        let artist = public_artist();
        let release = public_release();
        for name in SPOTIFY_ACCOUNT_TOOLS {
            let args = match *name {
                "get_remote_track" => json!({"provider":"spotify","trackId":SPOTIFY_ID}),
                "get_remote_album_tracks" => json!({"albumId":SPOTIFY_ID}),
                _ => json!({"artistId":SPOTIFY_ID}),
            };
            assert!(!ok(&public, name, args.clone()), "{name} uses Spotify");
            assert!(ok(&spotify, name, args), "{name} accepts Spotify Search");
        }
        assert!(!ok(
            &both,
            "get_remote_track",
            json!({"provider":"musicbrainz","trackId":SPOTIFY_ID})
        ));
        for (name, args) in [
            (
                "get_artist_tracks",
                json!({"artist":artist,"query":"Spotify sessions"}),
            ),
            (
                "get_artist_artwork",
                json!({"artist":artist,"name":"Spotify sessions"}),
            ),
            ("get_release_tracks", json!({"release":release})),
            (
                "get_release_editions",
                json!({"release":release,"artist":artist}),
            ),
            ("search_albums", json!({"query":"Spotify sessions"})),
            ("search_artists", json!({"query":"Spotify sessions"})),
            (
                "search_tracks",
                json!({"query":"Spotify sessions","providers":["youtube"]}),
            ),
            (
                "catalog_artist_crosswalk",
                json!({"artist":artist,"name":"Spotify sessions"}),
            ),
        ] {
            assert!(
                ok(&public, name, args.clone()),
                "{name}: a public selector ignores free text"
            );
            assert!(
                !ok(&spotify, name, args),
                "{name}: text cannot substitute for Search online"
            );
        }
        let spotify_artist = json!({"provider":"spotify","id":SPOTIFY_ID});
        let pure_spotify = json!({"artist":spotify_artist, "name":"MusicBrainz catalog"});
        assert!(ok(&spotify, "get_artist_artwork", pure_spotify.clone()));
        assert!(ok(&both, "catalog_artist_crosswalk", pure_spotify.clone()));
        assert!(!ok(
            &spotify,
            "catalog_artist_crosswalk",
            pure_spotify.clone()
        ));
        assert!(!ok(
            &public,
            "catalog_artist_crosswalk",
            pure_spotify.clone()
        ));
        assert!(!ok(&public, "get_artist_artwork", pure_spotify.clone()));
        assert!(!ok(&both, "get_artist_profile", pure_spotify));
        assert!(!ok(
            &both,
            "catalog_artist_crosswalk",
            json!({"artist":{"id":SPOTIFY_ID},"name":"Fixture artist"})
        ));
        let mixed = json!({"artist":artist,"origin":spotify_artist});
        assert!(!ok(&public, "get_artist_artwork", mixed.clone()));
        assert!(!ok(&spotify, "get_artist_artwork", mixed.clone()));
        assert!(ok(&both, "get_artist_artwork", mixed));
        let mut spotify_release = release.clone();
        spotify_release["release"] = json!({"provider":"spotify","id":SPOTIFY_ID});
        let mut ambiguous_release = release.clone();
        ambiguous_release["provider"] = json!("discogs");
        let mut private_release = release;
        private_release["release"] = json!({"provider":"library","id":"host-release"});
        for (name, invalid) in [
            (
                "get_artist_artwork",
                json!({"artist":artist,"origin":{"provider":"library","id":"r"}}),
            ),
            ("get_release_tracks", json!({"release":spotify_release})),
            ("get_release_tracks", json!({"release":ambiguous_release})),
            ("get_release_tracks", json!({"release":private_release})),
        ] {
            assert!(
                !ok(&both, name, invalid),
                "{name}: unsupported or ambiguous provider"
            );
        }
        for name in ["get_notes", "list_playback_history"] {
            assert!(!ok(&both, name, json!({})), "{name} stays private");
        }
    }

    #[test]
    fn guest_public_music_metadata_requires_the_online_search_grant() {
        let mut perms = GuestPermissions::default();
        let tools = LIVE_CONCERT_TOOLS
            .iter()
            .chain(COMPOSED_WORK_TOOLS)
            .chain(ARTIST_PLACE_TOOLS)
            .chain(REGIONAL_CHART_TOOLS);
        for name in tools.clone() {
            assert!(!ok(&perms, name, json!({"query":"Spotify show"})));
        }
        perms.search_online = true;
        for name in tools {
            let spec = burrata_service::catalog::registry().lookup(name).unwrap();
            assert!(!crate::party::party_guest_allows(spec), "{name}");
            assert!(ok(&perms, name, json!({"query":"Spotify show"})), "{name}");
            assert!(lists_public_rows(name));
        }
    }

    #[test]
    fn discogs_release_history_uses_the_public_catalog_and_live_credentials_scope() {
        let tool = "get_discogs_master_versions";
        let args = json!({"masterId":"481", "sourceUrl":"https://www.discogs.com/master/481"});
        let mut perms = GuestPermissions {
            connected_services: true,
            ..Default::default()
        };
        assert!(!ok(&perms, tool, args.clone()));
        perms.search_online = true;
        assert!(ok(&perms, tool, args.clone()));
        perms.connected_services = false;
        assert!(ok(&perms, tool, args));
        assert!(connected_catalog(tool));
        assert!(lists_public_rows(tool));
        assert!(!crate::party::party_guest_allows(spec(tool)));
    }

    #[test]
    fn artist_place_membership_stays_private_even_with_library_and_catalog_grants() {
        let perms = GuestPermissions {
            library_access: Some(GuestLibraryAccess {
                saved_library: true,
                jellyfin: true,
                subsonic: true,
                ..Default::default()
            }),
            search_online: true,
            connected_services: true,
            ..Default::default()
        };
        let tool = "library_artists_by_area";
        let args = json!({"areaMbid":"00000000-0000-4000-8000-000000000081",
            "artistMbids":["00000000-0000-4000-8000-000000000084"]});
        assert!(!ok(&perms, tool, args));
        assert!(!public_music_metadata(tool));
        assert!(!lists_public_rows(tool));
        let spec = burrata_service::catalog::registry().lookup(tool).unwrap();
        assert!(!crate::party::party_guest_allows(spec));
    }

    #[test]
    fn a_video_description_needs_only_search_online_and_never_reaches_a_party_guest() {
        let args = json!({"videoId": "abcdefghijk"});
        let mut p = GuestPermissions::default();
        assert!(!ok(&p, "load_youtube_video_description", args.clone()));
        p.search_online = true;
        assert!(ok(&p, "load_youtube_video_description", args));
        assert!(!ok(
            &p,
            "enrich_youtube_track",
            json!({"trackId": "youtube:abcdefghijk"})
        ));
        assert!(!crate::party::PARTY_GUEST_TOOLS.contains(&"load_youtube_video_description"));
    }

    #[test]
    fn suggestions_require_online_search_and_a_public_navigation_source() {
        let mut p = GuestPermissions {
            spotify: SpotifyAccess::Off,
            ..Default::default()
        };
        for provider in crate::party::GUEST_SEARCH_SOURCES
            .iter()
            .copied()
            .chain(["spotify", "library", "unknown"])
        {
            let args = json!({"provider":provider,"query":"test"});
            p.search_online = false;
            assert!(
                !ok(&p, "catalog_artist_suggestions", args.clone()),
                "{provider}"
            );
            p.search_online = true;
            let public = matches!(
                provider,
                "musicbrainz" | "deezer" | "youtube-music" | "bandcamp" | "monochrome"
            );
            assert_eq!(
                ok(&p, "catalog_artist_suggestions", args),
                public,
                "{provider}"
            );
        }
    }

    #[test]
    fn account_playlists_are_off_by_default() {
        let q = |sources: Value| json!({"query":"x","kinds":["track"],"sourceIds":sources});
        let mut p = GuestPermissions::default();
        assert!(!ok(
            &p,
            "list_remote_playlists",
            json!({"provider":"spotify"})
        ));
        assert!(!ok(
            &p,
            "list_remote_playlists",
            json!({"provider":"youtube"})
        ));
        p.spotify = SpotifyAccess::Off;
        assert!(!ok(
            &p,
            "catalog_artist_suggestions",
            json!({"provider":"spotify","query":"x"})
        ));
        p.spotify = SpotifyAccess::Matching;
        assert!(ok(
            &p,
            "catalog_artist_suggestions",
            json!({"provider":"spotify","query":"x"})
        ));
        assert!(
            !ok(&p, "search_source", q(json!(["spotify"]))),
            "matching is not search"
        );
        assert!(!ok(
            &p,
            "get_remote_playlist",
            json!({"provider":"spotify","playlistId":"a"})
        ));
        p.spotify = SpotifyAccess::Search;
        assert!(
            ok(&p, "search_source", q(json!(["spotify"]))),
            "spotify search without Search online"
        );
        assert!(
            !ok(&p, "search_source", q(json!(["spotify", "youtube"]))),
            "youtube still needs Search online"
        );
        assert!(ok(
            &p,
            "search_remote_playlists",
            json!({"provider":"spotify","query":"x"})
        ));
        for public_only in [false, true] {
            let args = json!({"provider":"spotify","playlistId":"a","publicOnly":public_only});
            assert!(ok(&p, "get_remote_playlist", args.clone()));
            assert!(public_spotify_playlist_read(
                &p,
                "get_remote_playlist",
                &args
            ));
            assert!(sanitize_guest_args(&p, "get_remote_playlist", &args)
                .get("publicOnly")
                .is_none());
        }
        assert!(
            !ok(&p, "list_remote_playlists", json!({"provider":"spotify"})),
            "own playlists need the last step"
        );
        p.spotify = SpotifyAccess::Playlists;
        assert!(
            ok(&p, "list_remote_playlists", json!({"provider":"spotify"}))
                && ok(
                    &p,
                    "get_remote_playlist",
                    json!({"provider":"spotify","playlistId":"a"})
                )
        );
        let stray_flag = json!({"provider":"spotify","playlistId":"a","publicOnly":true});
        assert_eq!(
            sanitize_guest_args(&p, "get_remote_playlist", &stray_flag),
            stray_flag
        );
        assert!(
            !ok(&p, "list_remote_playlists", json!({"provider":"youtube"})),
            "one service never opens the other"
        );
        p.youtube = YoutubeAccess::Playlists;
        assert!(ok(
            &p,
            "list_remote_playlists",
            json!({"provider":"youtube"})
        ));
        for credential in [
            "remote_playlist_connection_status",
            "connect_remote_playlist_provider",
            "disconnect_remote_playlist_provider",
            "get_connections",
            "get_remote_playlist_import_job",
            "import_remote_playlists",
        ] {
            assert!(
                !ok(&p, credential, json!({"provider":"spotify"})),
                "{credential}: the guest never reaches the sign-in itself"
            );
        }
    }

    #[test]
    fn a_public_youtube_playlist_opens_without_the_hosts_account() {
        let youtube =
            json!({"provider":"youtube","playlistId":"PLfixturePublic1","publicOnly":false});
        let spotify = json!({"provider":"spotify","playlistId":"a","publicOnly":true});
        let mut p = GuestPermissions::new_guest_default();
        assert!(ok(&p, "get_remote_playlist", youtube.clone()));
        // Whatever the guest sends, it runs as a read with no account.
        assert_eq!(
            sanitize_guest_args(&p, "get_remote_playlist", &youtube)["publicOnly"],
            json!(true)
        );
        for name in ["list_remote_playlists", "search_remote_playlists"] {
            assert!(!ok(&p, name, json!({"provider":"youtube"})), "{name}");
        }
        assert!(!ok(&p, "get_remote_playlist", spotify));
        p.search_online = false;
        assert!(!ok(&p, "get_remote_playlist", youtube.clone()));
        // With the host's YouTube grant the guest reads through that account, as before.
        p.youtube = YoutubeAccess::Playlists;
        assert!(ok(&p, "get_remote_playlist", youtube.clone()));
        assert_eq!(
            sanitize_guest_args(&p, "get_remote_playlist", &youtube),
            youtube
        );
    }

    #[test]
    fn guest_crosslinks_follow_the_current_catalog_grant() {
        let mut p = GuestPermissions::new_guest_default();
        let search = spec("search_source");
        let public = "https://www.discogs.com/artist/31";
        let spotify = format!("https://open.spotify.com/artist/{}", "a".repeat(22));
        for name in [
            "catalog_search_identity_links",
            "catalog_search_release_links",
        ] {
            let input = json!({"ref": [public, spotify]});
            let mut granted = input.clone();
            p.spotify = SpotifyAccess::Search;
            project_guest_sources(&p, search, name, &mut granted);
            assert_eq!(granted, input);
            p.spotify = SpotifyAccess::Matching;
            project_guest_sources(&p, search, name, &mut granted);
            assert_eq!(granted, json!({"ref": [public]}));
        }
    }

    #[test]
    fn a_guest_sees_every_public_catalog_it_may_search_and_their_artist_links() {
        let mut p = GuestPermissions::new_guest_default();
        let artist = json!({"artist":{"provider":"youtube-music","id":"UC1"},"name":"x"});
        let rows = |p: &GuestPermissions, name: &str, mut value: Value| {
            project_guest_sources(p, spec("search_source"), name, &mut value);
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    row["provider"]
                        .as_str()
                        .or(row["id"].as_str())
                        .unwrap()
                        .to_owned()
                })
                .collect::<Vec<_>>()
        };
        let sources = json!([{"id":"library"},{"id":"musicbrainz"},{"id":"discogs"},{"id":"youtube"},
            {"id":"spotify"},{"id":"soulseek"}]);
        let links = json!([{"provider":"musicbrainz","id":"a"},{"provider":"spotify","id":"b"},{"provider":"discogs","id":"123"}]);
        assert!(ok(&p, "catalog_artist_crosswalk", artist.clone()));
        assert!(!ok(
            &p,
            "catalog_artist_crosswalk",
            json!({"artist":{"provider":"spotify","id":"b"}})
        ));
        assert_eq!(
            rows(&p, "list_search_sources", sources.clone()),
            ["musicbrainz", "discogs", "youtube"]
        );
        assert_eq!(
            rows(&p, "catalog_artist_crosswalk", links.clone()),
            ["musicbrainz", "discogs"]
        );
        p.spotify = SpotifyAccess::Search;
        assert_eq!(
            rows(&p, "list_search_sources", sources.clone()),
            ["musicbrainz", "discogs", "youtube", "spotify"]
        );
        assert_eq!(rows(&p, "catalog_artist_crosswalk", links.clone()).len(), 3);
        p.search_online = false;
        assert_eq!(rows(&p, "catalog_artist_crosswalk", links), ["spotify"]);
        assert!(!ok(
            &p,
            "catalog_artist_crosswalk",
            json!({"artist":{"provider":"spotify","id":"b"}})
        ));
        p.search_online = false;
        p.spotify = SpotifyAccess::Off;
        assert!(rows(&p, "list_search_sources", sources).is_empty());
        assert!(!ok(&p, "catalog_artist_crosswalk", artist));
        // The host's own link choices and the lookups that read them stay closed.
        for name in [
            "catalog_artist_corroborate",
            "get_artist_overrides",
            "set_artist_override",
        ] {
            assert!(!ok(&p, name, json!({})), "{name}");
        }
    }

    #[test]
    fn the_party_preset_is_the_same_switches() {
        let preset = party(false);
        assert!(preset.search_online && preset.playback == PlaybackAccess::Queue);
        assert_eq!(preset.playlists_access().mode, Reach::None);
        assert!(!preset.shares_saved_library());
        assert_eq!(party(true).playlists_access().mode, Reach::All);
    }

    #[test]
    fn guest_release_windows_are_public_only_on_track_lists() {
        let dates = json!({"releaseFrom":"1990","releaseTo":"2024-01"});
        for name in [
            "list_tracks_page",
            "ui_list_tracks_page",
            "list_library_entity_tracks",
        ] {
            assert!(refuse_private_page_arguments(name, &dates).is_ok());
            assert!(refuse_private_page_arguments(name, &json!({"releaseFrom":false})).is_err());
            assert!(refuse_private_page_arguments(
                name,
                &json!({"releaseTo":"2001","addedFrom":"hidden"})
            )
            .is_err());
        }
        assert!(refuse_private_page_arguments("ui_list_library_entities", &dates).is_err());
    }

    #[test]
    fn selected_guest_can_only_page_tracks_in_shared_collections() {
        let p = GuestPermissions {
            library: PlaylistAccess {
                mode: Reach::Selected,
                playlists: vec!["p1".into()],
            },
            ..GuestPermissions::default()
        };
        assert!(ok(&p, "list_collections", json!({})));
        assert!(ok(
            &p,
            "list_tracks_page",
            json!({"view":"collections","collectionId":"p1"})
        ));
        assert!(!ok(
            &p,
            "list_tracks_page",
            json!({"view":"collections","collectionId":"p2"})
        ));
        assert!(!ok(
            &p,
            "list_tracks_page",
            json!({"view":"library","collectionId":"p1"})
        ));
        assert!(!ok(
            &p,
            "list_tracks_page",
            json!({"view":"collections","collectionId":"p1","hasNote":true})
        ));
    }

    #[test]
    fn beats_is_its_own_switch_on_for_new_guests_and_off_for_older_records() {
        let older: GuestPermissions =
            serde_json::from_value(json!({"searchOnline": true, "browserPlaylists": true}))
                .unwrap();
        for perms in [GuestPermissions::default(), party(true), older] {
            assert!(!perms.beats);
            assert!(!ok(&perms, "get_stream_beats", json!({})));
        }
        assert!(ok(
            &GuestPermissions::new_guest_default(),
            "get_stream_beats",
            json!({})
        ));
        let on: GuestPermissions = serde_json::from_value(json!({"beats": true})).unwrap();
        assert!(ok(&on, "get_stream_beats", json!({})));
        // It opens nothing else.
        for tool in [
            "get_beat_correction",
            "set_beat_correction",
            "detect_beat_again",
            "get_live_playback_estimates",
            "set_waveform_demand",
        ] {
            assert!(!ok(&on, tool, json!({})), "{tool}");
        }
    }

    #[test]
    fn permissions_round_trip_with_defaults_for_missing_fields() {
        let p: GuestPermissions = serde_json::from_value(json!({"searchOnline": true})).unwrap();
        assert!(
            p.search_online
                && p.library.mode == Reach::None
                && p.playback == PlaybackAccess::None
                && !p.can_start_party
        );
        let back: GuestPermissions =
            serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }
    fn junco() -> GuestPermissions {
        serde_json::from_value(json!({
            "libraryAccess": {"jellyfin": true, "savedLibrary": false, "playlists": {"mode": "none"}},
            "playback": "none",
            "searchOnline": true,
            "saveToDevice": true,
            "browserPlaylists": true,
            "downloadOnServer": false
        }))
        .unwrap()
    }

    #[test]
    fn junco_guest_allow_deny_matrix() {
        use super::catalog_fixtures::{public_artist, public_release};
        let p = junco();
        let named = json!({"track": {"title": "T", "artist": "A"}});
        let lyrics =
            json!({"visibleTrack": {"trackName": "T", "artistName": "A", "durationSeconds": 1}});
        for (name, args) in [
            ("get_release_tracks", json!({"release":public_release()})),
            ("get_artist_profile", json!({"artist":public_artist()})),
            ("search_albums", json!({"query":"Fixture album"})),
            ("get_capabilities", json!({})),
            ("get_track", json!({"trackId": "youtube:abcdefghijk"})),
            ("get_lyrics", lyrics.clone()),
            (
                "select_lyric_candidate",
                json!({"visibleTrack":lyrics["visibleTrack"],"scopeId":"guest","candidateId":"42"}),
            ),
            ("resolve_track_album", named.clone()),
            ("get_cached_track_album", named.clone()),
            ("browse_jellyfin", json!({})),
        ] {
            assert!(ok(&p, name, args), "{name} should be allowed");
        }
        for (name, args) in [
            ("get_waveform_analysis", json!({"assetId":"private"})),
            ("get_remote_track", json!({})),
            ("get_remote_artist", json!({"artistId": "r"})),
            ("preview_artist_links", json!({})),
            ("get_artist_profile", json!({})),
            (
                "get_release_tracks",
                json!({"release":public_release()["release"]}),
            ),
            ("get_lyrics", json!({})),
            (
                "select_lyric_candidate",
                json!({"visibleTrack":lyrics["visibleTrack"],"scopeId":"guest","candidateId":"paste","text":"Example"}),
            ),
            (
                "select_lyric_candidate",
                json!({"scopeId": "s", "candidateId": "1"}),
            ),
            (
                "get_lyrics",
                json!({"visibleTrack": {"trackId": "local:1"}}),
            ),
            ("resolve_track_album", json!({"trackId": "local:1"})),
            ("get_playlist", json!({"playlistId": "p"})),
            ("get_app_status", json!({})),
            ("get_playback_snapshot", json!({})),
            ("list_download_operations", json!({})),
            ("get_download_operation", json!({})),
            ("download_server_status", json!({})),
            ("download_on_server", json!({})),
            ("list_radio_stations", json!({})),
            ("list_favorite_track_ids", json!({})),
            ("browse_subsonic", json!({})),
            ("queue_tracks", json!({})),
        ] {
            assert!(
                !ok(&p, name, args.clone()),
                "{name} {args} should be denied"
            );
        }
        // Errors never carry the raw tool name to the UI.
        let error = gate(&p, spec("get_app_status"), &json!({})).unwrap_err();
        assert!(
            !error.message.contains("get_app_status"),
            "{}",
            error.message
        );
    }

    #[test]
    fn radio_lyrics_require_search_online() {
        let args = json!({
            "visibleTrack": {"trackName": "T", "artistName": "A", "radio": true},
            "candidateId": "42"
        });
        let allowed = junco();
        let mut denied = allowed.clone();
        denied.search_online = false;
        for (name, key) in NAMED_TRACK_TOOLS {
            if *key == "visibleTrack" {
                assert!(ok(&allowed, name, args.clone()), "{name}");
                assert!(!ok(&denied, name, args.clone()), "{name}");
            }
        }
    }

    #[test]
    fn a_song_without_an_artist_is_refused_with_the_reason() {
        let p = junco();
        for artist in [json!(null), json!(""), json!("  ")] {
            for (name, args, what) in [
                (
                    "resolve_track_album",
                    json!({"trackId": "local:1", "track": {"title": "T", "artist": artist}}),
                    "album",
                ),
                (
                    "get_lyrics",
                    json!({"visibleTrack": {"trackName": "T", "artistName": artist, "trackId": "local:1"}}),
                    "lyrics",
                ),
            ] {
                let error = gate(&p, spec(name), &args).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidArgument);
                assert_eq!(
                    error.message,
                    format!("This song has no artist, so its {what} can't be looked up.")
                );
                // Without the switch the answer stays the plain refusal.
                let mut off = p.clone();
                off.search_online = false;
                let error = gate(&off, spec(name), &args).unwrap_err();
                assert_eq!(error.code, ErrorCode::TokenScopeDenied);
            }
        }
        // An id alone names no song: nothing about it is confirmed.
        let error = gate(
            &p,
            spec("resolve_track_album"),
            &json!({"trackId": "local:1", "track": {}}),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::TokenScopeDenied);
    }

    #[test]
    fn server_download_queue_is_never_readable_by_a_guest() {
        let mut p = junco();
        p.download_on_server = true;
        assert!(ok(&p, "download_on_server", json!({})));
        for name in GUEST_DOWNLOAD_QUEUE_READS {
            assert!(!ok(&p, name, json!({"operationId": "x"})), "{name}");
        }
    }

    #[test]
    fn shared_library_reads_follow_the_shared_scopes() {
        let mut p = GuestPermissions::default();
        p.library_access = Some(GuestLibraryAccess::default());
        assert!(!ok(&p, "resolve_youtube_link", json!({"trackId": "x"})));
        assert!(!ok(&p, "get_track", json!({"trackId": "x"})));
        assert!(!ok(&p, "get_playlist", json!({"playlistId": "a"})));
        p.library_access = Some(GuestLibraryAccess {
            playlists: PlaylistAccess {
                mode: Reach::Selected,
                playlists: vec!["a".into()],
            },
            ..Default::default()
        });
        assert!(ok(&p, "resolve_youtube_link", json!({"trackId": "x"})));
        assert!(ok(&p, "get_track", json!({"trackId": "x"})));
        assert!(ok(&p, "get_tracks", json!({"ids": ["x"]})));
        assert!(ok(&p, "get_playlist", json!({"playlistId": "a"})));
        assert!(!ok(&p, "get_playlist", json!({"playlistId": "b"})));
        assert!(ok(
            &p,
            "get_playlist_artwork",
            json!({"collectionIds": ["a"]})
        ));
        assert!(!ok(
            &p,
            "get_playlist_artwork",
            json!({"collectionIds": ["a", "b"]})
        ));
        assert!(!ok(&p, "search_library", json!({"query": "x"})));
    }

    #[test]
    fn a_spotify_song_plays_only_with_search_online_and_the_hosts_spotify_grant() {
        let mut p = GuestPermissions::default();
        let song = format!("spotify:{}", "a1".repeat(11));
        for (search_online, spotify, allowed) in [
            (true, SpotifyAccess::Off, false),
            (true, SpotifyAccess::Matching, false),
            (false, SpotifyAccess::Playlists, false),
            (true, SpotifyAccess::Search, true),
            (true, SpotifyAccess::Playlists, true),
        ] {
            (p.search_online, p.spotify) = (search_online, spotify);
            assert_eq!(may_stream_spotify(&p, &song, false), allowed);
            assert!(!may_stream_spotify(&p, &song, true), "no save to device");
            // The same levels as the tool that looks a song up.
            let lookup = ok(&p, "get_remote_track", json!({"provider":"spotify"}));
            assert_eq!(lookup, spotify >= SpotifyAccess::Search);
            for other in [
                "spotify:short",
                "local:x",
                "spotify:../../aaaaaaaaaaaaaaaaaa",
            ] {
                assert!(!may_stream_spotify(&p, other, false));
            }
        }
        p.save_to_device = true;
        assert!(may_stream_spotify(&p, &song, true));
    }

    #[test]
    fn online_stream_ids_are_public_catalog_providers_only() {
        let p = junco();
        for id in ["youtube:abc", "bandcamp:1", "soundcloud:2", "monochrome:3"] {
            assert!(may_stream_online(&p, id, false), "{id}");
            assert!(may_stream_online(&p, id, true), "{id} save to device");
        }
        for id in [
            "local:1",
            "spotify:x",
            "soulseek:y",
            "jellyfin:z",
            "youtube:",
            "noprefix",
            "radio:s",
        ] {
            assert!(!may_stream_online(&p, id, false), "{id}");
        }
        let mut no_save = junco();
        no_save.save_to_device = false;
        assert!(!may_stream_online(&no_save, "youtube:abc", true));
        let mut off = junco();
        off.search_online = false;
        assert!(!may_stream_online(&off, "youtube:abc", false));
    }

    #[test]
    fn a_guest_looks_words_up_but_never_changes_the_dictionaries_or_translates() {
        let word = json!({"language":"fr","word":"amour"});
        for p in [GuestPermissions::default(), junco()] {
            assert!(ok(&p, "list_dictionaries", json!({})));
            assert!(ok(&p, "lookup_dictionary_word", word.clone()));
        }
        assert!(ok(&junco(), "lookup_word_online", word.clone()));
        let mut offline = junco();
        offline.search_online = false;
        assert!(!ok(&offline, "lookup_word_online", word.clone()));
        for name in [
            "download_dictionary",
            "remove_dictionary",
            "translate_lyrics_phrase",
            "explain_lyrics_word",
            "translate_lyrics",
        ] {
            assert!(!ok(&junco(), name, word.clone()), "{name}");
        }
        for name in [
            "list_dictionaries",
            "lookup_dictionary_word",
            "download_dictionary",
            "remove_dictionary",
            "translate_lyrics_phrase",
            "explain_lyrics_word",
            "lookup_word_online",
        ] {
            assert!(!crate::party::PARTY_GUEST_TOOLS.contains(&name), "{name}");
        }
    }

    #[test]
    fn a_guest_searches_stations_and_reaches_nothing_of_the_hosts() {
        let p = junco();
        assert!(ok(&p, "search_radio_stations", json!({"query": "jazz"})));
        assert!(ok(
            &p,
            "search_radio_stations",
            json!({"query":"","browse":true})
        ));
        for tool in [
            "list_radio_stations",
            "add_radio_station",
            "add_custom_radio_station",
            "edit_radio_station_url",
            "remove_radio_station",
            "rename_radio_station",
            "poll_radio_station",
            "identify_radio_station",
            "resolve_radio_station_artwork",
            "resolve_radio_station_artwork_large",
            "get_radio_history_setting",
            "get_radio_playlist_option",
            "list_radio_playlist_targets",
            "set_radio_playlist_option",
            "get_radio_song_track",
            "search_playback_history",
            "record_playback",
        ] {
            assert!(!ok(&p, tool, json!({"stationId": "main"})), "{tool}");
        }
        let id = "radio:rb:960e57c5-0601-11e8-ae97-52543be04c81";
        assert!(may_stream_station(&p, id, false));
        for name in ["get_station_details", "resolve_radio_station_artwork"] {
            assert!(ok(&p, name, json!({"stationId":&id[6..]})));
            assert!(!crate::party::PARTY_GUEST_TOOLS.contains(&name));
        }
        let mut old: GuestPermissions = serde_json::from_value(json!({})).unwrap();
        assert!(!ok(&old, "list_radio_stations", json!({})));
        old.radio_stations = RadioAccess {
            mode: Reach::Selected,
            stations: vec!["main".into()],
        };
        assert!(ok(&old, "list_radio_stations", json!({})));
        assert!(may_stream_station(&old, "radio:shared:main", false));
        assert!(!may_stream_station(&old, "radio:shared:main", true));
        assert!(!may_stream_station(&old, "radio:shared:rock", false));
        old.radio_stations.mode = Reach::None;
        assert!(!may_stream_station(&old, "radio:shared:main", false));
        assert!(!may_stream_station(&p, id, true), "a station is not saved");
        for id in [
            "radio:main",
            "radio:custom:960e57c5-0601-11e8-ae97-52543be04c81",
            "radio:rb:unknown",
            "radio:http://192.168.0.1/",
            "rb:960e57c5-0601-11e8-ae97-52543be04c81",
        ] {
            assert!(!may_stream_station(&p, id, false), "{id}");
        }
        let mut off = junco();
        off.search_online = false;
        assert!(!may_stream_station(&off, id, false));
        assert!(!ok(&off, "search_radio_stations", json!({"query": "jazz"})));
        assert!(!ok(
            &off,
            "search_radio_stations",
            json!({"query":"","browse":true})
        ));
    }

    #[test]
    fn album_page_catalog_ids_are_online_only_for_public_catalog_sources() {
        let p = junco();
        for id in [
            "catalog:monochrome:323456789012345678",
            "catalog:musicbrainz:4f7f6950-29cc-448d-a25b-445e383612f1:1:A1:1:d0b8d1b1-05c3-4422-ae75-a5aae859d8dd",
            "catalog:musicbrainz:0123456789abcdef",
            "catalog:discogs:249504:1:2:1:77",
        ] {
            assert!(may_stream_online(&p, id, false), "{id}");
            assert!(may_stream_online(&p, id, true), "{id} save to device");
        }
        for id in [
            "catalog:",
            "catalog:monochrome",
            "catalog:monochrome:",
            "catalog:spotify:x",
            "catalog:youtube:x",
            "catalog:local:1",
            "catalog:recording-1",
            "catalog:lyrics:uuid",
            "catalog:monochrome:1\n",
            "lastfm:artist:title",
        ] {
            assert!(!may_stream_online(&p, id, false), "{id:?}");
        }
        let mut off = junco();
        off.search_online = false;
        assert!(!may_stream_online(&off, "catalog:monochrome:1", false));
    }

    #[test]
    fn named_track_arguments_never_carry_a_host_id() {
        let args = json!({"trackId": "local:1", "track": {"title": "T", "artist": "A", "trackId": "local:1"}});
        let clean = sanitize_named_track_args("resolve_track_album", &args);
        assert!(clean.get("trackId").is_none());
        assert!(clean["track"].get("trackId").is_none());
        let lyrics = json!({"visibleTrack": {"trackName": "T", "artistName": "A", "trackId": "x", "localPath": "/p", "detection": {}}});
        let clean = sanitize_named_track_args("get_lyrics", &lyrics);
        for key in ["trackId", "localPath", "detection"] {
            assert!(clean["visibleTrack"].get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn guest_events_are_filtered_by_permission() {
        let none = GuestPermissions::default();
        for name in [
            "native-playback-state",
            "library-changed",
            "download-operation",
            "settings-changed",
            "party-state",
        ] {
            assert!(!guest_may_see_event(Some(&none), false, name), "{name}");
        }
        assert!(!guest_may_see_event(None, false, "library-changed"));
        let mut p = GuestPermissions::default();
        p.playback = PlaybackAccess::Queue;
        assert!(guest_may_see_event(
            Some(&p),
            false,
            "native-playback-state"
        ));
        assert!(!guest_may_see_event(Some(&p), false, "download-progress"));
        p.library_access = Some(GuestLibraryAccess {
            saved_library: true,
            ..Default::default()
        });
        assert!(guest_may_see_event(Some(&p), false, "library-changed"));
        assert!(guest_may_see_event(None, true, "party-state-changed"));
        assert!(!guest_may_see_event(None, true, "native-playback-state"));
    }
}
