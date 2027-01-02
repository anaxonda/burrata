//! Party mode (item 73c): a host shares a link; anyone who opens it joins as a
//! party guest without an account, searches, sees the queue and adds to it,
//! within limits the host sets. Everything is enforced here, never in the
//! client.
//!
//! - A party guest is an ordinary browser guest (read tier, `guest-party-<id>`
//!   token name) that may also call `party_add_to_queue` and
//!   `party_vote_skip`. Ordinary guests cannot (see `remote::check_device`).
//! - Host tools (`party_start`, `party_end`, `get_party`, `set_party_settings`,
//!   `party_block_guest`, `party_remove_queue_item`) are control-scope tools,
//!   so they belong to owner sessions and local automation.
//! - Settings persist in the store (`party.settings.v1`). The active party
//!   uses a private, authenticated checkpoint alongside the engine queue.
//! - Attribution is kept per queue occurrence id and returned with the queue
//!   by `get_party`, `get_party_state` and the playback state tools.
use crate::guest_access::{GuestLibraryAccess, PlaylistAccess, Reach};
use crate::{
    embedded::qr_svg,
    tokens::{Device, TokenStore, PARTY_GUEST_PREFIX},
    web::{Role, Web},
};
use burrata_core::models::Track;
use burrata_service::{CommandError, ErrorCode, ServiceCtx};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod output;
mod recovery;
mod roles;
pub const SETTINGS_KEY: &str = "party.settings.v1";
/// How long a party link stays valid (the host can refresh it with `get_party`).
pub const LINK_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const PROVENANCE: &str = "party.guestOccurrences.v1";
const MAX_GUESTS: usize = 100;
const MAX_NAME_CHARS: usize = 24;
/// A guest counts as connected while it has called the server this recently.
pub const CONNECTED_WINDOW: Duration = Duration::from_secs(90);
const RECENT_ADDS: usize = 30;
const QUEUE_PAGE: usize = 30;

/// The party tools only a party guest may call.
pub const GUEST_TOOLS: &[&str] = &[
    "party_add_to_queue",
    "party_vote_skip",
    "party_set_paused",
    "party_control",
    "party_rename_self",
];
/// Every party tool the daemon handles.
pub const TOOLS: &[&str] = &[
    "party_start",
    "party_end",
    "get_party",
    "set_party_settings",
    "party_block_guest",
    "party_remove_queue_item",
    "party_add_to_queue",
    "party_vote_skip",
    "party_set_paused",
    "party_control",
    "party_rename_self",
    "get_party_state",
];

tokio::task_local! {
    /// The network device behind the current call; set by the remote gate so
    /// the party tools know who is asking. Absent for local callers.
    pub static CALLER: Device;
}

/// Carries the calling device into service handlers, which run on the blocking pool.
pub static CALLER_CONTEXT: burrata_service::handlers::TaskContext =
    burrata_service::handlers::TaskContext {
        capture: || {
            CALLER
                .try_with(|d| Box::new(d.clone()) as Box<dyn std::any::Any + Send>)
                .ok()
        },
        wrap: |value, work| match value.downcast::<Device>() {
            Ok(device) => Box::pin(CALLER.scope(*device, work)),
            Err(_) => work,
        },
    };

pub fn is_guest_tool(name: &str) -> bool {
    GUEST_TOOLS.contains(&name)
}

/// Core party calls. The party policy test pins these together with the
/// public page and shared library lists. New calls are denied by default.
pub const PARTY_GUEST_TOOLS: &[&str] = &[
    "get_lyrics",
    "search_lyric_candidates",
    "select_lyric_candidate",
    "catalog_artist_suggestions",
    "get_capabilities",
    "get_party_state",
    "get_playback_snapshot",
    "party_add_to_queue",
    "party_control",
    "party_rename_self",
    "party_set_paused",
    "party_vote_skip",
    "playback_state",
    "search_source",
    "search_tracks",
];

pub(crate) const PARTY_PAGES: &[&str] = &[
    "search_albums",
    "search_artists",
    "get_artist_profile",
    "get_artist_releases",
    "get_artist_tracks",
    "get_artist_artwork",
    "get_artist_collaborations",
    "get_release_tracks",
    "get_release_editions",
    "lookup_recording_artwork",
    "resolve_track_album",
    "get_cached_track_album",
    "catalog_artist_crosswalk",
    "catalog_search_identity_links",
    "catalog_search_release_links",
    "resolve_bandcamp_artist_alias",
    "resolve_classical_work_composer",
    "resolve_youtube_display_artist",
    "get_artist_discography",
    "get_artist_top_tracks",
];
pub(crate) const PARTY_LYRICS: &[&str] = &[
    "get_lyrics",
    "search_lyric_candidates",
    "select_lyric_candidate",
];

pub(crate) fn scoped_read(name: &str) -> bool {
    PARTY_LIBRARY_TOOLS.contains(&name)
        || PARTY_PAGES.contains(&name)
        || PARTY_LYRICS.contains(&name)
        || matches!(name, "search_tracks" | "get_stream_beats")
}

/// Sources a party guest may search through `search_source`: public online
/// catalogs only. Signed-in sources (Spotify) and Soulseek (peer downloads)
/// stay the host's; `library` is allowed only while the host shares it.
pub const GUEST_SEARCH_SOURCES: &[&str] = &[
    "musicbrainz",
    "deezer",
    "itunes",
    "discogs",
    "youtube",
    "youtube-music",
    "soundcloud",
    "bandcamp",
    "monochrome",
];

pub(crate) fn guest_suggestion_provider(provider: &str) -> bool {
    GUEST_SEARCH_SOURCES.contains(&provider)
        && burrata_service::catalog_artist_navigation::public_suggestion_provider(provider)
}

/// The argument rules for a party guest's `search_source`: explicit,
/// allowed sources only, and no Soulseek session polling by `searchId`.
pub fn check_guest_search_source(
    settings: &PartySettings,
    arguments: &Value,
) -> Result<(), CommandError> {
    let denied = |message: &str| Err(CommandError::new(ErrorCode::TokenScopeDenied, message));
    if arguments.get("searchId").is_some_and(|v| !v.is_null()) {
        return denied("Party guests cannot poll a running search");
    }
    let Some(ids) = arguments.get("sourceIds").and_then(Value::as_array) else {
        return denied("Party guests must name the sources to search");
    };
    for id in ids {
        match id.as_str() {
            Some("library") if library_shared(settings) => {}
            Some("library") => return denied(
                "The host has not shared their library with party guests; search online instead",
            ),
            Some(other) if GUEST_SEARCH_SOURCES.contains(&other) => {}
            _ => return denied("Party guests cannot search that source"),
        }
    }
    Ok(())
}

/// The argument rules for any guest's `search_tracks`: named, public catalogs only.
pub fn check_guest_track_search(arguments: &Value) -> Result<(), CommandError> {
    let public = arguments
        .get("providers")
        .and_then(Value::as_array)
        .is_some_and(|ids| {
            !ids.is_empty()
                && ids.iter().all(|id| {
                    id.as_str().is_some_and(|id| {
                        matches!(id, "beatport" | "traxsource")
                            || GUEST_SEARCH_SOURCES.contains(&id)
                    })
                })
        });
    if public {
        Ok(())
    } else {
        Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "Guests must name public sources to search",
        ))
    }
}

/// Whether a party guest may call `spec` at all (before the sharing check of
/// [`check_library_access`]).
pub fn party_guest_allows(spec: &burrata_service::CommandSpec) -> bool {
    PARTY_GUEST_TOOLS.contains(&spec.name.as_str())
        || PARTY_PAGES.contains(&spec.name.as_str())
        || (PARTY_LIBRARY_TOOLS.contains(&spec.name.as_str()) && crate::remote::guest_allows(spec))
}

/// Read tools that expose the host's own library (tracks, albums, artists in
/// it, playlists, favourites). A party guest may call them only while the host
/// shares the library (`shareLibrary`); by default guests search online only.
pub const LIBRARY_READ_TOOLS: &[&str] = &[
    "count_assets",
    "get_asset_by_id",
    "get_library_entity",
    "get_playlist",
    "get_playlist_artwork",
    "get_playlist_enrichment_status",
    "get_playlist_hierarchy",
    "get_playlist_preferences",
    "get_track",
    "get_track_library_summary",
    "get_tracks",
    "library_stats",
    "list_assets",
    "list_assets_by_ids",
    "list_collections",
    "list_deleted_collections",
    "list_favorite_track_ids",
    "list_library_albums_for_track",
    "list_library_entities",
    "list_library_entity_tracks",
    "list_playlists",
    "list_tracks",
    "list_tracks_page",
    "query_tracks",
    "resolve_youtube_link",
    "search_library",
    "ui_list_library_entities",
    "ui_list_tracks_page",
];

/// The library reads a party guest may make while the host shares something. Each one runs as a
/// listening guest's would, under [`crate::guest_access::GuestPermissions::party_preset`]; the rest
/// of [`LIBRARY_READ_TOOLS`] (counts, stats, history, deleted and file views) is never a party's.
pub const PARTY_LIBRARY_TOOLS: &[&str] = &[
    "get_library_entity",
    "get_playlist",
    "get_playlist_artwork",
    "get_track",
    "get_tracks",
    "list_collections",
    "list_library_entity_tracks",
    "list_playlists",
    "list_tracks_page",
    "ui_list_library_entities",
    "ui_list_tracks_page",
];

/// Whether `tool` reads the host's library (see [`LIBRARY_READ_TOOLS`]).
pub fn is_library_read_tool(name: &str) -> bool {
    LIBRARY_READ_TOOLS.contains(&name)
}

/// The server-side library restriction: a party guest is refused a library
/// read tool unless the host shares the library. Other callers are unaffected.
/// Whether the party shares any of the host's library.
pub fn library_shared(settings: &PartySettings) -> bool {
    let access = &settings.library_access;
    access.saved_library
        || match access.playlists.mode {
            Reach::None => false,
            Reach::Selected => !access.playlists.playlists.is_empty(),
            Reach::All => true,
        }
}

/// The playlists a party shares: the one place that decides it. "All" is every ordinary
/// playlist, never a deleted, system, history or browser-imported one.
pub fn party_shared_playlists(store: &Store, settings: &PartySettings) -> Vec<String> {
    let playlists = &settings.library_access.playlists;
    let chosen = match playlists.mode {
        Reach::None => return Vec::new(),
        Reach::Selected => Some(playlists.playlists.as_slice()),
        Reach::All => None,
    };
    crate::off_worker(|| store.shared_playlist_ids(chosen)).unwrap_or_default()
}

/// Whether the party shares this exact listing: saved music, or in a shared playlist.
pub fn party_shares(ctx: &ServiceCtx, settings: &PartySettings, id: &str) -> bool {
    let access = &settings.library_access;
    let chosen = match access.playlists.mode {
        Reach::Selected => Some(access.playlists.playlists.as_slice()),
        _ => None,
    };
    crate::off_worker(|| {
        (access.saved_library && matches!(ctx.store.get_library_track(id), Ok(Some(_))))
            || (access.playlists.mode != Reach::None
                && ctx
                    .store
                    .track_in_shared_playlists(id, chosen)
                    .unwrap_or(false))
    })
}

/// What the party shares, counted, for the texts both screens show.
fn sharing(ctx: &ServiceCtx, settings: &PartySettings) -> Value {
    let playlists = match settings.library_access.playlists.mode {
        Reach::All => json!("all"),
        _ => json!(party_shared_playlists(&ctx.store, settings).len()),
    };
    json!({"savedMusic": settings.library_access.saved_library, "playlists": playlists})
}

/// The settings as the host's screens read them.
fn settings_view(ctx: &ServiceCtx, settings: &PartySettings) -> Value {
    let mut view = json!(settings);
    view["shareLibrary"] = json!(library_shared(settings));
    view["sharing"] = sharing(ctx, settings);
    view
}

/// The stored or older `shareLibrary` switch: saved music, and playlists still to be chosen.
/// It never means every playlist.
fn old_share_library(on: bool) -> GuestLibraryAccess {
    GuestLibraryAccess {
        saved_library: on,
        playlists: PlaylistAccess {
            mode: if on { Reach::Selected } else { Reach::None },
            playlists: Vec::new(),
        },
        ..Default::default()
    }
}

pub fn check_library_access(
    settings: &PartySettings,
    is_party_guest: bool,
    tool: &str,
) -> Result<(), CommandError> {
    if is_party_guest && !library_shared(settings) && is_library_read_tool(tool) {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "The host has not shared their library with party guests; search online instead",
        ));
    }
    Ok(())
}

/// Whether a party guest may stream (or get a signed link for) `track_id`: a
/// track in the party queue, or any track while the host shares the library.
/// Everything else in the host's library stays unreachable by id.
pub fn guest_may_stream(ctx: &ServiceCtx, track_id: &str) -> bool {
    ctx.playback
        .as_ref()
        .is_some_and(|playback| playback.queue_contains_track(track_id))
        || party_shares(ctx, &current_settings(ctx), track_id)
}

/// The party settings as the gate needs them (the stored ones, else defaults).
pub fn current_settings(ctx: &ServiceCtx) -> PartySettings {
    load_settings(ctx).unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkipMode {
    Off,
    Vote,
    Direct,
}

/// Who may pause and resume playback during a party.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PauseControl {
    /// Only the host (default).
    #[default]
    Host,
    /// Any guest in the party, rate-limited and logged.
    Everyone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Takeover {
    #[default]
    Ask,
    Immediate,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostLeaves {
    #[default]
    Longest,
    Anyone,
    End,
}

/// Where the queue starts when a party opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartWith {
    /// Keep what is queued now; guests see those tracks as added by the host.
    CurrentQueue,
    /// Clear the queue first.
    Empty,
}

impl StartWith {
    fn parse(value: &Value) -> Result<Self, CommandError> {
        match value.as_str() {
            Some("currentQueue") => Ok(Self::CurrentQueue),
            Some("empty") => Ok(Self::Empty),
            _ => Err(CommandError::invalid_argument(
                "startWith must be currentQueue or empty",
            )),
        }
    }
}

/// A guest may pause or resume this often.
const PAUSE_INTERVAL: Duration = Duration::from_secs(3);
/// What guests see as the adder of a track the host queued.
pub const HOST_ADDER: &str = "Host";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PartySettings {
    pub ai_matching: bool,
    pub beats: bool,
    pub catalog_pages: bool,
    pub lyrics: bool,
    /// Guests may put a track at the top of Next up.
    pub allow_play_next: bool,
    pub skip_mode: SkipMode,
    pub single_guest_skip: bool,
    /// Votes needed; `None` is a majority of connected guests (at least 2).
    pub vote_threshold: Option<u32>,
    /// Pending (not yet played) tracks one guest may have in the queue.
    pub queue_limit: u32,
    /// Seconds a guest waits between additions (0 turns the limit off).
    pub rate_limit_seconds: u32,
    /// Refuse tracks the provider flags (or labels) explicit; best effort.
    pub explicit_filter: bool,
    /// Start playback when a guest adds to an empty queue, or to one that has played to its end.
    pub auto_start: bool,
    /// What of the host's library guests reach. Nothing by default: guests search online
    /// only, and the server refuses library reads from them.
    pub library_access: GuestLibraryAccess,
    /// Who may pause and resume: the host only, or every guest.
    pub pause_control: PauseControl,
    pub host_control: PauseControl,
    pub speaker_control: PauseControl,
    pub takeover: Takeover,
    pub host_leaves: HostLeaves,
    /// The name shown on the party screen and the guest page; empty means
    /// "<this machine>'s party".
    pub host_name: String,
}

impl Default for PartySettings {
    fn default() -> Self {
        Self {
            ai_matching: true,
            beats: false,
            catalog_pages: true,
            lyrics: true,
            allow_play_next: false,
            skip_mode: SkipMode::Vote,
            single_guest_skip: true,
            vote_threshold: None,
            queue_limit: 3,
            rate_limit_seconds: 20,
            explicit_filter: false,
            auto_start: true,
            library_access: GuestLibraryAccess::default(),
            pause_control: PauseControl::Host,
            host_control: PauseControl::Host,
            speaker_control: PauseControl::Host,
            takeover: Takeover::Ask,
            host_leaves: HostLeaves::Longest,
            host_name: String::new(),
        }
    }
}

impl PartySettings {
    /// Apply the keys present in `patch`; unknown keys and bad values are
    /// refused.
    pub fn apply(&mut self, patch: &Map<String, Value>) -> Result<(), CommandError> {
        for (key, value) in patch {
            match key.as_str() {
                "singleGuestSkip" => self.single_guest_skip = boolean(key, value)?,
                "lyrics" => self.lyrics = boolean(key, value)?,
                "catalogPages" => self.catalog_pages = boolean(key, value)?,
                "beats" => self.beats = boolean(key, value)?,
                "aiMatching" => self.ai_matching = boolean(key, value)?,
                "allowPlayNext" => self.allow_play_next = boolean(key, value)?,
                "explicitFilter" => self.explicit_filter = boolean(key, value)?,
                "autoStart" => self.auto_start = boolean(key, value)?,
                "shareLibrary" => self.library_access = old_share_library(boolean(key, value)?),
                "libraryAccess" => {
                    let mut access: GuestLibraryAccess = serde_json::from_value(value.clone())
                        .ok()
                        .filter(|access: &GuestLibraryAccess| {
                            let ids = &access.playlists.playlists;
                            value.is_object()
                                && ids.len() <= 2000
                                && ids.iter().all(|id| id.len() <= 300)
                        })
                        .ok_or_else(|| {
                            CommandError::invalid_argument("libraryAccess is not valid")
                        })?;
                    access.jellyfin = false;
                    access.subsonic = false;
                    self.library_access = access;
                }
                "hostControl" => {
                    self.host_control = serde_json::from_value(value.clone())
                        .map_err(|_| CommandError::invalid_argument("Invalid hostControl"))?
                }
                "speakerControl" => {
                    self.speaker_control = serde_json::from_value(value.clone())
                        .map_err(|_| CommandError::invalid_argument("Invalid speakerControl"))?
                }
                "takeover" => {
                    self.takeover = serde_json::from_value(value.clone())
                        .map_err(|_| CommandError::invalid_argument("Invalid takeover"))?
                }
                "hostLeaves" => {
                    self.host_leaves = serde_json::from_value(value.clone())
                        .map_err(|_| CommandError::invalid_argument("Invalid hostLeaves"))?
                }
                "pauseControl" => {
                    self.pause_control = match value.as_str() {
                        Some("host") => PauseControl::Host,
                        Some("everyone") => PauseControl::Everyone,
                        _ => {
                            return Err(CommandError::invalid_argument(
                                "pauseControl must be host or everyone",
                            ))
                        }
                    }
                }
                "hostName" => {
                    let name = value
                        .as_str()
                        .map(str::trim)
                        .filter(|name| {
                            name.chars().count() <= 40 && !name.contains(char::is_control)
                        })
                        .ok_or_else(|| {
                            CommandError::invalid_argument(
                                "hostName must be text of at most 40 characters",
                            )
                        })?;
                    self.host_name = name.to_owned();
                }
                "skipMode" => {
                    self.skip_mode = match value.as_str() {
                        Some("off") => SkipMode::Off,
                        Some("vote") => SkipMode::Vote,
                        Some("direct") => SkipMode::Direct,
                        _ => {
                            return Err(CommandError::invalid_argument(
                                "skipMode must be off, vote or direct",
                            ))
                        }
                    }
                }
                "voteThreshold" => {
                    self.vote_threshold = match value {
                        Value::Null => None,
                        other => Some(bounded(key, other, 1, 100)?),
                    }
                }
                "queueLimit" => self.queue_limit = bounded(key, value, 1, 50)?,
                "rateLimitSeconds" => self.rate_limit_seconds = bounded(key, value, 0, 3600)?,
                other => {
                    return Err(CommandError::invalid_argument(format!(
                        "unknown party setting {other:?}"
                    )))
                }
            }
        }
        Ok(())
    }

    /// The name to show: the host's own, else from the machine name.
    pub fn display_name(&self, device: &str) -> String {
        if self.host_name.is_empty() {
            format!("{device}'s party")
        } else {
            self.host_name.clone()
        }
    }

    /// What a guest may see of the settings.
    pub fn guest_view(&self, needed: usize, device: &str, sharing: Value) -> Value {
        json!({
            "beats":self.beats,
            "allowPlayNext": self.allow_play_next,
            "skipMode": self.skip_mode,
            "voteThreshold": needed,
            "queueLimit": self.queue_limit,
            "rateLimitSeconds": self.rate_limit_seconds,
            "explicitFilter": self.explicit_filter,
            "shareLibrary": library_shared(self),
            "sharing": sharing,
            "pauseControl": self.pause_control,
            "hostName": self.display_name(device),
        })
    }
}

fn boolean(key: &str, value: &Value) -> Result<bool, CommandError> {
    value
        .as_bool()
        .ok_or_else(|| CommandError::invalid_argument(format!("{key} must be a boolean")))
}

fn bounded(key: &str, value: &Value, min: u64, max: u64) -> Result<u32, CommandError> {
    value
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .map(|n| n as u32)
        .ok_or_else(|| {
            CommandError::invalid_argument(format!(
                "{key} must be a whole number from {min} to {max}"
            ))
        })
}

/// Votes needed to skip: the host's threshold, else a majority of the
/// connected guests. A sole guest can decide unless the owner opts out.
pub fn votes_needed(settings: &PartySettings, connected: usize) -> usize {
    if connected == 1 && settings.skip_mode == SkipMode::Vote {
        return if settings.single_guest_skip {
            1
        } else {
            settings.vote_threshold.unwrap_or(2).max(2) as usize
        };
    }
    match settings.vote_threshold {
        Some(threshold) => threshold as usize,
        None => (connected / 2 + 1).max(2),
    }
}

/// Record `voter`'s vote (once per guest) and count the votes of guests still
/// in the party. Returns (threshold reached, votes counted).
pub fn tally_vote(
    votes: &mut HashSet<String>,
    voter: &str,
    in_party: impl Fn(&str) -> bool,
    needed: usize,
) -> (bool, usize) {
    votes.insert(voter.to_owned());
    let counted = votes.iter().filter(|id| in_party(id)).count();
    (counted >= needed, counted)
}

/// Why an addition was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    QueueFull { limit: u32 },
    RateLimited { retry_after: u64 },
    PlayNextOff,
    Explicit,
}

impl Refusal {
    pub fn into_error(self) -> CommandError {
        match self {
            Refusal::QueueFull { limit } => CommandError::new(
                ErrorCode::RateLimited,
                format!("You already have {limit} of {limit} tracks queued. Wait for one to play."),
            ),
            Refusal::RateLimited { retry_after } => CommandError::new(
                ErrorCode::RateLimited,
                format!("You can add again in {retry_after} s"),
            ),
            Refusal::PlayNextOff => CommandError::new(
                ErrorCode::PermissionDenied,
                "The host has not allowed guests to play tracks next",
            ),
            Refusal::Explicit => CommandError::new(
                ErrorCode::PermissionDenied,
                "This party does not allow explicit tracks",
            ),
        }
    }
}

/// The limit checks of one addition, in the order a guest should hear them.
pub fn check_add(
    settings: &PartySettings,
    pending: usize,
    since_last_add: Option<Duration>,
    play_next: bool,
    explicit: bool,
) -> Result<(), Refusal> {
    if play_next && !settings.allow_play_next {
        return Err(Refusal::PlayNextOff);
    }
    if settings.explicit_filter && explicit {
        return Err(Refusal::Explicit);
    }
    if let Some(wait) = rate_wait(settings, since_last_add) {
        return Err(Refusal::RateLimited { retry_after: wait });
    }
    if pending >= settings.queue_limit as usize {
        return Err(Refusal::QueueFull {
            limit: settings.queue_limit,
        });
    }
    Ok(())
}

/// Whole seconds (rounded up) until the guest may add again.
pub fn rate_wait(settings: &PartySettings, since_last_add: Option<Duration>) -> Option<u64> {
    let limit = Duration::from_secs(u64::from(settings.rate_limit_seconds));
    let since = since_last_add?;
    (since < limit).then(|| (limit - since).as_millis().div_ceil(1000) as u64)
}

/// Best-effort explicit flag from provider data: a truthy `explicit`-style key
/// anywhere in the provenance, or "explicit" in the title/version.
pub fn is_explicit(track: &Track) -> bool {
    fn flagged(value: &Value, depth: u8) -> bool {
        if depth > 4 {
            return false;
        }
        match value {
            Value::Object(map) => map.iter().any(|(key, value)| {
                let key = key.to_ascii_lowercase();
                let named = matches!(
                    key.as_str(),
                    "explicit"
                        | "isexplicit"
                        | "is_explicit"
                        | "explicitcontent"
                        | "explicit_content"
                );
                (named
                    && (value == &Value::Bool(true)
                        || value
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case("explicit"))))
                    || flagged(value, depth + 1)
            }),
            Value::Array(items) => items.iter().any(|item| flagged(item, depth + 1)),
            _ => false,
        }
    }
    let labelled = |text: &str| {
        let text = text.to_ascii_lowercase();
        text.contains("explicit")
            && !text.contains("non-explicit")
            && !text.contains("not explicit")
    };
    flagged(&track.provenance, 0)
        || labelled(&track.title)
        || track.version.as_deref().is_some_and(labelled)
}

// Keep internal joiners for script shaping and emoji, but never use them
// to distinguish names in a host prompt.
fn name_key(name: &str) -> String {
    name.replace(['\u{200c}', '\u{200d}'], "").to_lowercase()
}

/// A display name: controls and invisible formatting dropped, spaces collapsed, at most
/// [`MAX_NAME_CHARS`] characters.
pub fn sanitize_name(raw: &str) -> Option<String> {
    static INVISIBLE: OnceLock<regex::Regex> = OnceLock::new();
    let invisible = INVISIBLE.get_or_init(|| {
        regex::Regex::new(r"[\p{Cf}\p{Default_Ignorable_Code_Point}&&[^\u{200C}\u{200D}]]").unwrap()
    });
    let cleaned: String = invisible
        .replace_all(raw, "")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned: String = cleaned.chars().take(MAX_NAME_CHARS).collect();
    let cleaned = cleaned
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200c}' | '\u{200d}'))
        .to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn sanitize_client(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|id| {
            (8..=64).contains(&id.len())
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(str::to_owned)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestRec {
    // Public results seen by this guest may differ from a host's edited listing.
    // Do not persist the guest's searches in the recovery checkpoint.
    #[serde(skip)]
    search_rows: VecDeque<Value>,
    name: String,
    client: Option<String>,
    #[serde(with = "recovery::age")]
    joined: Instant,
    joined_at: u64,
    #[serde(skip, default = "Instant::now")]
    last_seen: Instant,
    #[serde(with = "recovery::optional_age")]
    last_add: Option<Instant>,
    #[serde(with = "recovery::optional_age")]
    last_pause: Option<Instant>,
    adds: u32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    device_id: String,
    name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Added {
    seq: u64,
    name: String,
    title: String,
    at: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Active {
    id: String,
    starter: Option<String>,
    #[serde(skip)]
    transfer: Option<output::Transfer>,
    output: Option<output::Output>,
    #[serde(skip)]
    output_error: Option<String>,
    #[serde(skip)]
    request: Option<String>,
    #[serde(deserialize_with = "recovery::rules")]
    rules: PartySettings,
    revision: u64,
    host: Option<String>,
    speaker: Option<String>,
    started_at: u64,
    code: String,
    code_expires_at: u64,
    #[serde(skip)]
    qr_cache: Option<(String, String)>,
    guests: HashMap<String, GuestRec>,
    // Prior parties retain only occurrence provenance, never member identities.
    earlier: HashSet<String>,
    /// Queue occurrence id -> who added it.
    items: HashMap<String, Item>,
    /// Guest occurrences that began playing, including starts beyond the history cap.
    #[serde(default)]
    started_entries: HashSet<String>,
    /// The track a guest is adding now, with the entries queued before it: the
    /// new entry is a guest's before `items` has its id.
    #[serde(skip)]
    adding: Option<(String, HashSet<String>)>,
    votes: HashSet<String>,
    vote_entry: Option<String>,
    blocked_clients: HashSet<String>,
    blocked: u32,
    /// Guest who paused playback last, while it stays paused.
    paused_by: Option<String>,
    recent: VecDeque<Added>,
    seq: u64,
    /// Actual starts in playback order. Engine sessions are process-local.
    #[serde(deserialize_with = "recovery::history")]
    log: Vec<Logged>,
    #[serde(skip)]
    guest_history: Option<GuestHistory>,
    #[cfg(test)]
    #[serde(skip)]
    history_rows_projected: usize,
    #[serde(default)]
    grant_revision: u64,
    #[serde(skip)]
    reported_entry: Option<String>,
    #[serde(skip)]
    playing_session: Option<String>,
}

/// One remembered track: what it was and who added it (None: the host).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Logged {
    #[serde(default)]
    entry_id: String,
    track_id: String,
    title: String,
    artist: String,
    added_by: Option<String>,
}

impl Logged {
    fn view(&self) -> Value {
        json!({"id": self.track_id, "title": self.title, "artist": self.artist, "addedBy": self.added_by})
    }
}

const LOG_LIMIT: usize = 500;

struct GuestHistory {
    generation: Option<(i64, i64)>,
    entries: HashSet<String>,
    rows: Vec<Value>,
}

fn queue_song(track: &Track) -> bool {
    !matches!(
        track.provider.as_str(),
        "radio" | "internet-radio" | "radioparadise"
    ) && !track.id.starts_with("radio:")
}

impl Active {
    fn owns_unplayed(&self, actor: &str, entry: &str) -> bool {
        self.items
            .get(entry)
            .is_some_and(|item| item.device_id == actor)
            && !self.started_entries.contains(entry)
            // Older checkpoints only recorded starts in history.
            && !self.guest_history.as_ref().map_or_else(
                || self.log.iter().any(|row| row.entry_id == entry),
                |cache| cache.entries.contains(entry),
            )
    }

    fn played(&mut self, entry: &str, session: Option<String>, track: &Value) -> bool {
        let Some(id) = track["id"].as_str() else {
            return false;
        };
        // A native start can arrive before the add receipt establishes ownership.
        let started = self.guest_entry(entry, id)
            && !self.started_entries.contains(entry)
            && self.started_entries.insert(entry.to_owned());
        // The first report after restoring a checkpoint or changing speakers
        // continues the last entry. Only two distinct native sessions repeat it.
        let repeat =
            matches!((&self.playing_session, &session), (Some(old), Some(new)) if old != new);
        self.playing_session = session;
        if self.log.len() >= LOG_LIMIT
            || (!repeat && self.log.last().is_some_and(|last| last.entry_id == entry))
        {
            return started;
        }
        self.guest_history = None;
        self.log.push(Logged {
            entry_id: entry.to_owned(),
            track_id: id.to_owned(),
            title: track["title"].as_str().unwrap_or("Unknown").to_owned(),
            artist: track["artist"].as_str().unwrap_or_default().to_owned(),
            added_by: self
                .items
                .get(entry)
                .map(|item| item.name.clone())
                .or_else(|| self.earlier.contains(entry).then(|| "Guest".to_owned())),
        });
        true
    }

    fn observe_playing(&mut self, engine: &burrata_engine::playback::PlaybackService) -> bool {
        if self.output.is_some() {
            return false;
        }
        let Some((entry, session, track)) = engine.party_playing(self.playing_session.as_deref())
        else {
            return false;
        };
        self.played(
            &entry,
            Some(session),
            &json!({"id":track.id,"title":track.title,"artist":track.artist}),
        )
    }

    fn history(&self) -> Vec<Value> {
        self.log.iter().map(Logged::view).collect()
    }

    fn projected_history(&mut self, ctx: &ServiceCtx) -> &[Value] {
        let settings = &self.rules;
        // Playlist edits can withdraw access without changing the party settings.
        let generation = if !settings.library_access.saved_library
            && settings.library_access.playlists.mode != Reach::None
        {
            crate::off_worker(|| ctx.store.playlist_sync_generation()).ok()
        } else {
            Some((0, 0))
        };
        if self.adding.is_some()
            || generation.is_none()
            || self
                .guest_history
                .as_ref()
                .is_some_and(|cache| cache.generation != generation)
        {
            self.guest_history = None;
        }
        #[cfg(test)]
        if self.guest_history.is_none() {
            self.history_rows_projected += self.log.len();
        }
        let adding = self.adding.as_ref();
        let log = &self.log;
        &self
            .guest_history
            .get_or_insert_with(|| {
                let rows = log
                    .iter()
                    .map(|entry| {
                        let mut row = entry.view();
                        let id = &entry.track_id;
                        if !settings.library_access.saved_library
                            && (entry.added_by.is_some()
                                || adding.is_some_and(|(track, _)| track == id))
                            && !party_shares(ctx, settings, id)
                        {
                            let public = public_row(ctx, id);
                            row["title"] = public["title"].clone();
                            row["artist"] = public["artist"].clone();
                        }
                        row
                    })
                    .collect();
                GuestHistory {
                    generation,
                    entries: log.iter().map(|row| row.entry_id.clone()).collect(),
                    rows,
                }
            })
            .rows
    }

    fn connected_count(&self) -> usize {
        self.guests
            .values()
            .filter(|g| g.last_seen.elapsed() < CONNECTED_WINDOW)
            .count()
    }

    fn unique_name(&self, raw: &str, actor: Option<&str>) -> Result<String, CommandError> {
        if matches!(name_key(raw).as_str(), "host" | "server") {
            return Err(CommandError::invalid_argument(
                "Choose a different name. Host and Server are reserved.",
            ));
        }
        let mut name = raw.to_string();
        let mut n = 2;
        while self
            .guests
            .iter()
            .any(|(id, g)| Some(id.as_str()) != actor && name_key(&g.name) == name_key(&name))
            || self.items.values().any(|i| {
                Some(i.device_id.as_str()) != actor && name_key(&i.name) == name_key(&name)
            })
        {
            let suffix = format!(" ({n})");
            name = raw
                .chars()
                .take(MAX_NAME_CHARS - suffix.len())
                .collect::<String>()
                .trim_end()
                .to_owned()
                + &suffix;
            n += 1;
        }
        Ok(name)
    }

    fn roles(&self, actor: &str) -> Value {
        let label = |id: &Option<String>| {
            id.as_ref().map(|id| {
                if id == "server" {
                    "Server".to_owned()
                } else {
                    self.guests
                        .get(id)
                        .map(|g| g.name.clone())
                        .unwrap_or_default()
                }
            })
        };
        json!({"partyId":self.id,"revision":self.revision,
        "hostName":label(&self.host),"speakerName":label(&self.speaker),"requestedByYou":self.request.as_deref()==Some(actor),"actor":actor,
        "isHost": self.host.as_deref()==Some(actor),
        "isSpeaker":self.speaker.as_deref()==Some(actor),
        "outputError":self.output_error,"output":self.output_roles(actor),"request":self.request,"hostControl":self.rules.host_control,"speakerControl":self.rules.speaker_control,"takeover":self.rules.takeover,
        "host":self.host,"speaker":self.speaker})
    }

    fn check_revision(&self, args: &Value) -> Result<(), CommandError> {
        if args["partyId"].as_str() != Some(&self.id)
            || args["revision"].as_u64() != Some(self.revision)
        {
            return Err(err(ErrorCode::Busy, "Party changed. Refresh and try again"));
        }
        Ok(())
    }

    // A skip leaves the entry available to Previous. Even a removed entry
    // may return with the same ID through queue undo or snapshot restore.
    fn forget_removed_item(&mut self, ctx: &ServiceCtx, entry: &str) {
        if !ctx
            .playback
            .as_ref()
            .is_some_and(|p| p.can_replay_entry(entry))
        {
            self.items.remove(entry);
            self.started_entries.remove(entry);
        }
    }

    /// Whether a guest, not the host, queued this entry.
    fn guest_entry(&self, entry_id: &str, track_id: &str) -> bool {
        self.earlier.contains(entry_id)
            || self.items.contains_key(entry_id)
            || self
                .adding
                .as_ref()
                .is_some_and(|(id, before)| id == track_id && !before.contains(entry_id))
    }
}

/// "2026-12-13" for a unix time (UTC).
fn date_text(unix: u64) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

struct Bound {
    web: Arc<Web>,
    devices: Arc<TokenStore>,
}

#[derive(Default)]
pub struct Party {
    state: Mutex<Option<Active>>,
    retired: OnceLock<()>,
    grants_changed: tokio::sync::Notify,
    /// Serialises additions, votes and skips so limits cannot race.
    gate: tokio::sync::Mutex<()>,
    bound: OnceLock<Bound>,
    recovery: OnceLock<recovery::Journal>,
}

fn err(code: ErrorCode, message: impl Into<String>) -> CommandError {
    CommandError::new(code, message)
}

fn removed() -> CommandError {
    err(
        ErrorCode::PermissionDenied,
        "You were removed from this party",
    )
}

/// Stop the server's own playback and take every song out of its queue. The owner's temporary
/// station does not belong to the party: it stays, and plays on if it is playing.
async fn empty_queue(
    playback: &burrata_engine::playback::PlaybackService,
) -> Result<(), CommandError> {
    let songs = playback.party_queue_identity();
    if songs.is_empty() {
        return Ok(());
    }
    let (entries, index, _) = playback.queue_position();
    if songs
        .iter()
        .any(|(entry, _)| entries.get(index) == Some(entry))
    {
        playback
            .execute(json!({"action": "stop", "skipTemporary": true}))
            .await
            .map_err(CommandError::failed)?;
    }
    // One occurrence at a time: an idle queue only drops its current row.
    for _ in 0..songs.len() {
        let songs = playback.party_queue_identity();
        let (entries, index, _) = playback.queue_position();
        let song = |entry: &String| songs.iter().any(|(id, _)| id == entry);
        let Some((at, entry)) = entries
            .get(index)
            .filter(|entry| song(entry))
            .map(|entry| (index, entry))
            .or_else(|| entries.iter().enumerate().find(|(_, entry)| song(entry)))
        else {
            break;
        };
        let mut command = json!({"action": "remove_many", "indices": [at], "skipTemporary": true});
        if at == index {
            command["expectedEntryId"] = json!(entry);
        }
        playback
            .execute(command)
            .await
            .map_err(CommandError::failed)?;
    }
    Ok(())
}

fn no_party() -> CommandError {
    err(ErrorCode::NotFound, "There is no party right now")
}

fn engine(
    ctx: &ServiceCtx,
) -> Result<&Arc<burrata_engine::playback::PlaybackService>, CommandError> {
    ctx.playback.as_ref().ok_or_else(|| {
        err(
            ErrorCode::Unsupported,
            "Party mode needs the native playback engine",
        )
    })
}

/// This device's friendly name (the one Devices and Sharing shows), else the machine name.
fn device_label(ctx: &ServiceCtx) -> String {
    ctx.device_sync
        .as_ref()
        .map(|sync| sync.device_name())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(crate::playback::server_name)
}

fn load_settings(ctx: &ServiceCtx) -> Result<PartySettings, CommandError> {
    load_with_beats(ctx, false)
}

fn load_with_beats(ctx: &ServiceCtx, initial: bool) -> Result<PartySettings, CommandError> {
    load_party_settings(ctx, initial, false)
}

// Keep the effective grants at the original key for stream checks and recovery.
// An older record without separate defaults supplies both sets of values.
fn load_party_settings(
    ctx: &ServiceCtx,
    initial: bool,
    defaults: bool,
) -> Result<PartySettings, CommandError> {
    crate::off_worker(|| ctx.store.get_json_preference(SETTINGS_KEY))
        .map_err(CommandError::failed)?
        .map(|mut value: Value| {
            if defaults && value.get("defaults").is_some() {
                value = value["defaults"].take();
            }
            if value.get("beats").is_none() {
                value["beats"] = json!(initial);
            }
            let old = value["shareLibrary"].as_bool();
            if value.get("libraryAccess").is_none() && old == Some(true) {
                value["libraryAccess"] = json!(old_share_library(true));
            }
            serde_json::from_value(value)
        })
        .transpose()
        .map(|s| {
            s.unwrap_or_else(|| PartySettings {
                beats: initial,
                ..Default::default()
            })
        })
        .map_err(|error| CommandError::failed(error.to_string()))
}

fn save_settings(
    ctx: &ServiceCtx,
    settings: &PartySettings,
    defaults: &PartySettings,
) -> Result<(), CommandError> {
    let mut value = json!(settings);
    if settings != defaults {
        value["defaults"] = json!(defaults);
    }
    ctx.store
        .set_json_preference(SETTINGS_KEY, &value)
        .map_err(CommandError::failed)
}

fn object(arguments: &Value, allowed: &[&str]) -> Result<Map<String, Value>, CommandError> {
    let map = match arguments {
        Value::Null => Map::new(),
        Value::Object(map) => map.clone(),
        _ => {
            return Err(CommandError::invalid_argument(
                "arguments must be an object",
            ))
        }
    };
    if let Some(key) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(CommandError::invalid_argument(format!(
            "unknown argument {key:?}"
        )));
    }
    Ok(map)
}

const SETTING_KEYS: &[&str] = &[
    "aiMatching",
    "beats",
    "catalogPages",
    "lyrics",
    "allowPlayNext",
    "skipMode",
    "voteThreshold",
    "singleGuestSkip",
    "queueLimit",
    "rateLimitSeconds",
    "explicitFilter",
    "autoStart",
    "shareLibrary",
    "libraryAccess",
    "pauseControl",
    "hostControl",
    "speakerControl",
    "takeover",
    "hostLeaves",
    "hostName",
];

impl Party {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    #[cfg(test)]
    fn bind(&self, web: Arc<Web>, devices: Arc<TokenStore>) {
        assert!(self.bound.set(Bound { web, devices }).is_ok());
        self.revoke_orphans();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Active>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bound(&self) -> Result<&Bound, CommandError> {
        self.bound.get().ok_or_else(|| {
            err(
                ErrorCode::Unsupported,
                "Party mode needs the network server (turn on Share on network)",
            )
        })
    }

    pub fn is_active(&self) -> bool {
        let mut state = self.lock();
        self.expire_roles(&mut state);
        state.is_some()
    }

    pub fn guest_count(&self) -> usize {
        self.lock().as_mut().map_or(0, |active| {
            self.prune(active);
            active.connected_count()
        })
    }

    fn defaults(&self, ctx: &ServiceCtx) -> Result<PartySettings, CommandError> {
        let initial = self
            .bound()
            .ok()
            .and_then(|b| b.devices.guest_policy())
            .unwrap_or_else(crate::guest_access::GuestPermissions::new_guest_default)
            .beats;
        load_party_settings(ctx, initial, true)
    }
    fn update_rules(&self, active: &mut Active, settings: &PartySettings) {
        if active.rules != *settings {
            if active.rules.library_access != settings.library_access {
                active.grant_revision += 1;
                active.guest_history = None;
            }
            active.rules = settings.clone();
            self.grants_changed.notify_waiters();
        }
        active.request = None;
        active.revision += 1;
    }

    // Cover early returns (including batched tracks) as well as provider replies.
    pub(crate) async fn guard_read(
        &self,
        id: &str,
        read: impl std::future::Future<Output = Result<Value, CommandError>>,
    ) -> Result<Value, CommandError> {
        let devices = &self.bound()?.devices;
        let changed = self.grants_changed.notified();
        let denied = || err(ErrorCode::TokenScopeDenied, "Guest permissions changed");
        let before = self.read_rules(id).ok_or_else(removed)?;
        let reply = tokio::select! {
            biased;
            _ = devices.wait_revoked(id) => return Err(removed()),
            _ = changed => return Err(denied()),
            reply = read => reply,
        };
        if self.read_rules(id).as_ref() != Some(&before) || devices.lookup(id).is_none() {
            return Err(denied());
        }
        reply
    }

    pub(crate) fn read_rules(&self, id: &str) -> Option<PartySettings> {
        self.lock()
            .as_ref()
            .filter(|a| a.guests.contains_key(id))
            .map(|a| a.rules.clone())
    }

    pub(crate) fn remember_search(&self, actor: &str, page: &Value) {
        let mut state = self.lock();
        let Some(guest) = state.as_mut().and_then(|a| a.guests.get_mut(actor)) else {
            return;
        };
        for row in page["results"].as_array().into_iter().flatten() {
            let track = &row["track"];
            if !row["sourceId"]
                .as_str()
                .is_some_and(|s| GUEST_SEARCH_SOURCES.contains(&s))
                || !track["id"]
                    .as_str()
                    .and_then(|id| id.split_once(':'))
                    .is_some_and(|(provider, _)| GUEST_SEARCH_SOURCES.contains(&provider))
            {
                continue;
            }
            let listing = json!({"id":track["id"], "title":track["title"], "artist":track["artist"],
                "album":track["album"], "durationSeconds":track["durationSeconds"]});
            if listing.to_string().len() <= 4096 {
                guest.search_rows.push_front(listing);
                guest.search_rows.truncate(200);
            }
        }
    }

    pub(crate) fn lyric_listing(
        &self,
        ctx: &ServiceCtx,
        rules: &PartySettings,
        actor: &str,
        id: &str,
    ) -> Option<Value> {
        {
            let state = self.lock();
            let active = state.as_ref()?;
            let guest = active.guests.get(actor)?;
            let searched = guest.search_rows.iter().find(|row| row["id"] == id);
            let view = self.queue_view(ctx, active, false).ok().unwrap_or_default();
            let current = &view["nowPlaying"];
            if current["track"]["id"] == id {
                let mut listing = searched.unwrap_or(&current["track"]).clone();
                if !listing["durationSeconds"].as_f64().is_some_and(|d| d > 0.)
                    && current["duration"]
                        .as_f64()
                        .is_some_and(|d| (1.0..=3600.0).contains(&d))
                {
                    listing["durationSeconds"] = current["duration"].clone();
                }
                return Some(listing);
            }
            if let Some(row) = searched {
                return Some(row.clone());
            }
            if let Some(row) = view["queue"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["track"]["id"] == id)
            {
                return Some(row["track"].clone());
            }
        }
        let track = if party_shares(ctx, rules, id) {
            ctx.store.get_track(id)
        } else {
            ctx.store.public_catalog_track(id)
        }
        .ok()??;
        Some(compact_track(&json!(track)))
    }

    pub(crate) fn beats_allowed(&self, id: &str) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|a| a.rules.beats && a.guests.contains_key(id))
    }

    pub(crate) fn ai_allowed(&self, id: &str) -> bool {
        let mut state = self.lock();
        self.expire_roles(&mut state);
        state.as_ref().is_some_and(|a| {
            a.rules.ai_matching
                && a.guests.get(id).is_some_and(|g| {
                    if a.starter.as_deref() != Some(id) {
                        return g.last_seen.elapsed() < CONNECTED_WINDOW;
                    }
                    // Recovery can give the starter a party-only session. Their
                    // original listening grant still controls paid requests.
                    self.bound()
                        .ok()
                        .and_then(|b| b.devices.guest_permissions(id))
                        .is_some_and(|p| p.can_start_party && p.ai_matching)
                })
        })
    }

    pub fn guest_name(&self, device_id: &str) -> Option<String> {
        self.lock()
            .as_ref()
            .and_then(|a| a.guests.get(device_id))
            .map(|g| g.name.clone())
    }

    // Snapshot before redeeming the link. End revokes links before releasing
    // the state lock, so a redemption can never cross into a later generation.
    pub(crate) fn generation(&self) -> Option<String> {
        self.lock().as_ref().map(|active| active.id.clone())
    }

    pub(crate) fn touch(&self, id: &str) -> bool {
        let mut state = self.lock();
        self.expire_roles(&mut state);
        let Some(active) = state.as_mut() else {
            return false;
        };
        let Some(guest) = active.guests.get_mut(id) else {
            return false;
        };
        if guest.last_seen.elapsed() >= CONNECTED_WINDOW && active.starter.as_deref() != Some(id) {
            self.prune(active);
            return false;
        }
        guest.last_seen = Instant::now();
        crate::guest_activity::note();
        true
    }

    #[cfg(test)]
    fn join(
        &self,
        generation: Option<&str>,
        name: Option<&str>,
        client: Option<&str>,
    ) -> Result<((Device, String, u64), String), CommandError> {
        let code = self
            .lock()
            .as_ref()
            .map(|a| a.code.clone())
            .unwrap_or_default();
        self.join_redeemed(&code, generation, name, client)
    }

    // Validate and mint under the same lock as registration. A refused join
    // cannot leave a provisional token or evict another browser session.
    pub(crate) fn join_redeemed(
        &self,
        code: &str,
        generation: Option<&str>,
        name: Option<&str>,
        client: Option<&str>,
    ) -> Result<((Device, String, u64), String), CommandError> {
        let mut state = self.lock();
        let active = state
            .as_mut()
            .filter(|active| Some(active.id.as_str()) == generation && active.code == code)
            .ok_or_else(|| err(ErrorCode::NotFound, "The party has ended"))?;
        self.prune(active);
        if sanitize_client(client).is_some_and(|c| active.blocked_clients.contains(&c)) {
            return Err(removed());
        }
        if active.guests.len() >= MAX_GUESTS {
            return Err(err(ErrorCode::Busy, "This party is full"));
        }
        let name = name
            .and_then(sanitize_name)
            .unwrap_or_else(|| format!("Guest {}", active.guests.len() + 1));
        let name = active.unique_name(&name, None)?;
        let session = self
            .bound()?
            .web
            .mint_session(Role::Party, "")
            .map_err(CommandError::failed)?;
        active.guests.insert(
            session.0.id.clone(),
            GuestRec {
                search_rows: VecDeque::new(),
                name: name.clone(),
                client: sanitize_client(client),
                joined: Instant::now(),
                joined_at: now_unix(),
                last_seen: Instant::now(),
                last_add: None,
                last_pause: None,
                adds: 0,
            },
        );
        if let Err(error) = self.checkpoint(active) {
            active.guests.remove(&session.0.id);
            let _ = self.bound()?.devices.revoke_id(&session.0.id);
            return Err(error);
        }
        Ok((session, name))
    }

    // Keep attribution independent of membership. Revoked, expired and idle
    // sessions lose their slots and votes together.
    fn prune(&self, active: &mut Active) {
        let Some(bound) = self.bound.get() else {
            return;
        };
        let Ok(listed) = bound.devices.list() else {
            return;
        };
        let now = chrono::Utc::now();
        let live: HashSet<_> = listed
            .iter()
            .filter(|info| info.expires_at.is_none_or(|at| at > now))
            .map(|info| &info.id)
            .collect();
        let count = active.guests.len();
        let starter = active.starter.as_ref();
        active.guests.retain(|id, guest| {
            if starter == Some(id) {
                return live.contains(id)
                    && bound.devices.lookup(id).is_some()
                    && bound
                        .devices
                        .guest_permissions(id)
                        .is_some_and(|p| p.can_start_party);
            }
            if !live.contains(id) {
                return false;
            }
            if guest.last_seen.elapsed() >= CONNECTED_WINDOW {
                let _ = bound.devices.revoke(id);
                return false;
            }
            true
        });
        if let Some(id) = active
            .starter
            .as_ref()
            .filter(|id| !active.guests.contains_key(*id))
        {
            bound.devices.set_party_starter(id, false);
            bound.devices.end_party_streams(id);
            active.starter = None;
        }
        active.votes.retain(|id| {
            active
                .guests
                .get(id)
                .is_some_and(|g| g.last_seen.elapsed() < CONNECTED_WINDOW)
        });
        if count != active.guests.len() {
            let _ = self.checkpoint(active);
        }
    }

    /// Fresh link details for the active party (re-issues an expired code).
    fn link(&self, web: &Web, active: &mut Active) -> Result<Value, CommandError> {
        let now = now_unix();
        if active.code_expires_at <= now {
            let (code, ttl) = web.invites.issue(Role::Party, LINK_TTL, true);
            active.code = code;
            active.code_expires_at = now + ttl.as_secs();
            // Refreshing an expired link can also happen while rendering
            // the response to an already committed change.
            let _ = self.checkpoint(active);
        }
        let (base, pending, plain) = web.party_endpoint();
        let link = base
            .as_ref()
            .map(|base| format!("{base}/#party={}", active.code));
        if let Some(url) = &link {
            if active
                .qr_cache
                .as_ref()
                .is_none_or(|(cached_url, _)| cached_url != url)
            {
                active.qr_cache = Some((url.clone(), qr_svg(url).map_err(CommandError::failed)?));
            }
        } else {
            active.qr_cache = None;
        }
        let qr = active.qr_cache.as_ref().map(|(_, svg)| svg);
        Ok(json!({
            "code": active.code,
            "display": crate::web::display_code(&active.code),
            "url": base,
            "link": link,
            "pending": pending,
            "plainHttp": plain,
            // The guest listener is running (a trusted certificate may still
            // be preferred for the link) / the certificate needs no trust step.
            "plainHttpEnabled": web.plain_url().is_some(),
            // Why guests get no plain link although it was asked for.
            "plainHttpReason": web.plain_note(),
            "browserTrusted": web.setup()["state"] == "ready",
            "links": base.iter().map(|url| format!("{url}/#party={}", active.code)).collect::<Vec<_>>(),
            "qrSvg": qr,
            "expiresAt": active.code_expires_at,
        }))
    }

    /// Whether `track_id` is in the queue only because guests added it, while the
    /// host does not share the library: such a guest gets the public source, never
    /// the host's copy.
    pub fn guest_only(&self, ctx: &ServiceCtx, track_id: &str) -> bool {
        if party_shares(ctx, &current_settings(ctx), track_id) {
            return false;
        }
        if let Some(a) = self.lock().as_ref().filter(|a| a.output.is_some()) {
            return a
                .output
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .filter(|r| r["track"]["id"] == track_id)
                .all(|r| a.guest_entry(r["entryId"].as_str().unwrap_or_default(), track_id));
        }
        let entries = ctx
            .playback
            .as_ref()
            .map(|playback| playback.queue_entries_of(track_id))
            .unwrap_or_default();
        self.lock().as_ref().is_none_or(|active| {
            entries
                .iter()
                .all(|entry| active.guest_entry(entry, track_id))
        })
    }

    /// What a party guest reads from `playback_state` and `get_playback_snapshot`
    /// while the library is not shared: the transport and the queue. Rows a guest
    /// queued are public listings. Everything that can describe the host's file
    /// (candidate, quality, loudness, diagnostics) is left out.
    pub fn redact_for_guest(&self, ctx: &ServiceCtx, value: &mut Value) {
        if !CALLER.try_with(Device::is_guest).unwrap_or(false) {
            return;
        }
        if CALLER.try_with(Device::is_party_guest).unwrap_or(false)
            && self.lock().as_ref().is_some_and(|a| a.output.is_some())
        {
            *value = json!({});
            return;
        }
        // Before anything drops the provenance that says which row it is.
        if CALLER.try_with(Device::is_party_guest).unwrap_or(false) {
            hide_temporary_station(value);
        }
        // Every guest gets the listed fields only, whatever the library setting,
        // and of the matching only that another version is playing.
        let notice = [
            &value["candidate"]["sourceMetadata"]["matching"],
            &value["quality"]["matching"],
        ]
        .into_iter()
        .find_map(burrata_core::other_version::guest_notice);
        let Some(object) = value.as_object_mut() else {
            return;
        };
        object.retain(|key, _| GUEST_PLAYBACK_FIELDS.contains(&key.as_str()));
        if let Some(notice) = notice {
            object.insert("quality".into(), json!({"matching": notice}));
        }
        // Saved music decides whether a party also sees queue rows as they are.
        let settings = current_settings(ctx);
        if !CALLER.try_with(Device::is_party_guest).unwrap_or(false)
            || settings.library_access.saved_library
        {
            return;
        }
        let state = self.lock();
        // A song from a shared playlist is named like the playlist names it.
        let hidden = |entry: Option<&str>, id: &str| {
            let guests = match (state.as_ref(), entry) {
                (Some(active), Some(entry)) => active.guest_entry(entry, id),
                _ => true,
            };
            guests && !party_shares(ctx, &settings, id)
        };
        let entries: Vec<Option<String>> = object
            .get("queueEntryIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .map(|id| id.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(rows) = object.get_mut("queue").and_then(Value::as_array_mut) {
            for (at, row) in rows.iter_mut().enumerate() {
                let id = row["id"].as_str().unwrap_or_default().to_owned();
                if hidden(entries.get(at).and_then(|e| e.as_deref()), &id) {
                    *row = public_row(ctx, &id);
                }
            }
        }
        let current = object
            .get("entryId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(track) = object.get_mut("track").filter(|t| t.is_object()) {
            let id = track["id"].as_str().unwrap_or_default().to_owned();
            if hidden(current.as_deref(), &id) {
                *track = public_row(ctx, &id);
            }
        }
    }

    /// Attribution for the queue entries named in `value` (a playback
    /// snapshot): adds `queueAttribution` (occurrence id -> name) and the
    /// current entry's `addedBy`. No-op without a party.
    pub fn decorate(&self, value: &mut Value) {
        let state = self.lock();
        let Some(active) = state.as_ref() else {
            return;
        };
        let Some(object) = value.as_object_mut() else {
            return;
        };
        let mut names = Map::new();
        if let Some(ids) = object.get("queueEntryIds").and_then(Value::as_array) {
            for id in ids.iter().filter_map(Value::as_str) {
                if let Some(item) = active.items.get(id) {
                    names.insert(id.to_owned(), json!(item.name));
                }
            }
        }
        if let Some(entry) = object.get("entryId").and_then(Value::as_str) {
            if let Some(item) = active.items.get(entry) {
                object.insert("addedBy".into(), json!(item.name));
            }
        }
        if !names.is_empty() || object.contains_key("queueEntryIds") {
            object.insert("queueAttribution".into(), Value::Object(names));
        }
    }

    /// The queue as a party sees it: now playing and the next tracks, each
    /// with who added it. `host` adds the adder's guest id.
    fn queue_view(
        &self,
        ctx: &ServiceCtx,
        active: &Active,
        host: bool,
    ) -> Result<Value, CommandError> {
        if let Some(out) = &active.output {
            return Ok(out.view(active, ctx, host));
        }
        let playback = engine(ctx)?;
        let (entries, index, _) = playback.queue_position();
        let offset = if entries.is_empty() { 0 } else { index };
        let mut snapshot = playback.snapshot_page(offset, QUEUE_PAGE);
        burrata_service::tracks::strip_native_playback_fields(&mut snapshot);
        let hidden_current = hide_temporary_station(&mut snapshot);
        let tracks = snapshot["queue"].as_array().cloned().unwrap_or_default();
        let ids = snapshot["queueEntryIds"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let status = snapshot["status"].as_str().unwrap_or("idle").to_owned();
        let settings = load_settings(ctx)?;
        let hide = !host && !settings.library_access.saved_library;
        let items: Vec<Value> = tracks
            .iter()
            .zip(ids.iter())
            .map(|(track, id)| {
                let entry = id.as_str().unwrap_or_default();
                let item = active.items.get(entry);
                let id = track["id"].as_str().unwrap_or_default();
                let track = if hide
                    && active.guest_entry(entry, id)
                    && !party_shares(ctx, &settings, id)
                {
                    public_row(ctx, id)
                } else {
                    compact_track(track)
                };
                let mut view = json!({
                    "entryId": entry,
                    "track": track,
                    // Guests see tracks the host queued as added by "Host".
                    "addedBy": item.map(|i| i.name.clone()).or_else(|| active.earlier.contains(entry).then(|| "Guest".to_string())).or_else(|| (!host).then(|| HOST_ADDER.to_owned())),
                });
                if host {
                    view["addedById"] = json!(item.map(|i| i.device_id.clone()));
                }
                view
            })
            .collect();
        let playing = !entries.is_empty() && !matches!(status.as_str(), "idle") && !hidden_current;
        let total = snapshot["queueTotal"].as_u64().unwrap_or(0) as usize;
        let upcoming = upcoming_total(total, offset, playing);
        let mut items = items.into_iter();
        let now_playing = if playing { items.next() } else { None };
        Ok(json!({
            "status": status,
            "nowPlaying": now_playing.map(|mut item| {
                item["position"] = snapshot["position"].clone();
                item["duration"] = snapshot["duration"].clone();
                item["paused"] = snapshot["paused"].clone();
                if snapshot["paused"].as_bool() == Some(true) || status == "paused" {
                    if let Some(name) = &active.paused_by {
                        item["pausedBy"] = json!(name);
                    }
                }
                item
            }),
            "queue": items.collect::<Vec<_>>(),
            // Only what is still to come: not tracks already played, nor the
            // one playing now.
            "queueTotal": upcoming,
            "currentEntryId": playing.then(|| entries.get(index).cloned()).flatten(),
        }))
    }

    fn pending_for(
        active: &Active,
        device_id: &str,
        entries: &[String],
        index: usize,
        status: &str,
    ) -> usize {
        let start = if status == "idle" { index } else { index + 1 };
        entries
            .iter()
            .enumerate()
            .filter(|(position, entry)| {
                *position >= start
                    && active
                        .items
                        .get(*entry)
                        .is_some_and(|item| item.device_id == device_id)
            })
            .count()
    }

    fn sync_votes(
        ctx: &ServiceCtx,
        active: &mut Active,
        current: Option<&str>,
        entries: &[String],
    ) {
        active.items.retain(|entry, _| {
            entries.contains(entry)
                || ctx
                    .playback
                    .as_ref()
                    .is_some_and(|p| p.can_replay_entry(entry))
        });
        if active.adding.is_none() {
            active
                .started_entries
                .retain(|entry| active.items.contains_key(entry));
        }
        if active.vote_entry.as_deref() != current {
            active.votes.clear();
            active.vote_entry = current.map(str::to_owned);
        }
    }

    // ---------------------------------------------------------------- tools

    /// Dispatch one party tool.
    pub async fn tool(
        &self,
        ctx: &ServiceCtx,
        name: &str,
        arguments: &Value,
    ) -> Result<Value, CommandError> {
        self.expire_roles(&mut self.lock());
        let result = self.dispatch(ctx, name, arguments).await;
        if result.is_ok()
            && !matches!(name, "get_party_state" | "get_party" | "party_end")
            && !(name == "party_control" && arguments["action"] == "state")
        {
            if let Some(active) = self.lock().as_ref() {
                // Dispatch already committed. A retry could apply it twice.
                let _ = self.checkpoint(active);
            }
        }
        result
    }
    async fn dispatch(
        &self,
        ctx: &ServiceCtx,
        name: &str,
        arguments: &Value,
    ) -> Result<Value, CommandError> {
        match name {
            "party_control" => {
                let _gate = self.gate.lock().await;
                let actor = Self::actor()?;
                let actor = actor.as_str();
                if actor != "server" && !self.touch(actor) {
                    return Err(no_party());
                }
                match arguments["action"].as_str().unwrap_or_default() {
                    "pause" | "drop" | "removeOwn"
                        if self.lock().as_ref().is_some_and(|a| a.output.is_none()) =>
                    {
                        self.native_control(ctx, actor, arguments).await
                    }
                    "add" if self.lock().as_ref().is_some_and(|a| a.output.is_none()) => {
                        let device = CALLER.try_with(Clone::clone).map_err(|_| no_party())?;
                        {
                            let mut state = self.lock();
                            let a = self.checked_member(&mut state, actor)?;
                            a.check_revision(arguments)?;
                            if a.starter.as_deref() != Some(actor) {
                                return Err(no_party());
                            }
                            a.revision += 1;
                        }
                        self.add_locked(ctx,device,&json!({"trackId":arguments["trackId"],"playNext":arguments["playNext"]==true})).await
                    }
                    "move" | "released" => self.return_to_server(ctx, actor, arguments).await,
                    "ready" if self.lock().as_ref().is_some_and(|a| a.output.is_none()) => {
                        self.move_from_engine(ctx, actor, arguments).await
                    }
                    "cancel" | "ready" | "ended" | "report" | "pause" | "drop" | "removeOwn"
                    | "add" => self.output_action(ctx, actor, arguments),
                    _ => self.control(Some(ctx), arguments),
                }
            }
            "party_start" => {
                let _gate = self.gate.lock().await;
                match CALLER.try_with(|device| device.is_guest().then(|| device.clone())) {
                    Ok(Some(guest)) => self.start_for_listening_guest(ctx, arguments, &guest),
                    _ => self.start(ctx, arguments).await,
                }
            }
            "party_end" => {
                let map = object(arguments, &["savePlaylist"])?;
                let save = match map.get("savePlaylist") {
                    None => true,
                    Some(v) => boolean("savePlaylist", v)?,
                };
                let _gate = self.gate.lock().await;
                self.end(Some(ctx), save)
            }
            "get_party" => {
                object(arguments, &[])?;
                self.host_view(ctx)
            }
            "set_party_settings" => {
                let _gate = self.gate.lock().await;
                self.set_settings(ctx, arguments)
            }
            "party_block_guest" => self.block(ctx, arguments).await,
            "party_remove_queue_item" => self.remove_item(ctx, arguments).await,
            "get_party_state" => {
                object(arguments, &[])?;
                self.guest_view(ctx)
            }
            "party_add_to_queue" => self.add(ctx, arguments).await,
            "party_vote_skip" => {
                object(arguments, &[])?;
                self.vote_skip(ctx).await
            }
            "party_set_paused" => self.set_paused(ctx, arguments).await,
            "party_rename_self" => self.rename_self(arguments).await,
            other => Err(err(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    }

    async fn start(&self, ctx: &ServiceCtx, arguments: &Value) -> Result<Value, CommandError> {
        let mut allowed = SETTING_KEYS.to_vec();
        allowed.push("settings");
        allowed.push("startWith");
        // Only a listening guest's own start uses it.
        allowed.push("client");
        let map = object(arguments, &allowed)?;
        let start_with = map
            .get("startWith")
            .map(StartWith::parse)
            .transpose()?
            .unwrap_or(StartWith::CurrentQueue);
        let bound = self.bound()?;
        let mut defaults = self.defaults(ctx)?;
        let mut settings = self
            .lock()
            .as_ref()
            .map(|a| a.rules.clone())
            .unwrap_or_else(|| defaults.clone());
        let before = settings.library_access.clone();
        if let Some(patch) = map.get("settings") {
            let patch = patch
                .as_object()
                .ok_or_else(|| CommandError::invalid_argument("settings must be an object"))?;
            defaults.apply(patch)?;
            settings.apply(patch)?;
        }
        let direct: Map<String, Value> = map
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "settings" | "startWith" | "client"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        defaults.apply(&direct)?;
        settings.apply(&direct)?;
        let playback = engine(ctx)?;
        self.save_sharing(ctx, &before, &settings, &defaults)?;
        // Only a party that is not running yet may reset the queue.
        if start_with == StartWith::Empty && !self.is_active() {
            empty_queue(playback).await?;
        }
        self.open(ctx, bound, settings, None)
    }

    fn start_for_listening_guest(
        &self,
        ctx: &ServiceCtx,
        arguments: &Value,
        guest: &Device,
    ) -> Result<Value, CommandError> {
        object(arguments, &["client"])?;
        let client = sanitize_client(arguments["client"].as_str());
        let bound = self.bound()?;
        // The request may have waited for this gate while the host revoked access.
        if guest.is_party_guest()
            || !bound
                .devices
                .guest_permissions(&guest.id)
                .is_some_and(|perms| perms.can_start_party)
        {
            return Err(err(
                ErrorCode::TokenScopeDenied,
                "The host has not allowed this guest to start a Party",
            ));
        }
        let settings = self.defaults(ctx)?;
        if !self.is_active() {
            engine(ctx)?;
            save_settings(ctx, &settings, &settings)?;
        }
        self.open(ctx, bound, settings, Some((&guest.id, client)))
    }

    fn open(
        &self,
        ctx: &ServiceCtx,
        bound: &Bound,
        settings: PartySettings,
        starter: Option<(&str, Option<String>)>,
    ) -> Result<Value, CommandError> {
        let mut state = self.lock();
        if self.retired.get().is_some() {
            return Err(no_party());
        }
        if let Some(active) = state.as_mut() {
            return if let Some((_, client)) = starter {
                if client.is_some_and(|c| active.blocked_clients.contains(&c)) {
                    Err(removed())
                } else {
                    Ok(json!({"active": true}))
                }
            } else {
                self.update_rules(active, &settings);
                self.active_host_view(ctx, active, settings)
            };
        }
        engine(ctx)?;
        // Publish a Party only after its invitation is ready.
        let mut active = Active {
            id: uuid::Uuid::new_v4().simple().to_string(),
            rules: settings.clone(),
            host: Some("server".into()),
            speaker: Some("server".into()),
            earlier: serde_json::from_value(
                ctx.store
                    .get_json_preference(PROVENANCE)
                    .map_err(CommandError::failed)?
                    .unwrap_or(json!([])),
            )
            .map_err(|e| CommandError::failed(e.to_string()))?,
            started_at: now_unix(),
            ..Active::default()
        };
        let result = if let Some((id, client)) = starter {
            active.starter = Some(id.into());
            active.host = active.starter.clone();
            active.speaker = active.starter.clone();
            active.output = Some(Default::default());
            active.guests.insert(
                id.into(),
                GuestRec {
                    search_rows: VecDeque::new(),
                    name: "Guest".into(),
                    client,
                    joined: Instant::now(),
                    joined_at: now_unix(),
                    last_seen: Instant::now(),
                    last_add: None,
                    last_pause: None,
                    adds: 0,
                },
            );
            self.link(&bound.web, &mut active)
                .map(|_| json!({"active": true}))
        } else {
            self.active_host_view(ctx, &mut active, settings)
        };
        let result = result.and_then(|view| {
            self.checkpoint(&active)?;
            Ok(view)
        });
        if result.is_ok() {
            *state = Some(active);
        } else {
            bound.web.invites.revoke_role(Role::Party);
        }
        result
    }

    /// Turn the party's log into a playlist named "<party name> <date>", each
    /// entry's note saying who added it. Failures leave the party ended.
    fn save_playlist(ctx: &ServiceCtx, active: &Active) -> Result<Value, CommandError> {
        let settings = load_settings(ctx)?;
        let name = format!(
            "{} {}",
            settings.display_name(&device_label(ctx)),
            date_text(now_unix())
        );
        let mut tracks = Vec::new();
        let mut who = Vec::new();
        for logged in &active.log {
            if let Some(track) = ctx
                .store
                .get_track(&logged.track_id)
                .map_err(CommandError::failed)?
            {
                tracks.push(track);
                who.push(logged.added_by.clone());
            }
        }
        if tracks.is_empty() {
            return Ok(json!({"saved": false, "name": name, "tracks": active.history()}));
        }
        let playlist = ctx
            .store
            .create_collection(&name)
            .map_err(CommandError::failed)?;
        ctx.store
            .append_playlist_entries(&playlist.id, &tracks)
            .map_err(CommandError::failed)?;
        let occurrences = ctx
            .store
            .list_playlist_occurrences(&playlist.id)
            .map_err(CommandError::failed)?;
        for (occurrence, by) in occurrences.iter().zip(&who) {
            let note = match by {
                Some(name) => format!("Added by {name}"),
                None => "Added by the host".to_owned(),
            };
            let key = format!("{}/{}", playlist.id, occurrence.occurrence_id);
            ctx.store
                .set_note("playlist_entry", &key, "", &note, None)
                .map_err(CommandError::failed)?;
        }
        ctx.notify_library();
        Ok(
            json!({"saved": true, "playlistId": playlist.id, "name": name, "tracks": active.history()}),
        )
    }

    fn end(&self, ctx: Option<&ServiceCtx>, save: bool) -> Result<Value, CommandError> {
        let mut state = self.lock();
        let Some(active) = state.take() else {
            return Ok(json!({"active": false, "ended": false, "revoked": 0}));
        };
        self.finish(active, ctx, save)
    }
    fn finish(
        &self,
        mut active: Active,
        ctx: Option<&ServiceCtx>,
        save: bool,
    ) -> Result<Value, CommandError> {
        let bound = self.bound()?;
        if let Some(engine) = ctx.and_then(|ctx| ctx.playback.as_deref()) {
            active.observe_playing(engine);
        }
        self.clear_checkpoint();
        let playlist = if let (true, false, Some(ctx)) = (save, active.log.is_empty(), ctx) {
            Some(
                Self::save_playlist(ctx, &active)
                    .unwrap_or_else(|e| json!({"saved": false, "error": e.to_string()})),
            )
        } else {
            None
        };
        bound.web.invites.revoke_role(Role::Party);
        let mut revoked = 0;
        let mut ids: HashSet<String> = active.guests.keys().cloned().collect();
        if let Some(id) = &active.starter {
            bound.devices.set_party_starter(id, false);
            bound.devices.end_party_streams(id);
            ids.remove(id);
        }
        // Also any party token the registry lost track of.
        for info in bound.devices.list().unwrap_or_default() {
            if info.name.starts_with(PARTY_GUEST_PREFIX) {
                ids.insert(info.id);
            }
        }
        for id in ids {
            if bound.devices.revoke(&id).is_ok() {
                revoked += 1;
            }
        }
        Ok(json!({"active": false, "ended": true, "revoked": revoked, "playlist": playlist}))
    }

    fn set_settings(&self, ctx: &ServiceCtx, arguments: &Value) -> Result<Value, CommandError> {
        let mut allowed = SETTING_KEYS.to_vec();
        allowed.extend(["partyId", "defaultsOnly"]);
        let mut patch = object(arguments, &allowed)?;
        let id = patch.remove("partyId");
        let defaults_only = patch
            .remove("defaultsOnly")
            .map(|value| boolean("defaultsOnly", &value))
            .transpose()?
            .unwrap_or(false);
        let mut defaults = self.defaults(ctx)?;
        let mut live = self
            .lock()
            .as_ref()
            .map(|a| (a.id.clone(), a.rules.clone()));
        if let Some(id) = id {
            if defaults_only
                || id.as_str().is_none()
                || id.as_str() != live.as_ref().map(|(id, _)| id.as_str())
            {
                return Err(no_party());
            }
        } else {
            // Unscoped calls from older clients still patch both.
            defaults.apply(&patch)?;
        }
        if let Some((_, settings)) = live.as_mut() {
            if defaults_only {
                // Delegated edits live in the checkpoint, never in the defaults.
                save_settings(ctx, &load_settings(ctx)?, &defaults)?;
            } else {
                let before = settings.library_access.clone();
                settings.apply(&patch)?;
                self.save_sharing(ctx, &before, settings, &defaults)?;
                if let Some(a) = self.lock().as_mut() {
                    self.update_rules(a, settings);
                }
            }
        } else {
            save_settings(ctx, &defaults, &defaults)?;
        }
        self.host_view(ctx)
    }

    /// Save the settings, then, when the shared library changed, end what guests have open:
    /// it is asked for again under the new record. In this order a player cannot reconnect
    /// under the old record, and a failed save ends nothing.
    fn save_sharing(
        &self,
        ctx: &ServiceCtx,
        before: &GuestLibraryAccess,
        settings: &PartySettings,
        defaults: &PartySettings,
    ) -> Result<(), CommandError> {
        save_settings(ctx, settings, defaults)?;
        if *before != settings.library_access {
            if let Ok(bound) = self.bound() {
                bound.devices.bump_party_guests();
                if let Some(id) = self.lock().as_ref().and_then(|a| a.starter.as_ref()) {
                    bound.devices.end_party_streams(id);
                }
            }
        }
        Ok(())
    }

    fn host_view(&self, ctx: &ServiceCtx) -> Result<Value, CommandError> {
        let defaults = self.defaults(ctx)?;
        let mut state = self.lock();
        let Some(active) = state.as_mut() else {
            let settings = settings_view(ctx, &defaults);
            return Ok(json!({"active": false, "settings": settings, "defaults": settings}));
        };
        let mut view = self.active_host_view(ctx, active, active.rules.clone())?;
        // Most polls have identical grants. Count the shared playlists only once.
        view["defaults"] = if active.rules == defaults {
            view["settings"].clone()
        } else {
            settings_view(ctx, &defaults)
        };
        Ok(view)
    }

    fn active_host_view(
        &self,
        ctx: &ServiceCtx,
        active: &mut Active,
        settings: PartySettings,
    ) -> Result<Value, CommandError> {
        let bound = self.bound()?;
        let link = self.link(&bound.web, active)?;
        self.prune(active);
        let connected = active.connected_count();
        let (entries, index, status) = active.position(ctx)?;
        active.observe_playing(engine(ctx)?);
        let view = self.queue_view(ctx, active, true)?;
        Self::sync_votes(ctx, active, view["currentEntryId"].as_str(), &entries);
        let needed = votes_needed(&settings, connected);
        let mut guests: Vec<Value> = active
            .guests
            .iter()
            .map(|(id, guest)| {
                json!({
                    "id": id,
                    "name": guest.name,
                    "connected": guest.last_seen.elapsed() < CONNECTED_WINDOW,
                    "pending": Self::pending_for(active, id, &entries, index, &status),
                    "adds": guest.adds,
                    "joinedAt": guest.joined_at,
                })
            })
            .collect();
        guests.sort_by_key(|g| g["joinedAt"].as_u64());
        let recent: Vec<Value> = active
            .recent
            .iter()
            .map(|a| json!({"seq": a.seq, "name": a.name, "title": a.title, "at": a.at}))
            .collect();
        Ok(json!({
            "active": true,
            "partyId": active.id,
            "roles":active.roles("server"),
            "startedAt": active.started_at,
            "settings": settings_view(ctx, &settings),
            "partyName": settings.display_name(&device_label(ctx)),
            "link": link,
            "guests": guests,
            "connected": connected,
            "blockedCount": active.blocked,
            "nowPlaying": view["nowPlaying"],
            "queue": view["queue"],
            "queueTotal": view["queueTotal"],
            "status": view["status"],
            "skip": {"mode": settings.skip_mode, "votes": active.votes.len(), "needed": needed},
            "recentAdds": recent,
            "history": active.history(),
        }))
    }

    /// What a guest (or any read caller) may see.
    fn guest_view(&self, ctx: &ServiceCtx) -> Result<Value, CommandError> {
        let caller = CALLER.try_with(|d| d.clone()).ok();
        let mut state = self.lock();
        let Some(active) = state.as_mut() else {
            return Ok(json!({"active": false}));
        };
        let (entries, index, status) = active.position(ctx)?;
        let settings = active.rules.clone();
        active.observe_playing(engine(ctx)?);
        let view = self.queue_view(ctx, active, false)?;
        if view["status"] != "paused" && view["nowPlaying"]["paused"] != true {
            active.paused_by = None;
        }
        Self::sync_votes(ctx, active, view["currentEntryId"].as_str(), &entries);
        self.prune(active);
        let connected = active.connected_count();
        let needed = votes_needed(&settings, connected);
        let mut out = json!({
            "active": true,
            "settings": settings.guest_view(needed, &device_label(ctx), sharing(ctx, &settings)),
            "guests": connected,
            "connected": connected,
            "status": view["status"],
            "nowPlaying": view["nowPlaying"],
            "queue": view["queue"],
            "queueTotal": view["queueTotal"],
            "skip": {"mode": settings.skip_mode, "votes": active.votes.len(), "needed": needed},
            "grantRevision": active.grant_revision,
            "partyName": settings.display_name(&device_label(ctx)),
        });
        out["history"] = Value::Array(active.projected_history(ctx).to_vec());
        if let Some(device) = caller.filter(Device::is_party_guest) {
            if let Some(guest) = active.guests.get(&device.id) {
                let pending = Self::pending_for(active, &device.id, &entries, index, &status);
                let wait = rate_wait(&settings, guest.last_add.map(|at| at.elapsed()));
                let reason = if let Some(wait) = wait {
                    Some(format!("You can add again in {wait} s"))
                } else if pending >= settings.queue_limit as usize {
                    Some(format!(
                        "You have {} of {} queued",
                        pending, settings.queue_limit
                    ))
                } else {
                    None
                };
                let roles = active.roles(&device.id);
                out["capabilities"] = json!({
                    "version":1, "sources":GUEST_SEARCH_SOURCES,
                    "savedLibrary":settings.library_access.saved_library,
                    "playlists":out["settings"]["sharing"]["playlists"],
                    "catalogPages":settings.catalog_pages, "lyrics":settings.lyrics,
                    "beats":settings.beats, "add":reason.is_none(),
                    "playNext":settings.allow_play_next, "skip":settings.skip_mode,
                    "pause":settings.pause_control == PauseControl::Everyone,
                    "removeOwn":true, "manageParty":roles["isHost"],
                    "speaker":roles["isSpeaker"],
                });
                out["speakerAvailable"] =
                    json!(roles["isSpeaker"] == true && active.output.is_some());
                out["roles"] = json!({"hostName":roles["hostName"],"speakerName":roles["speakerName"],"isHost":roles["isHost"],"isSpeaker":roles["isSpeaker"],"pending":roles["request"].is_string()});
                for key in ["nowPlaying", "queue"] {
                    let rows = match &mut out[key] {
                        Value::Array(rows) => rows.as_mut_slice(),
                        row @ Value::Object(_) => std::slice::from_mut(row),
                        _ => continue,
                    };
                    for row in rows {
                        let entry = row["entryId"].as_str().unwrap_or_default();
                        let removable =
                            (key == "queue" || active.output.is_some() || status == "idle")
                                && active.owns_unplayed(&device.id, entry);
                        if key == "nowPlaying" && active.output.is_some() {
                            let started = active.reported_entry.as_deref() == Some(entry);
                            row["started"] = json!(started);
                        }
                        row["removable"] = json!(removable);
                        row["own"] = json!(row["entryId"]
                            .as_str()
                            .and_then(|entry| active.items.get(entry))
                            .is_some_and(|item| item.device_id == device.id));
                    }
                }
                out["you"] = json!({
                    "name": guest.name,
                    "queued": pending,
                    "limit": settings.queue_limit,
                    "nextAddInSeconds": wait.unwrap_or(0),
                    "canAdd": reason.is_none(),
                    "reason": reason,
                    "votedToSkip": active.votes.contains(&device.id),
                });
            }
        }
        Ok(out)
    }

    fn caller_guest(&self) -> Result<Device, CommandError> {
        CALLER
            .try_with(|d| d.clone())
            .ok()
            .filter(Device::is_party_guest)
            .ok_or_else(|| {
                err(
                    ErrorCode::TokenScopeDenied,
                    "This tool is for party guests: join through the party link",
                )
            })
    }

    async fn add(&self, ctx: &ServiceCtx, arguments: &Value) -> Result<Value, CommandError> {
        let device = self.caller_guest()?;
        let _gate = self.gate.lock().await;
        self.add_locked(ctx, device, arguments).await
    }

    async fn add_locked(
        &self,
        ctx: &ServiceCtx,
        device: Device,
        arguments: &Value,
    ) -> Result<Value, CommandError> {
        let map = object(arguments, &["trackId", "playNext"])?;
        let track_id = map
            .get("trackId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.chars().count() <= 300)
            .ok_or_else(|| CommandError::invalid_argument("trackId must be a track id"))?
            .to_owned();
        let play_next = match map.get("playNext") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(CommandError::invalid_argument("playNext must be a boolean")),
        };
        let settings = self.lock().as_ref().ok_or_else(no_party)?.rules.clone();
        let playback = engine(ctx)?;
        if let Some(a) = self.lock().as_mut().filter(|a| a.output.is_some()) {
            return a.add_remote(ctx, &device.id, &track_id, play_next);
        }
        let frontend = ctx
            .playback_frontend
            .as_ref()
            .ok_or_else(|| err(ErrorCode::Unsupported, "Playback is not available"))?;
        let track = ctx
            .store
            .get_track(&track_id)
            .map_err(CommandError::failed)?
            .filter(queue_song)
            // A private listing stays private even while the owner has it queued.
            .filter(|_| {
                party_shares(ctx, &settings, &track_id)
                    || ctx
                        .store
                        .public_catalog_track(&track_id)
                        .ok()
                        .flatten()
                        .is_some()
            })
            .ok_or_else(|| err(ErrorCode::NotFound, "That track is not available"))?;
        // Read first: a command between these two lines then counts as one in between.
        let generation = playback.generation();
        let (before, index, status) = playback.queue_position();
        let name = {
            let mut state = self.lock();
            let active = state
                .as_mut()
                .ok_or_else(|| err(ErrorCode::NotFound, "The party has ended"))?;
            let guest = active
                .guests
                .get(&device.id)
                .ok_or_else(|| err(ErrorCode::PermissionDenied, "Join the party first"))?;
            active
                .items
                .retain(|entry, _| before.contains(entry) || playback.can_replay_entry(entry));
            let pending = Self::pending_for(active, &device.id, &before, index, &status);
            check_add(
                &settings,
                pending,
                guest.last_add.map(|at| at.elapsed()),
                play_next,
                is_explicit(&track),
            )
            .map_err(Refusal::into_error)?;
            let name = guest.name.clone();
            active.adding = Some((track_id.clone(), before.iter().cloned().collect()));
            name
        };
        // Cleared on every way out, also when the request is dropped midway.
        struct Adding<'a>(&'a Party);
        impl Drop for Adding<'_> {
            fn drop(&mut self) {
                if let Some(active) = self.0.lock().as_mut() {
                    active.guest_history = None;
                    active.adding = None;
                }
            }
        }
        let adding = Adding(self);
        ctx.store
            .remember_guest_songs_from([track_id.as_str()], &device.id)
            .map_err(CommandError::failed)?;
        let receipt = frontend
            .queue_tracks(
                vec![track_id.clone()],
                Some(if play_next { "next" } else { "append" }.into()),
                "userQueued",
            )
            .await?;
        let entry = receipt["queuedEntryIds"][0]
            .as_str()
            .ok_or_else(|| CommandError::failed("Missing queued occurrence ID"))?;
        {
            let mut state = self.lock();
            if let Some(active) = state.as_mut() {
                active.items.insert(
                    entry.to_owned(),
                    Item {
                        device_id: device.id.clone(),
                        name: name.clone(),
                    },
                );
                active
                    .earlier
                    .retain(|id| before.contains(id) || playback.can_replay_entry(id));
                let provenance: Vec<_> = active.earlier.iter().chain(active.items.keys()).collect();
                ctx.store
                    .set_json_preference(PROVENANCE, &json!(provenance))
                    .map_err(CommandError::failed)?;
                if let Some(guest) = active.guests.get_mut(&device.id) {
                    guest.last_add = Some(Instant::now());
                    guest.adds += 1;
                }
                // Playback can start before the queue receipt arrives.
                for row in active.log.iter_mut().filter(|row| row.entry_id == entry) {
                    row.added_by = Some(name.clone());
                }
                active.seq += 1;
                let seq = active.seq;
                active.recent.push_back(Added {
                    seq,
                    name: name.clone(),
                    title: track.title.clone(),
                    at: now_unix(),
                });
                while active.recent.len() > RECENT_ADDS {
                    active.recent.pop_front();
                }
            }
        }
        drop(adding);
        if settings.auto_start {
            if let Some(mut command) = start_after_add(&before, index, &status, entry) {
                command["unchangedSince"] = json!(generation);
                let _ = playback.execute(command).await;
            }
        }
        let title =
            if settings.library_access.saved_library || party_shares(ctx, &settings, &track_id) {
                json!(track.title)
            } else {
                public_row(ctx, &track_id)["title"].clone()
            };
        Ok(json!({
            "added": true,
            "entryId": entry,
            "addedBy": name,
            "title": title,
        }))
    }

    /// A guest pauses or resumes playback when the host allows everyone to.
    /// Rate-limited per guest and logged; the host can always pause.
    /// A guest changes its own display name. Queue entries and the remembered log it added follow the new name;
    /// the host's guest list reads the same record.
    async fn rename_self(&self, arguments: &Value) -> Result<Value, CommandError> {
        let device = self.caller_guest()?;
        let map = object(arguments, &["name"])?;
        let raw = map
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::invalid_argument("name must be a string"))?;
        let name = sanitize_name(raw)
            .ok_or_else(|| CommandError::invalid_argument("name must not be empty"))?;
        let _gate = self.gate.lock().await;
        let mut state = self.lock();
        let active = state
            .as_mut()
            .ok_or_else(|| err(ErrorCode::NotFound, "The party has ended"))?;
        self.prune(active);
        let name = active.unique_name(&name, Some(&device.id))?;
        let guest = active
            .guests
            .get_mut(&device.id)
            .ok_or_else(|| err(ErrorCode::PermissionDenied, "Join the party first"))?;
        guest.name = name.clone();
        let mine: Vec<String> = active
            .items
            .iter_mut()
            .filter(|(_, item)| item.device_id == device.id)
            .map(|(entry, item)| {
                item.name = name.clone();
                entry.clone()
            })
            .collect();
        for row in &mut active.log {
            if mine.contains(&row.entry_id) {
                row.added_by = Some(name.clone());
            }
        }
        Ok(json!({"name": name}))
    }

    async fn set_paused(&self, ctx: &ServiceCtx, arguments: &Value) -> Result<Value, CommandError> {
        let device = self.caller_guest()?;
        let map = object(arguments, &["paused"])?;
        let paused = map
            .get("paused")
            .and_then(Value::as_bool)
            .ok_or_else(|| CommandError::invalid_argument("paused must be a boolean"))?;
        let _gate = self.gate.lock().await;
        let settings = self.lock().as_ref().ok_or_else(no_party)?.rules.clone();
        if settings.pause_control != PauseControl::Everyone {
            return Err(err(
                ErrorCode::PermissionDenied,
                "The host has not allowed guests to pause",
            ));
        }
        let playback = engine(ctx)?;
        let (entries, index, status) = self.lock().as_ref().ok_or_else(no_party)?.position(ctx)?;
        // After the end of the queue or a stop there is nothing to pause or resume.
        let running = matches!(status.as_str(), "playing" | "buffering" | "resolving");
        if entries.get(index).is_none() || !(running || status == "paused") {
            return Err(err(ErrorCode::NotFound, "Nothing is playing"));
        }
        let name = {
            let mut state = self.lock();
            let active = state
                .as_mut()
                .ok_or_else(|| err(ErrorCode::NotFound, "The party has ended"))?;
            let guest = active
                .guests
                .get_mut(&device.id)
                .ok_or_else(|| err(ErrorCode::PermissionDenied, "Join the party first"))?;
            if let Some(since) = guest.last_pause.map(|at| at.elapsed()) {
                if since < PAUSE_INTERVAL {
                    return Err(err(
                        ErrorCode::RateLimited,
                        format!(
                            "Wait {} s before pausing or resuming again",
                            (PAUSE_INTERVAL - since).as_secs() + 1
                        ),
                    ));
                }
            }
            guest.last_pause = Some(Instant::now());
            guest.name.clone()
        };
        if let Some(out) = self.lock().as_mut().and_then(|a| a.output.as_mut()) {
            out.paused = paused;
            return Ok(json!({"paused":paused,"by":name}));
        }
        let is_paused = status == "paused";
        if is_paused != paused {
            playback
                .execute(json!({"action": if paused { "pause" } else { "resume" }, "skipTemporary": true}))
                .await
                .map_err(CommandError::failed)?;
        }
        if let Some(active) = self.lock().as_mut() {
            active.paused_by = paused.then(|| name.clone());
        }
        eprintln!(
            "burrata-daemon: party: guest {name:?} {} playback",
            if paused { "paused" } else { "resumed" }
        );
        Ok(json!({"paused": paused, "by": name}))
    }

    async fn vote_skip(&self, ctx: &ServiceCtx) -> Result<Value, CommandError> {
        let device = self.caller_guest()?;
        let _gate = self.gate.lock().await;
        let settings = self.lock().as_ref().ok_or_else(no_party)?.rules.clone();
        let playback = engine(ctx)?;
        let (entries, index, status) = self.lock().as_ref().ok_or_else(no_party)?.position(ctx)?;
        let current = entries
            .get(index)
            .filter(|_| status != "idle")
            .ok_or_else(|| err(ErrorCode::NotFound, "Nothing is playing"))?;
        let (skip, votes, needed) = {
            let mut state = self.lock();
            let active = state
                .as_mut()
                .ok_or_else(|| err(ErrorCode::NotFound, "The party has ended"))?;
            self.prune(active);
            if !active.guests.contains_key(&device.id) {
                return Err(err(ErrorCode::PermissionDenied, "Join the party first"));
            }
            Self::sync_votes(ctx, active, Some(current), &entries);
            let connected = active.connected_count();
            let needed = votes_needed(&settings, connected);
            match settings.skip_mode {
                SkipMode::Off => {
                    return Err(err(
                        ErrorCode::PermissionDenied,
                        "The host has turned skipping off",
                    ))
                }
                SkipMode::Direct => (true, 1, 1),
                SkipMode::Vote => {
                    let guests = &active.guests;
                    let (reached, votes) = tally_vote(
                        &mut active.votes,
                        &device.id,
                        |id| guests.contains_key(id),
                        needed,
                    );
                    (reached, votes, needed)
                }
            }
        };
        if skip {
            if let Some(a) = self.lock().as_mut().filter(|a| a.output.is_some()) {
                a.remove_remote(ctx, current)?;
                return Ok(json!({"skipped":true,"votes":votes,"needed":needed}));
            }
            // Give the regression test a deterministic poll boundary before dispatch.
            #[cfg(test)]
            tokio::task::yield_now().await;
            playback
                .execute(
                    json!({"action": "next", "expectedEntryId": current, "skipTemporary": true}),
                )
                .await
                .map_err(CommandError::failed)?;
            if let Some(active) = self.lock().as_mut() {
                active.votes.clear();
                active.vote_entry = None;
            }
        }
        Ok(json!({"skipped": skip, "votes": votes, "needed": needed}))
    }

    // Playback survives party turnover. A moderator waiting behind an end/start
    // must never apply the previous party's request to the surviving queue.
    async fn moderation_gate(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, CommandError> {
        let generation = self.generation().ok_or_else(no_party)?;
        let gate = self.gate.lock().await;
        if self.generation().as_ref() != Some(&generation) {
            return Err(no_party());
        }
        Ok(gate)
    }

    async fn block(&self, ctx: &ServiceCtx, arguments: &Value) -> Result<Value, CommandError> {
        let map = object(arguments, &["guestId", "removeQueued"])?;
        let id = map
            .get("guestId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CommandError::invalid_argument("guestId must be a guest id from get_party")
            })?
            .to_owned();
        let remove_queued = match map.get("removeQueued") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err(CommandError::invalid_argument(
                    "removeQueued must be a boolean",
                ))
            }
        };
        let bound = self.bound()?;
        let _gate = self.moderation_gate().await?;
        let (name, entries) = {
            let mut state = self.lock();
            let active = state.as_mut().ok_or_else(no_party)?;
            let guest = active.remove_member(bound, &id, true)?;
            active.revision += 1;
            let entries: Vec<String> = active
                .items
                .iter()
                .filter(|(_, item)| item.device_id == id)
                .map(|(entry, _)| entry.clone())
                .collect();
            let name = guest.name;
            self.expire_roles(&mut state);
            (name, entries)
        };
        let mut removed = 0;
        if remove_queued && self.is_active() {
            for entry in entries {
                if self.remove_entry(ctx, &entry).await.is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(json!({"blocked": true, "name": name, "removedItems": removed}))
    }

    /// Take one occurrence out of the queue (the playing one is skipped).
    async fn remove_entry(&self, ctx: &ServiceCtx, entry: &str) -> Result<(), CommandError> {
        let playback = engine(ctx)?;
        let (entries, index, status) = playback.queue_position();
        if let Some(a) = self.lock().as_mut().filter(|a| a.output.is_some()) {
            return a.remove_remote(ctx, entry);
        }
        let position = entries
            .iter()
            .position(|e| e == entry)
            .ok_or_else(|| err(ErrorCode::NotFound, "That item is no longer in the queue"))?;
        let mut command = if position == index && status != "idle" {
            json!({"action": "next", "expectedEntryId": entry})
        } else {
            json!({"action": "remove_many", "indices": [position], "expectedEntryId": entry})
        };
        command["skipTemporary"] = true.into();
        playback
            .execute(command)
            .await
            .map_err(CommandError::failed)?;
        if let Some(active) = self.lock().as_mut() {
            active.forget_removed_item(ctx, entry);
        }
        Ok(())
    }

    async fn remove_item(
        &self,
        ctx: &ServiceCtx,
        arguments: &Value,
    ) -> Result<Value, CommandError> {
        let map = object(arguments, &["entryId"])?;
        let entry = map
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|e| !e.is_empty() && e.len() <= 100)
            .ok_or_else(|| CommandError::invalid_argument("entryId must be a queue entry id"))?
            .to_owned();
        let _gate = self.moderation_gate().await?;
        self.remove_entry(ctx, &entry).await?;
        Ok(json!({"removed": true, "entryId": entry}))
    }
}

/// The few track fields a guest needs (never paths or provenance).
/// Tracks still to come: the queue's `total` entries less the `offset`
/// already behind the current one and the one playing now.
fn upcoming_total(total: usize, offset: usize, playing: bool) -> usize {
    total.saturating_sub(offset + usize::from(playing))
}

/// The owner's temporary station is not part of a party. Every playback answer a party reads goes
/// through here first: its rows leave the queue, and when it is the current one the party hears
/// that nothing is playing. Returns whether that was so.
fn hide_temporary_station(value: &mut Value) -> bool {
    let temporary =
        |track: &Value| burrata_store::storage::is_temporary_station(&track["provenance"]);
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let keep: Vec<bool> = object
        .get("queue")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(|row| !temporary(row)).collect())
        .unwrap_or_default();
    let left_out = keep.iter().filter(|keep| !**keep).count() as u64;
    if left_out > 0 {
        for key in ["queue", "queueEntryIds"] {
            if let Some(rows) = object.get_mut(key).and_then(Value::as_array_mut) {
                let mut keep = keep.iter();
                rows.retain(|_| keep.next().copied().unwrap_or(true));
            }
        }
        if let Some(total) = object.get("queueTotal").and_then(Value::as_u64) {
            object.insert("queueTotal".into(), json!(total.saturating_sub(left_out)));
        }
    }
    let current = object.get("track").is_some_and(temporary);
    if current {
        for (key, nothing) in [
            ("track", Value::Null),
            ("trackId", Value::Null),
            ("entryId", Value::Null),
            ("status", json!("idle")),
            ("paused", json!(true)),
            ("position", json!(0)),
            ("duration", json!(0)),
            ("currentIndex", json!(-1)),
        ] {
            if object.contains_key(key) {
                object.insert(key.into(), nothing);
            }
        }
    }
    current
}

pub(crate) const GUEST_PLAYBACK_FIELDS: &[&str] = &[
    "addedBy",
    "currentIndex",
    "duration",
    "engine",
    "entryId",
    "generation",
    "paused",
    "position",
    "queue",
    "queueAttribution",
    "queueEntryIds",
    "queueHasMore",
    "queueLimit",
    "queueOffset",
    "queueRevision",
    "queueTotal",
    "repeat",
    "revision",
    "shuffle",
    "status",
    "track",
    "trackId",
    "volume",
];

/// What a party guest without the shared library is told about a song a guest
/// queued: the public listing only, whether or not the host owns the song.
fn public_row(ctx: &ServiceCtx, id: &str) -> Value {
    let Some(track) = ctx.store.public_catalog_track(id).ok().flatten() else {
        return json!({"id": id, "title": "Unknown track", "artist": ""});
    };
    let mut row = compact_track(&json!(track));
    // A video's thumbnail follows from its public id; other artwork is left out.
    if matches!(track.provider.as_str(), "youtube" | "youtube-music") {
        row["artworkUrl"] = json!(format!(
            "https://i.ytimg.com/vi/{}/hqdefault.jpg",
            track.provider_id
        ));
    }
    row
}

fn compact_track(track: &Value) -> Value {
    let mut out = Map::new();
    for key in [
        "id",
        "title",
        "artist",
        "album",
        "artworkUrl",
        "durationSeconds",
        "provider",
        "version",
    ] {
        if let Some(value) = track.get(key).filter(|v| !v.is_null()) {
            out.insert(key.into(), value.clone());
        }
    }
    Value::Object(out)
}

/// What starts the music after a guest's addition, given the queue before it. Only silence nobody chose
/// ends this way: a host who paused or stopped keeps it quiet. `ended` is a queue that played to its end;
/// its last song is still the current one, so the added song is the next. The engine compares the current
/// item, the status and the generation again when it runs the command, so a host's command in between wins.
fn start_after_add(before: &[String], index: usize, status: &str, added: &str) -> Option<Value> {
    let (action, current) = if before.is_empty() {
        if !["idle", "ended", "failed"].contains(&status) {
            return None;
        }
        ("resume", added)
    } else if status == "ended" {
        ("next", before.get(index)?.as_str())
    } else {
        return None;
    };
    Some(
        json!({"action": action, "expectedEntryId": current, "expectedStatus": status, "skipTemporary": true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_role_settings_and_validation() {
        let mut settings: PartySettings = serde_json::from_value(json!({"queueLimit":8})).unwrap();
        assert_eq!(
            settings,
            PartySettings {
                queue_limit: 8,
                ..Default::default()
            }
        );
        for key in ["speakerControl", "hostControl", "takeover", "hostLeaves"] {
            assert!(settings
                .apply(json!({key:"other"}).as_object().unwrap())
                .is_err());
        }
    }
    #[test]
    fn role_revision_is_bound_to_party_and_session() {
        let mut a = Active {
            id: "one".into(),
            host: Some("a".into()),
            ..Default::default()
        };
        let v = a.roles("b");
        assert_eq!(v["isHost"], false);
        assert!(a.check_revision(&v).is_ok());
        a.revision += 1;
        assert!(a.check_revision(&v).is_err());
        a.revision = 0;
        a.id = "two".into();
        assert!(a.check_revision(&v).is_err());
    }

    pub(super) fn fixture(dir: &std::path::Path) -> Arc<Party> {
        let devices = Arc::new(TokenStore::open(dir).unwrap());
        let party = Party::new();
        party.bind(
            Web::new(None, dir.to_owned(), devices.clone(), false),
            devices,
        );
        *party.lock() = Some(Active {
            id: "first".into(),
            ..Active::default()
        });
        party
    }

    pub(super) async fn test_host(dir: &std::path::Path) -> crate::RunningDaemon {
        burrata_engine::native_output::use_null_output_for_tests();
        let mut config = crate::DaemonConfig::new(dir.to_owned());
        config.secrets_file = Some(dir.join("test-secrets"));
        let host = crate::start(config).await.unwrap();
        host.service
            .party
            .start(
                &host.service.ctx,
                &json!({
                    "autoStart": false, "skipMode": "vote", "voteThreshold": 1
                }),
            )
            .await
            .unwrap();
        host
    }

    #[tokio::test]
    async fn owner_can_edit_running_party_and_defaults_independently() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let first = p.tool(ctx, "get_party", &json!({})).await.unwrap();
        let id = &first["partyId"];
        let change = json!({"partyId":id,"queueLimit":9,"lyrics":false,"shareLibrary":true});
        let view = p.tool(ctx, "set_party_settings", &change).await.unwrap();
        assert_eq!(view["defaults"], first["settings"]);
        assert_eq!(view["settings"]["queueLimit"], 9);
        let next = p
            .tool(
                ctx,
                "set_party_settings",
                &json!({"defaultsOnly":true,"queueLimit":7,"lyrics":true,"shareLibrary":false}),
            )
            .await
            .unwrap();
        assert_eq!(next["settings"], view["settings"]);
        let repeated = p.tool(ctx, "party_start", &json!({})).await.unwrap();
        assert_eq!(repeated["settings"], view["settings"]);
        assert!(!current_settings(ctx).lyrics);
        assert!(library_shared(&current_settings(ctx)));
        host.shutdown().await;
        let mut config = crate::DaemonConfig::new(dir.path().to_owned());
        config.secrets_file = Some(dir.path().join("test-secrets"));
        let host = crate::start(config).await.unwrap();
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let recovered = p.tool(ctx, "get_party", &json!({})).await.unwrap();
        assert_eq!(&recovered["partyId"], id);
        assert_eq!(recovered["settings"], view["settings"]);
        assert_eq!(recovered["defaults"], next["defaults"]);
        assert!(!current_settings(ctx).lyrics);
        assert!(library_shared(&current_settings(ctx)));
        p.tool(ctx, "party_end", &json!({})).await.unwrap();
        let restarted = p.tool(ctx, "party_start", &json!({})).await.unwrap();
        assert_eq!(restarted["settings"], next["defaults"]);
        assert!(current_settings(ctx).lyrics);
        assert!(!library_shared(&current_settings(ctx)));
        assert!(p.tool(ctx, "set_party_settings", &change).await.is_err());
        host.shutdown().await;
    }

    const STATION: &str = "rb:960e57c5-0601-11e8-ae97-52543be04c81";

    /// The owner tunes a directory station without saving it, then pauses. The `.invalid` name
    /// resolves nowhere, so no station audio is fetched.
    async fn tune_unsaved_station(host: &crate::RunningDaemon) {
        let station: burrata_core::radio_types::RadioStation = serde_json::from_value(json!({
            "id": STATION, "name": "Fixture", "provider": "radio_browser",
            "streamUrl": "https://stream.example.invalid/live", "sourceUrl": "",
        }))
        .unwrap();
        let playback = engine(&host.service.ctx).unwrap();
        playback.remember_directory_radio("desktop", [&station].into_iter());
        playback
            .execute_directory_radio(
                "desktop".into(),
                json!({"action": "play_directory_radio", "stationId": STATION}),
            )
            .await
            .unwrap();
        playback.execute(json!({"action": "pause"})).await.unwrap();
    }

    #[tokio::test]
    async fn only_the_owners_devices_resume_or_select_a_temporary_station() {
        burrata_engine::native_output::use_null_output_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().to_owned());
        config.secrets_file = Some(dir.path().join("test-secrets"));
        let host = crate::start(config).await.unwrap();
        tune_unsaved_station(&host).await;
        let (_, tablet) = host
            .devices
            .create("tablet", crate::tokens::Tier::Control)
            .unwrap();
        let (_, owner) = host
            .devices
            .create("laptop", crate::tokens::Tier::Manage)
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{}/v1/call", host.addr);
        let call = |token: &str, arguments: Value| {
            let request = http
                .post(&url)
                .bearer_auth(token)
                .json(&json!({"name": "playback_command", "arguments": {"command": arguments}}));
            async move { request.send().await.unwrap().text().await.unwrap() }
        };
        const REFUSAL: &str = "Only the owner can play this station.";
        let done = |body: &str| body.contains("\"isError\":false");

        for command in [
            json!({"action": "resume"}),
            json!({"action": "select", "index": 0}),
        ] {
            let body = call(&tablet, command.clone()).await;
            assert!(body.contains(REFUSAL), "{command}: {body}");
        }
        let body = call(&tablet, json!({"action": "pause"})).await;
        assert!(done(&body), "{body}");
        for command in [
            json!({"action": "resume"}),
            json!({"action": "pause"}),
            json!({"action": "select", "index": 0}),
            json!({"action": "pause"}),
        ] {
            let body = call(&owner, command.clone()).await;
            assert!(done(&body), "{command}: {body}");
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn the_windows_calls_open_a_temporary_station_as_the_owner() {
        burrata_engine::native_output::use_null_output_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().to_owned());
        config.secrets_file = Some(dir.path().join("test-secrets"));
        config.window_access = true;
        let host = crate::start(config).await.unwrap();
        tune_unsaved_station(&host).await;
        let (url, value) = burrata_service::discovery::read_window(dir.path()).unwrap();
        let (_, tablet) = host
            .devices
            .create("tablet", crate::tokens::Tier::Control)
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let call = |url: String, token: String, command: Value| {
            let request = http
                .post(url)
                .bearer_auth(token)
                .json(&json!({"name": "playback_command", "arguments": {"command": command}}));
            async move { request.send().await.unwrap().text().await.unwrap() }
        };
        let tune = json!({"action": "play_directory_radio", "stationId": STATION});
        let refused = call(
            format!("http://{}/v1/call", host.addr),
            tablet,
            tune.clone(),
        )
        .await;
        assert!(refused.contains("requires the owner"), "{refused}");
        for command in [
            json!({"action": "resume"}),
            json!({"action": "pause"}),
            json!({"action": "select", "index": 0}),
            tune,
            json!({"action": "pause"}),
        ] {
            let body = call(
                format!("{url}/v1/window/call"),
                value.expose().to_owned(),
                command.clone(),
            )
            .await;
            assert!(body.contains("\"isError\":false"), "{command}: {body}");
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_party_guest_cannot_stream_a_directory_station() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        tune_unsaved_station(&host).await;
        let party = &host.service.party;
        let ((_, session, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = http
            .get(format!("http://{}/v1/stream/radio:{STATION}", host.addr))
            .header("Cookie", format!("{}={session}", crate::web::COOKIE))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 403);
        let body = response.text().await.unwrap();
        assert!(body.contains("party queue only"), "{body}");
        host.shutdown().await;
    }

    fn test_track() -> Track {
        Track {
            id: "local:fixture".into(),
            provider: "local".into(),
            provider_id: "fixture".into(),
            title: "Fixture".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn starting_a_running_party_with_less_shared_ends_open_streams() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let party = &host.service.party;
        let ctx = &host.service.ctx;
        let share = |saved: bool| json!({"libraryAccess": {"savedLibrary": saved}});
        party.start(ctx, &share(true)).await.unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let open = host.devices.transfer_revision(&guest.id).unwrap();
        party.start(ctx, &share(true)).await.unwrap();
        assert_eq!(host.devices.transfer_revision(&guest.id), Some(open));
        party.start(ctx, &share(false)).await.unwrap();
        // What a stream waits on before it stops sending.
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            host.devices.wait_transfer_change(&guest.id, open),
        )
        .await
        .expect("the open stream ends");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn regression_first_stream_request_expires_idle_guest() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let party = &host.service.party;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for signed in [false, true] {
            for download in [false, true] {
                let ((guest, session, _), _) = party
                    .join(party.generation().as_deref(), None, None)
                    .unwrap();
                let path = if signed {
                    host.web
                        .signer()
                        .sign("local:missing", &guest.id, download, now_unix())
                } else if download {
                    "/v1/stream/local:missing/download".into()
                } else {
                    "/v1/stream/local:missing".into()
                };
                party
                    .lock()
                    .as_mut()
                    .unwrap()
                    .guests
                    .get_mut(&guest.id)
                    .unwrap()
                    .last_seen -= CONNECTED_WINDOW;
                let mut request = http.get(format!("http://{}{path}", host.addr));
                if !signed {
                    request = request.header("Cookie", format!("{}={session}", crate::web::COOKIE));
                }
                let status = request.send().await.unwrap().status();
                assert_eq!(status.as_u16(), if signed { 403 } else { 401 });
                assert!(host.devices.lookup(&guest.id).is_none());
            }
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn regression_deciding_vote_cannot_skip_the_next_occurrence() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let party = &service.party;
        let ctx = &service.ctx;
        let playback = engine(ctx).unwrap();
        playback
            .execute(json!({"action":"restore","tracks":vec![test_track();3]}))
            .await
            .unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let mut vote = std::pin::pin!(CALLER.scope(guest, party.vote_skip(ctx)));
        assert!(futures_util::poll!(&mut vote).is_pending());
        assert_eq!(party.lock().as_ref().unwrap().votes.len(), 1);
        playback.execute(json!({"action":"next"})).await.unwrap();
        assert_eq!(playback.queue_position().1, 1);
        let result = vote.await;
        assert_eq!(playback.queue_position().1, 1);
        assert!(result.is_err());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn guests_pause_only_when_the_host_allows_everyone_and_are_rate_limited() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let party = &service.party;
        let ctx = &service.ctx;
        let playback = engine(ctx).unwrap();
        playback
            .execute(json!({"action":"restore","tracks":vec![test_track();2]}))
            .await
            .unwrap();
        let ((guest, _, _), name) = party
            .join(party.generation().as_deref(), Some("Ann"), None)
            .unwrap();
        let pause = |paused: bool| {
            let guest = guest.clone();
            async move {
                CALLER
                    .scope(
                        guest,
                        party.tool(ctx, "party_set_paused", &json!({"paused": paused})),
                    )
                    .await
            }
        };
        // Default: only the host pauses.
        let denied = pause(true).await.unwrap_err();
        assert_eq!(denied.code, ErrorCode::PermissionDenied);
        assert_eq!(
            load_settings(ctx).unwrap().pause_control,
            PauseControl::Host
        );
        // The host opens it up.
        party
            .tool(
                ctx,
                "set_party_settings",
                &json!({"pauseControl": "everyone"}),
            )
            .await
            .unwrap();
        let paused = pause(true).await.unwrap();
        assert_eq!(paused["paused"], true);
        assert_eq!(playback.queue_position().2, "paused");
        // Rate limited right after.
        assert_eq!(pause(false).await.unwrap_err().code, ErrorCode::RateLimited);
        // Guests see who paused; resuming clears it.
        let view = CALLER
            .scope(
                guest.clone(),
                party.tool(ctx, "get_party_state", &json!({})),
            )
            .await
            .unwrap();
        assert_eq!(view["settings"]["pauseControl"], "everyone");
        assert_eq!(view["nowPlaying"]["pausedBy"], json!(name));
        party
            .lock()
            .as_mut()
            .unwrap()
            .guests
            .get_mut(&guest.id)
            .unwrap()
            .last_pause = None;
        assert_eq!(pause(false).await.unwrap()["paused"], false);
        assert_ne!(playback.queue_position().2, "paused");
        // Only party guests may call it; the host has the player.
        let host_call = party
            .tool(ctx, "party_set_paused", &json!({"paused": true}))
            .await
            .unwrap_err();
        assert_eq!(host_call.code, ErrorCode::TokenScopeDenied);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn resuming_an_ended_queue_does_not_claim_success() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let (party, ctx) = (&service.party, &service.ctx);
        let playback = engine(ctx).unwrap();
        playback
            .execute(json!({"action": "restore", "tracks": [test_track()], "finished": true}))
            .await
            .unwrap();
        assert_eq!(playback.queue_position().2, "ended");
        party
            .tool(
                ctx,
                "set_party_settings",
                &json!({"pauseControl": "everyone"}),
            )
            .await
            .unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let resumed = CALLER
            .scope(
                guest,
                party.tool(ctx, "party_set_paused", &json!({"paused": false})),
            )
            .await
            .unwrap_err();
        assert_eq!(resumed.message, "Nothing is playing");
        host.shutdown().await;
    }

    #[test]
    fn an_added_song_starts_after_the_queue_has_ended_but_not_after_a_stop_or_pause() {
        let queue = ["a".to_owned(), "b".to_owned()];
        assert_eq!(
            start_after_add(&[], 0, "idle", "new"),
            Some(
                json!({"action": "resume", "expectedEntryId": "new", "expectedStatus": "idle", "skipTemporary": true})
            )
        );
        assert_eq!(
            start_after_add(&queue, 1, "ended", "new"),
            Some(
                json!({"action": "next", "expectedEntryId": "b", "expectedStatus": "ended", "skipTemporary": true})
            )
        );
        for status in [
            "idle",
            "paused",
            "playing",
            "buffering",
            "resolving",
            "failed",
        ] {
            assert_eq!(start_after_add(&queue, 1, status, "new"), None, "{status}");
        }
        // A radio station has no queue: a paused one stays paused.
        assert_eq!(start_after_add(&[], 0, "paused", "new"), None);
    }

    #[tokio::test]
    async fn an_automatic_start_gives_way_to_a_host_command_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let playback = engine(&host.service.ctx).unwrap();
        playback
            .queue_tracks(vec![test_track(); 2], "append", "userQueued")
            .await
            .unwrap();
        let before = playback.queue_position();
        assert_eq!((before.1, before.2.as_str()), (0, "idle"));
        // The queue had ended when the guest added a song; the host has pressed Stop since.
        let mut start = start_after_add(&before.0[..1], 0, "ended", &before.0[1]).unwrap();
        start["unchangedSince"] = json!(playback.generation());
        let refused = playback.execute(start).await.unwrap_err();
        assert_eq!(refused, "Playback changed before this command");
        // The host has moved on to another item.
        let mut start = start_after_add(&[], 0, "idle", &before.0[1]).unwrap();
        start["unchangedSince"] = json!(playback.generation());
        assert!(playback.execute(start).await.is_err());
        // Stop while nothing plays yet leaves the item and the status as they were.
        let mut start = start_after_add(&[], 0, "idle", &before.0[0]).unwrap();
        start["unchangedSince"] = json!(playback.generation());
        playback.execute(json!({"action": "stop"})).await.unwrap();
        assert_eq!(playback.queue_position(), before);
        assert_eq!(playback.execute(start.clone()).await.unwrap_err(), refused);
        assert_eq!(playback.queue_position(), before);
        // Without a command in between the start is accepted.
        start["unchangedSince"] = json!(playback.generation());
        playback.execute(start).await.unwrap();
        assert_ne!(playback.queue_position().2, "idle");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn host_queued_tracks_show_as_host_to_guests_and_start_with_empty_clears_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let party = &service.party;
        let ctx = &service.ctx;
        let playback = engine(ctx).unwrap();
        playback
            .queue_tracks(vec![test_track(); 2], "append", "userQueued")
            .await
            .unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let view = CALLER
            .scope(guest, party.tool(ctx, "get_party_state", &json!({})))
            .await
            .unwrap();
        let queued: Vec<&Value> = view["queue"]
            .as_array()
            .unwrap()
            .iter()
            .chain(view["nowPlaying"].as_object().map(|_| &view["nowPlaying"]))
            .collect();
        assert!(!queued.is_empty());
        assert!(queued.iter().all(|item| item["addedBy"] == HOST_ADDER));
        // The host's own view keeps the raw adder (none).
        let host_view = party.tool(ctx, "get_party", &json!({})).await.unwrap();
        assert!(host_view["queue"][0]["addedBy"].is_null());
        // A running party keeps its queue even when asked to start empty.
        party
            .tool(ctx, "party_start", &json!({"startWith": "empty"}))
            .await
            .unwrap();
        assert_eq!(playback.queue_position().0.len(), 2);
        // A new party can start with an empty queue; invalid values are refused.
        party
            .tool(ctx, "party_end", &json!({"savePlaylist": false}))
            .await
            .unwrap();
        assert!(party
            .tool(ctx, "party_start", &json!({"startWith": "everything"}))
            .await
            .is_err());
        assert_eq!(playback.queue_position().0.len(), 2);
        party
            .tool(ctx, "party_start", &json!({"startWith": "empty"}))
            .await
            .unwrap();
        assert!(playback.queue_position().0.is_empty());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_song_only_a_guest_queued_streams_from_the_public_source() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let (party, ctx) = (&service.party, &service.ctx);
        // The host has its own copy, with a private title.
        let mut row = Track {
            id: "deezer:111".into(),
            provider: "deezer".into(),
            provider_id: "111".into(),
            title: "Public title".into(),
            ..Default::default()
        };
        ctx.store.cache_track(&row).unwrap();
        row.local_path = Some("/host/private.wav".into());
        ctx.store.save_track(&row).unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        CALLER
            .scope(
                guest.clone(),
                party.tool(ctx, "party_add_to_queue", &json!({"trackId": row.id})),
            )
            .await
            .unwrap();
        // Both the server queue and the guest's own stream follow the current party rule.
        assert!(ctx.store.is_guest_song(&row.id).unwrap());
        let mut settings = ctx.store.settings().unwrap();
        settings.ai_matching.enabled = true;
        ctx.store.save_settings(&settings).unwrap();
        let spend = |listener| {
            ctx.store
                .spend_playback_match(&row.id, "test", false, None, listener)
                .unwrap()
        };
        assert!(spend(None));
        assert!(spend(Some(&guest.id)));
        assert!(
            party.beats_allowed(&guest.id),
            "initially follows guest defaults"
        );
        party.set_settings(ctx, &json!({"beats":true})).unwrap();
        assert!(party.beats_allowed(&guest.id));
        assert!(!party.beats_allowed("unknown"));
        party.set_settings(ctx, &json!({"beats":false})).unwrap();
        assert!(!party.beats_allowed(&guest.id));
        party
            .set_settings(ctx, &json!({"aiMatching":false}))
            .unwrap();
        assert!(!spend(None));
        assert!(!spend(Some(&guest.id)));
        let devices = TokenStore::open(&dir.path().join("grants")).unwrap();
        let grant = |download| {
            crate::stream::authorize_stream(
                ctx,
                &devices,
                party,
                Some(&guest),
                "deezer:111",
                download,
                false,
            )
        };
        let stream = grant(false).await.unwrap();
        assert!(stream.public_only);
        assert!(stream.track.unwrap().local_path.is_none());
        assert!(matches!(
            grant(true).await,
            Err(crate::stream::Refused::NotAllowed)
        ));
        party.end(None, false).unwrap();
        party.start(ctx, &json!({})).await.unwrap();
        assert!(party.guest_only(ctx, "deezer:111"));
        // Once the host queues it too, it plays as before; so it does while the
        // library is shared.
        engine(ctx)
            .unwrap()
            .queue_tracks(vec![row.clone()], "append", "userQueued")
            .await
            .unwrap();
        assert!(!grant(false).await.unwrap().public_only);
        assert!(!party.guest_only(ctx, "deezer:111"));
        assert!(party.guest_only(ctx, "deezer:222"));
        party
            .tool(ctx, "set_party_settings", &json!({"shareLibrary": true}))
            .await
            .unwrap();
        // Sharing saved music reaches the host's copy of a saved song, not every cached one.
        assert!(party.guest_only(ctx, "deezer:222"));
        ctx.store
            .save_track(&Track {
                id: "deezer:222".into(),
                provider: "deezer".into(),
                provider_id: "222".into(),
                title: "Saved".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(!party.guest_only(ctx, "deezer:222"));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn party_lyrics_use_the_listing_and_leave_the_host_choice_alone() {
        use crate::remote_http::{call_response, RemoteState};
        use burrata_providers::{lyrics, lyrics_discovery};
        // The service runs handlers on the blocking pool. Carry the fixture
        // across that boundary just like the authenticated caller.
        static FIXTURE: burrata_service::handlers::TaskContext =
            burrata_service::handlers::TaskContext {
                capture: || {
                    lyrics::TEST_RECORD
                        .try_with(|row| Box::new(row.clone()) as Box<dyn std::any::Any + Send>)
                        .ok()
                },
                wrap: |value, work| {
                    let row = value.downcast::<(String, lyrics::ApiRecord)>().unwrap();
                    Box::pin(lyrics::TEST_RECORD.scope(*row, work))
                },
            };
        burrata_service::handlers::register_task_context(&FIXTURE);
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let ((member, session, _), _) = p.join(p.generation().as_deref(), None, None).unwrap();
        let remote = RemoteState::new(
            host.service.clone(),
            host.devices.clone(),
            crate::remote::RemotePolicy {
                remote_manage: false,
            },
            host.web.signer(),
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("host", "localhost".parse().unwrap());
        headers.insert("origin", "https://localhost".parse().unwrap());
        headers.insert("x-burrata-request", "1".parse().unwrap());
        headers.insert(
            "cookie",
            format!("{}={session}", crate::web::COOKIE).parse().unwrap(),
        );
        let track = Track {
            id: "deezer:123".into(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            title: "Fixture Song".into(),
            artist: "Fixture Artist".into(),
            album: Some("Fixture Album".into()),
            duration_seconds: Some(180.0),
            ..Default::default()
        };
        ctx.store.cache_track(&track).unwrap();
        let visible = json!({"trackName":track.title,"artistName":track.artist,
            "albumName":track.album,"durationSeconds":track.duration_seconds});
        let (scope, _, _) = lyrics_discovery::context(
            &Value::Null,
            Some(serde_json::from_value(visible.clone()).unwrap()),
        )
        .unwrap();
        let record = lyrics::ApiRecord {
            track_name: track.title.clone(),
            artist_name: track.artist.clone(),
            album_name: track.album.clone(),
            duration: 180.,
            instrumental: false,
            synced_lyrics: None,
            plain_lyrics: Some("Public fixture".into()),
        };
        let mut forged = json!({"trackId":track.id,"trackName":"Other Song","artistName":"Other Artist",
            "albumName":"Other Album","durationSeconds":321.0});
        for name in [
            "get_lyrics",
            "search_lyric_candidates",
            "select_lyric_candidate",
        ] {
            // Exercise the public catalog, the guest-visible queue and a shared
            // library listing, each with the same forged metadata.
            if name == "search_lyric_candidates" {
                let queued = Track {
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    duration_seconds: track.duration_seconds,
                    album: track.album.clone(),
                    ..test_track()
                };
                forged["trackId"] = json!(queued.id);
                engine(ctx)
                    .unwrap()
                    .execute(json!({"action":"restore","tracks":[queued]}))
                    .await
                    .unwrap();
            } else if name == "select_lyric_candidate" {
                let shared = Track {
                    id: "local:shared".into(),
                    provider: "local".into(),
                    provider_id: "shared".into(),
                    ..track.clone()
                };
                ctx.store.save_track(&shared).unwrap();
                p.tool(ctx, "set_party_settings", &json!({"shareLibrary":true}))
                    .await
                    .unwrap();
                forged["trackId"] = json!(shared.id);
            }
            let mut host_track = visible.clone();
            host_track["trackId"] = forged["trackId"].clone();
            let (host_scope, _, _) = lyrics_discovery::context(
                &Value::Null,
                Some(serde_json::from_value(host_track).unwrap()),
            )
            .unwrap();
            let key = format!("lyrics.choice.v1.{host_scope}");
            let choice = json!({"provider":"pasted","text":"Private host fixture"});
            ctx.store.set_json_preference(&key, &choice).unwrap();
            let mut args = json!({"visibleTrack":forged});
            if name == "select_lyric_candidate" {
                args["candidateId"] = json!("42");
                args["scopeId"] = json!(scope);
            }
            if name == "get_lyrics" {
                let mut radio = args.clone();
                radio["visibleTrack"]["radio"] = json!(true);
                radio["visibleTrack"]["durationSeconds"] = json!(0);
                let call = serde_json::from_value(json!({"name":name,"arguments":radio})).unwrap();
                let (_, axum::Json(reply)) = lyrics::TEST_RECORD
                    .scope(
                        ("42".into(), record.clone()),
                        call_response(&remote, &headers, Ok(axum::Json(call)), false),
                    )
                    .await;
                assert_eq!(reply["isError"], true, "{reply}");
                assert!(reply.to_string().contains("TOKEN_SCOPE_DENIED"), "{reply}");
            }
            let call = serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
            let (_, axum::Json(reply)) = lyrics::TEST_RECORD
                .scope(
                    ("42".into(), record.clone()),
                    call_response(&remote, &headers, Ok(axum::Json(call)), false),
                )
                .await;
            assert_eq!(reply["isError"], false, "{name}: {reply}");
            let result = &reply["structuredContent"]["result"];
            if name != "get_lyrics" {
                assert_eq!(result["scopeId"], scope);
                assert_eq!(result["candidates"][0]["id"], "42");
                assert_eq!(result["candidates"][0]["automaticMatch"], true);
            }
            if name != "search_lyric_candidates" {
                assert_eq!(result["plainLyrics"], "Public fixture");
                assert_eq!(result["match"]["durationDeltaSeconds"], 0.0);
            }
            assert!(ctx
                .store
                .get_json_preference(&format!("lyrics.choice.v1.{scope}"))
                .unwrap()
                .is_none());
            assert_eq!(
                ctx.store.get_json_preference(&key).unwrap().as_ref(),
                Some(&choice)
            );
        }

        p.tool(ctx, "set_party_settings", &json!({"shareLibrary":false}))
            .await
            .unwrap();
        let request = async |name: &str, arguments: Value| {
            let call = serde_json::from_value(json!({"name":name,"arguments":arguments})).unwrap();
            let (_, axum::Json(reply)) = lyrics::TEST_RECORD
                .scope(
                    ("42".into(), record.clone()),
                    call_response(&remote, &headers, Ok(axum::Json(call)), false),
                )
                .await;
            assert_eq!(reply["isError"], false, "{name}: {reply}");
            reply["structuredContent"]["result"].clone()
        };

        // The public listing has no length, but this particular occurrence has
        // an engine duration. The request's forged duration must not be used.
        let short = Track {
            id: "deezer:456".into(),
            provider_id: "456".into(),
            duration_seconds: None,
            ..track.clone()
        };
        empty_queue(engine(ctx).unwrap()).await.unwrap();
        ctx.store.cache_track(&short).unwrap();
        let playing = Track {
            duration_seconds: Some(180.),
            ..short.clone()
        };
        engine(ctx)
            .unwrap()
            .execute(json!({"action":"restore","tracks":[playing]}))
            .await
            .unwrap();
        let entry = engine(ctx).unwrap().queue_position().0[0].clone();
        p.lock().as_mut().unwrap().earlier.insert(entry);
        forged["trackId"] = json!(short.id);
        let state = request("get_party_state", json!({})).await;
        assert_eq!(state["nowPlaying"]["track"]["id"], short.id);
        assert!(state["nowPlaying"]["track"]["durationSeconds"].is_null());
        assert_eq!(state["nowPlaying"]["duration"], 180.0);
        let candidates = request("search_lyric_candidates", json!({"visibleTrack":forged})).await;
        assert_eq!(candidates["scopeId"], scope);
        assert_eq!(candidates["candidates"][0]["automaticMatch"], true);

        // Exercise authenticated search, queue addition and lyrics together.
        // Only the provider page and the playback clock are synthetic.
        let mut previous = None;
        for number in ["781", "782"] {
            let result = Track {
                id: format!("deezer:{number}"),
                provider_id: number.into(),
                ..track.clone()
            };
            assert!(ctx.store.get_track(&result.id).unwrap().is_none());
            if previous.is_some() {
                ctx.store
                    .save_track(&Track {
                        title: "Private host edit".into(),
                        duration_seconds: Some(310.),
                        ..result.clone()
                    })
                    .unwrap();
            }
            let cursor =
                burrata_providers::discovery::buffered_track_cursor("Fixture", result.clone());
            let search = json!({"query":"Fixture","sourceIds":["deezer"],"kinds":["track"],"cursor":cursor,"limit":10});
            let page = request("search_source", search).await;
            let id = &page["results"][0]["track"]["id"];
            assert_eq!(id, &json!(result.id));
            forged["trackId"] = id.clone();
            let args = json!({"visibleTrack":forged});
            let before = request("get_lyrics", args.clone()).await;
            assert_eq!(before["plainLyrics"], "Public fixture");
            assert_eq!(before["match"]["durationDeltaSeconds"], 0.0);
            if let Some(other) = previous {
                assert_eq!(before, other);
            }
            previous = Some(before.clone());
            {
                let mut state = p.lock();
                let active = state.as_mut().unwrap();
                active.speaker = Some(member.id.clone());
                active.rules.rate_limit_seconds = 0;
                active.output = Some(output::Output {
                    rows: (0..QUEUE_PAGE + 2)
                        .map(|i| json!({"entryId":format!("old-{i}"),"track":track}))
                        .collect(),
                    ..Default::default()
                });
            }
            let added = request("party_add_to_queue", json!({"trackId":id})).await;
            assert_eq!(added["added"], true);
            let waiting = request("get_party_state", json!({})).await;
            assert!(waiting["queueTotal"].as_u64().unwrap() > QUEUE_PAGE as u64);
            assert!(!waiting["queue"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["entryId"] == added["entryId"]));
            assert_eq!(request("get_lyrics", args.clone()).await, before);
            {
                let mut state = p.lock();
                let active = state.as_mut().unwrap();
                for i in 0..QUEUE_PAGE + 2 {
                    active.remove_remote(ctx, &format!("old-{i}")).unwrap();
                }
            }
            let live = request("get_party_state", json!({})).await;
            assert_eq!(live["status"], "playing");
            assert_eq!(live["nowPlaying"]["entryId"], added["entryId"]);
            assert_eq!(request("get_lyrics", args).await, before);
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn full_guest_history_is_reused_until_the_playlist_grant_changes() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let party = &host.service.party;
        let ctx = &host.service.ctx;
        let a = ctx.store.create_collection("A").unwrap().id;
        let b = ctx.store.create_collection("B").unwrap().id;
        ctx.store
            .replace_playlist_entries(&a, &[test_track()])
            .unwrap();
        let share =
            |id: &str| json!({"libraryAccess":{"playlists":{"mode":"selected","playlists":[id]}}});
        party.set_settings(ctx, &share(&a)).unwrap();
        {
            let mut state = party.lock();
            let active = state.as_mut().unwrap();
            for n in 0..LOG_LIMIT {
                active.log.push(Logged {
                    entry_id: n.to_string(),
                    track_id: test_track().id,
                    title: "Private title".into(),
                    artist: String::new(),
                    added_by: Some("Ann".into()),
                });
            }
        }
        let first = party.guest_view(ctx).unwrap();
        assert_eq!(first["history"][0]["title"], "Private title");
        assert_eq!(first["history"].as_array().unwrap().len(), LOG_LIMIT);
        let projected = || party.lock().as_ref().unwrap().history_rows_projected;
        assert_eq!(projected(), LOG_LIMIT);
        assert_eq!(party.guest_view(ctx).unwrap()["history"], first["history"]);
        assert_eq!(projected(), LOG_LIMIT);
        party.set_settings(ctx, &share(&b)).unwrap();
        let next = party.guest_view(ctx).unwrap();
        assert_ne!(next["grantRevision"], first["grantRevision"]);
        assert_ne!(next["history"][0]["title"], "Private title");
        ctx.store
            .replace_playlist_entries(&b, &[test_track()])
            .unwrap();
        assert_eq!(
            party.guest_view(ctx).unwrap()["history"][0]["title"],
            "Private title"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn in_flight_party_reads_lose_their_grant() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let party = &host.service.party;
        let ctx = &host.service.ctx;
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let read = party.guard_read(&guest.id, async {
            party
                .tool(ctx, "set_party_settings", &json!({"lyrics":false}))
                .await?;
            Ok(json!("old lyrics"))
        });
        assert_eq!(read.await.unwrap_err().code, ErrorCode::TokenScopeDenied);
        {
            let pending = party.guard_read(&guest.id, std::future::pending());
            tokio::pin!(pending);
            assert!(futures_util::poll!(&mut pending).is_pending());
            party
                .set_settings(ctx, &json!({"catalogPages":false}))
                .unwrap();
            assert!(matches!(
                futures_util::poll!(&mut pending),
                std::task::Poll::Ready(Err(_))
            ));
        }
        let read = party.guard_read(&guest.id, async {
            party.bound()?.devices.revoke_id(&guest.id).unwrap();
            Ok(json!("old page"))
        });
        assert!(read.await.is_err());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_guest_cannot_add_a_private_host_track_by_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let (party, ctx) = (&service.party, &service.ctx);
        let row = Track {
            id: "local:private".into(),
            provider: "local".into(),
            provider_id: "private".into(),
            title: "Private title".into(),
            local_path: Some("/host/private.wav".into()),
            ..Default::default()
        };
        ctx.store.save_track(&row).unwrap();
        let ((guest, _, _), _) = party
            .join(party.generation().as_deref(), None, None)
            .unwrap();
        let add = |id: &'static str| {
            CALLER.scope(guest.clone(), async move {
                party
                    .tool(ctx, "party_add_to_queue", &json!({"trackId": id}))
                    .await
            })
        };
        let station = Track {
            id: "radio:station".into(),
            provider: "radio".into(),
            provider_id: "station".into(),
            title: "Station".into(),
            ..Default::default()
        };
        ctx.store.save_track(&station).unwrap();
        party
            .set_settings(ctx, &json!({"shareLibrary":true}))
            .unwrap();
        assert!(party_shares(
            ctx,
            &party.read_rules(&guest.id).unwrap(),
            &station.id
        ));
        assert!(add("radio:station").await.is_err());
        party
            .set_settings(ctx, &json!({"shareLibrary":false}))
            .unwrap();
        let private = add("local:private").await.unwrap_err();
        let unknown = add("local:unknown").await.unwrap_err();
        assert_eq!(
            (private.code, private.message),
            (unknown.code, unknown.message)
        );
        engine(ctx)
            .unwrap()
            .queue_tracks(vec![row], "append", "userQueued")
            .await
            .unwrap();
        let queued = add("local:private").await.unwrap_err();
        let unknown = add("local:unknown").await.unwrap_err();
        assert_eq!(
            (queued.code, queued.message),
            (unknown.code, unknown.message)
        );
        // Shared library: the same track may be added.
        party
            .tool(ctx, "set_party_settings", &json!({"shareLibrary": true}))
            .await
            .unwrap();
        add("local:private").await.unwrap();
        host.shutdown().await;
    }

    #[test]
    fn pause_control_setting_is_validated_and_defaults_to_host() {
        let mut s = PartySettings::default();
        assert_eq!(s.pause_control, PauseControl::Host);
        s.apply(json!({"pauseControl": "everyone"}).as_object().unwrap())
            .unwrap();
        assert_eq!(s.pause_control, PauseControl::Everyone);
        assert_eq!(s.guest_view(2, "x", json!({}))["pauseControl"], "everyone");
        assert!(s
            .apply(json!({"pauseControl": "nobody"}).as_object().unwrap())
            .is_err());
        assert!(s
            .apply(json!({"pauseControl": true}).as_object().unwrap())
            .is_err());
    }

    #[tokio::test]
    async fn regression_removing_idle_head_deletes_without_starting() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let ctx = &host.service.ctx;
        let playback = engine(ctx).unwrap();
        playback
            .queue_tracks(vec![test_track(); 2], "append", "userQueued")
            .await
            .unwrap();
        let entries = playback.queue_position().0;
        assert_eq!(entries.len(), 2);
        for (i, entry) in entries.iter().enumerate() {
            host.service
                .party
                .remove_item(ctx, &json!({"entryId":entry}))
                .await
                .unwrap();
            assert_eq!(
                playback.queue_position(),
                (entries[i + 1..].to_vec(), 0, "idle".into())
            );
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn regression_pending_moderation_cannot_cross_party_turnover() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let service = host.service.clone();
        let party = &service.party;
        let ctx = &service.ctx;
        let playback = engine(ctx).unwrap();
        playback
            .queue_tracks(vec![test_track(); 2], "append", "userQueued")
            .await
            .unwrap();
        let before = playback.queue_position();
        let gate = party.gate.lock().await;
        let empty = json!({});
        let args = json!({"entryId":before.0[1]});
        let mut end = std::pin::pin!(party.tool(ctx, "party_end", &empty));
        let mut start = std::pin::pin!(party.tool(ctx, "party_start", &empty));
        let mut remove = std::pin::pin!(party.tool(ctx, "party_remove_queue_item", &args));
        assert!(futures_util::poll!(&mut end).is_pending());
        assert!(futures_util::poll!(&mut start).is_pending());
        assert!(futures_util::poll!(&mut remove).is_pending());
        drop(gate);
        end.await.unwrap();
        start.await.unwrap();
        assert!(remove.await.is_err());
        assert_eq!(playback.queue_position(), before);
        host.shutdown().await;
    }

    #[test]
    fn redeemed_link_cannot_register_after_party_turnover() {
        let dir = tempfile::tempdir().unwrap();
        let party = fixture(dir.path());
        let bound = party.bound().unwrap();
        let (code, _) = bound.web.invites.issue(Role::Party, LINK_TTL, true);
        let generation = party.generation();
        assert!(matches!(bound.web.invites.redeem(&code), Ok(Role::Party)));
        let ((guest, _, _), _) = party.join(generation.as_deref(), None, None).unwrap();
        party.end(None, false).unwrap();
        *party.lock() = Some(Active {
            id: "second".into(),
            ..Active::default()
        });
        assert!(bound.web.invites.redeem(&code).is_err());
        assert!(!party.touch(&guest.id));
        assert!(party.join(generation.as_deref(), None, None).is_err());
        assert!(bound.devices.list().unwrap().is_empty());
        assert!(party.join(Some("second"), None, None).is_ok());
    }

    #[test]
    fn idle_and_revoked_guests_release_slots_and_votes_but_keep_attribution() {
        let dir = tempfile::tempdir().unwrap();
        let party = fixture(dir.path());
        let join = || {
            let ((device, _, _), _) = party.join(Some("first"), None, None).unwrap();
            device
        };
        let idle = join();
        let revoked = join();
        let live = join();
        {
            let mut state = party.lock();
            let active = state.as_mut().unwrap();
            active.guests.get_mut(&idle.id).unwrap().last_seen -= CONNECTED_WINDOW;
            active.votes.extend(active.guests.keys().cloned());
            active.items.insert(
                "entry".into(),
                Item {
                    device_id: idle.id.clone(),
                    name: "Ann".into(),
                },
            );
        }
        let devices = &party.bound().unwrap().devices;
        devices.revoke(&revoked.id).unwrap();
        assert!(!party.touch(&idle.id));
        assert!(devices.lookup(&idle.id).is_none());
        join();
        assert_eq!(party.guest_count(), 2);
        let state = party.lock();
        let active = state.as_ref().unwrap();
        assert_eq!(active.votes, HashSet::from([live.id]));
        assert_eq!(active.items["entry"].name, "Ann");
    }

    fn settings() -> PartySettings {
        PartySettings::default()
    }

    #[test]
    fn up_next_counts_only_upcoming_tracks() {
        // Five queued, the third playing: two are still to come.
        assert_eq!(upcoming_total(5, 2, true), 2);
        // Idle at the third entry: it and the rest are all still to come.
        assert_eq!(upcoming_total(5, 2, false), 3);
        // The last one playing: nothing is next; never underflows.
        assert_eq!(upcoming_total(5, 4, true), 0);
        assert_eq!(upcoming_total(0, 0, false), 0);
    }

    #[tokio::test]
    async fn previous_does_not_make_the_501st_start_removable() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let ((guest, _, _), _) = p.join(Some(&id), Some("Ann"), None).unwrap();
        let playback = engine(ctx).unwrap();
        playback
            .execute(json!({"action":"restore","index":1,"tracks":vec![test_track();2]}))
            .await
            .unwrap();
        let entries = playback.queue_position().0;
        assert_eq!(playback.queue_position().1, 1);
        let revision = {
            let mut state = p.lock();
            let active = state.as_mut().unwrap();
            active.items.insert(
                entries[1].clone(),
                Item {
                    device_id: guest.id.clone(),
                    name: "Ann".into(),
                },
            );
            let track = json!(test_track());
            for n in 0..LOG_LIMIT {
                active.played(&entries[0], Some(format!("play-{n}")), &track);
            }
            assert_eq!(active.history().len(), LOG_LIMIT);
            active.played(&entries[1], Some("last".into()), &track);
            assert_eq!(active.history().len(), LOG_LIMIT);
            *active = serde_json::from_value(json!(&*active)).unwrap();
            active.revision
        };
        playback
            .execute(json!({"action":"previous"}))
            .await
            .unwrap();
        assert_eq!(playback.queue_position().1, 0);
        let args =
            json!({"action":"removeOwn","partyId":id,"revision":revision,"entryId":entries[1]});
        assert!(CALLER
            .scope(guest, p.tool(ctx, "party_control", &args))
            .await
            .is_err());
        assert_eq!(playback.queue_position().0, entries);
        host.shutdown().await;
    }

    #[test]
    fn separate_sessions_repeat_an_entry_but_restoring_it_does_not() {
        let mut party = Active::default();
        let track = json!({"id":"t1","title":"Song"});
        assert!(party.played("e1", Some("first".into()), &track));
        assert!(!party.played("e1", Some("first".into()), &track));
        assert!(party.played("e1", Some("repeat".into()), &track));
        let mut restored: Active = serde_json::from_value(json!(party)).unwrap();
        assert!(!restored.played("e1", Some("resumed".into()), &track));
        assert!(restored.played("e2", Some("requeued".into()), &track));
        assert_eq!(restored.history().len(), 3);
        assert_eq!(date_text(0), "1970-01-01");
    }

    #[test]
    fn host_name_is_trimmed_bounded_and_defaults_from_the_machine() {
        let mut s = settings();
        assert_eq!(s.display_name("Studio"), "Studio's party");
        let patch = json!({"hostName": "  Lena's party "});
        s.apply(patch.as_object().unwrap()).unwrap();
        assert_eq!(s.display_name("Studio"), "Lena's party");
        assert_eq!(
            s.guest_view(2, "Studio", json!({}))["hostName"],
            "Lena's party"
        );
        let long = json!({"hostName": "x".repeat(41)});
        assert!(s.apply(long.as_object().unwrap()).is_err());
        let bad = json!({"hostName": 5});
        assert!(s.apply(bad.as_object().unwrap()).is_err());
    }

    #[test]
    fn defaults_match_the_spec() {
        let s = settings();
        assert!(!s.allow_play_next);
        assert_eq!(s.queue_limit, 3);
        assert_eq!(s.rate_limit_seconds, 20);
        assert_eq!(s.skip_mode, SkipMode::Vote);
        assert!(!s.explicit_filter);
        assert!(
            !library_shared(&s),
            "guests search online only until the host shares the library"
        );
    }

    #[test]
    fn library_reads_are_refused_to_party_guests_unless_shared() {
        let mut s = settings();
        assert!(check_library_access(&s, true, "search_library").is_err());
        assert!(check_library_access(&s, true, "list_tracks_page").is_err());
        assert!(
            check_library_access(&s, true, "search_source").is_ok(),
            "online search stays open"
        );
        assert!(
            check_library_access(&s, false, "search_library").is_ok(),
            "only party guests are restricted"
        );
        s.library_access.saved_library = true;
        assert!(check_library_access(&s, true, "search_library").is_ok());
    }

    #[test]
    fn party_guest_search_source_rules() {
        let mut s = settings();
        let ok = |s: &PartySettings, v: Value| check_guest_search_source(s, &v).is_ok();
        assert!(ok(&s, json!({"sourceIds":["youtube","deezer"]})));
        assert!(
            !ok(&s, json!({"sourceIds":["library"]})),
            "library not shared"
        );
        assert!(!ok(&s, json!({"sourceIds":["spotify"]})));
        assert!(!ok(&s, json!({"sourceIds":["soulseek"]})));
        assert!(!ok(&s, json!({"sourceIds":["youtube","spotify"]})));
        assert!(!ok(&s, json!({})), "sources must be named");
        assert!(!ok(&s, json!({"sourceIds":["youtube"],"searchId":"x"})));
        s.library_access.saved_library = true;
        assert!(ok(&s, json!({"sourceIds":["library","youtube"]})));
        assert!(!ok(&s, json!({"sourceIds":["soulseek"]})));
    }

    #[test]
    fn queue_limit_blocks_the_fourth_pending_track() {
        let s = settings();
        assert_eq!(check_add(&s, 2, None, false, false), Ok(()));
        assert_eq!(
            check_add(&s, 3, None, false, false),
            Err(Refusal::QueueFull { limit: 3 })
        );
    }

    #[test]
    fn rate_limit_counts_down_and_rounds_up() {
        let s = settings();
        assert_eq!(
            check_add(&s, 0, Some(Duration::from_secs(8)), false, false),
            Err(Refusal::RateLimited { retry_after: 12 })
        );
        assert_eq!(
            check_add(&s, 0, Some(Duration::from_millis(19_200)), false, false),
            Err(Refusal::RateLimited { retry_after: 1 })
        );
        assert_eq!(
            check_add(&s, 0, Some(Duration::from_secs(20)), false, false),
            Ok(())
        );
        let off = PartySettings {
            rate_limit_seconds: 0,
            ..settings()
        };
        assert_eq!(
            check_add(&off, 0, Some(Duration::ZERO), false, false),
            Ok(())
        );
    }

    #[test]
    fn play_next_and_explicit_follow_the_host_switches() {
        let mut s = settings();
        assert_eq!(
            check_add(&s, 0, None, true, false),
            Err(Refusal::PlayNextOff)
        );
        s.allow_play_next = true;
        assert_eq!(check_add(&s, 0, None, true, false), Ok(()));
        assert_eq!(check_add(&s, 0, None, false, true), Ok(()));
        s.explicit_filter = true;
        assert_eq!(check_add(&s, 0, None, false, true), Err(Refusal::Explicit));
    }

    #[tokio::test]
    async fn single_vote_changes_with_membership_and_saved_setting() {
        assert!(
            serde_json::from_value::<PartySettings>(json!({}))
                .unwrap()
                .single_guest_skip
        );
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let join = || p.join(p.generation().as_deref(), None, None).unwrap().0 .0;
        let guest = join();
        engine(ctx)
            .unwrap()
            .execute(json!({"action":"restore","tracks":vec![test_track();3]}))
            .await
            .unwrap();
        p.set_settings(ctx, &json!({"singleGuestSkip":false,"voteThreshold":null}))
            .unwrap();
        assert_eq!(
            CALLER.scope(guest.clone(), p.vote_skip(ctx)).await.unwrap()["skipped"],
            false
        );
        p.set_settings(ctx, &json!({"singleGuestSkip":true}))
            .unwrap();
        assert_eq!(
            CALLER.scope(guest, p.vote_skip(ctx)).await.unwrap()["skipped"],
            true
        );
        let _second = join();
        assert_eq!(p.host_view(ctx).unwrap()["skip"]["needed"], 2);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn names_are_distinct_and_ownership_is_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let join = |name| p.join(p.generation().as_deref(), Some(name), None);
        assert!(join(" hOsT ").is_err());
        assert!(join("Host\u{200b}").is_err());
        assert!(join("S\u{202e}er\u{200d}ver").is_err());
        assert_eq!(join("می\u{200c}نا").unwrap().1, "می\u{200c}نا");
        assert_eq!(join("مینا").unwrap().1, "مینا (2)");
        assert_eq!(join("👩‍💻").unwrap().1, "👩‍💻");
        let ((one, _, _), first) = join("Ann").unwrap();
        let ((two, _, _), second) = join("Ann").unwrap();
        assert_ne!(first, second);
        assert_eq!(join("Ann\u{200b}").unwrap().1, "Ann (3)");
        assert!(CALLER
            .scope(two.clone(), p.rename_self(&json!({"name":"Ho\u{2066}st"})))
            .await
            .is_err());
        assert!(CALLER
            .scope(two.clone(), p.rename_self(&json!({"name":"Host"})))
            .await
            .is_err());
        engine(ctx)
            .unwrap()
            .execute(json!({"action":"restore","tracks":vec![test_track();2]}))
            .await
            .unwrap();
        let entry = engine(ctx).unwrap().queue_position().0[1].clone();
        p.lock().as_mut().unwrap().items.insert(
            entry,
            Item {
                device_id: one.id.clone(),
                name: first,
            },
        );
        for (device, own) in [(one, true), (two, false)] {
            let view = CALLER
                .scope(device, async { p.guest_view(ctx).unwrap() })
                .await;
            assert_eq!(view["queue"][0]["own"], own);
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn browser_host_controls_native_party_without_becoming_speaker() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let guest = p.join(Some(&id), None, None).unwrap().0 .0;
        p.control(
            None,
            &json!({"action":"give","target":guest.id,"partyId":id,"revision":0}),
        )
        .unwrap();
        let playback = engine(ctx).unwrap();
        playback
            .execute(json!({"action":"restore","tracks":vec![test_track();3]}))
            .await
            .unwrap();
        let entries = playback.queue_position().0;
        for (revision, action, at) in [(1, "pause", 0), (2, "drop", 2), (3, "drop", 0)] {
            CALLER.scope(guest.clone(),p.tool(ctx,"party_control",&json!({"partyId":id,"revision":revision,"action":action,"entryId":entries[at],"paused":true}))).await.unwrap();
        }
        assert_eq!(playback.queue_position().0.len(), 2);
        assert_eq!(playback.queue_position().1, 1);
        assert_eq!(
            p.lock().as_ref().unwrap().speaker.as_deref(),
            Some("server")
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn no_party_answer_names_the_owners_temporary_station() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let p = &host.service.party;
        let ctx = &host.service.ctx;
        let id = p.generation().unwrap();
        let guest = p.join(Some(&id), None, None).unwrap().0 .0;
        let playback = engine(ctx).unwrap();
        let station: burrata_core::radio_types::RadioStation = serde_json::from_value(json!({
            "id":"rb:960e57c5-0601-11e8-ae97-52543be04c81","name":"Harbour Jazz",
            "streamUrl":"https://stream.example.invalid/live","sourceUrl":"",
            "provider":"radio_browser","isCustom":false
        }))
        .unwrap();
        playback.remember_directory_radio("desktop", [station.clone()].iter());
        // The name never resolves, so nothing is fetched; the row is the station either way.
        playback
            .execute_directory_radio(
                "desktop".into(),
                json!({"action":"play_directory_radio","stationId":station.id}),
            )
            .await
            .unwrap();
        playback
            .execute(json!({"action":"queue","mode":"append","tracks":[test_track()]}))
            .await
            .unwrap();
        for shared in [false, true] {
            p.tool(
                ctx,
                "set_party_settings",
                &json!({"partyId":id,"shareLibrary":shared}),
            )
            .await
            .unwrap();
            for (offset, limit) in [(0, 50), (0, 1)] {
                let mut answer = playback.snapshot_page(offset, limit);
                CALLER
                    .scope(guest.clone(), async {
                        p.redact_for_guest(ctx, &mut answer)
                    })
                    .await;
                let text = answer.to_string();
                assert!(!text.contains("Harbour Jazz"), "shared {shared}: {text}");
                assert!(!text.contains("960e57c5"), "shared {shared}: {text}");
            }
            let view = CALLER
                .scope(guest.clone(), p.tool(ctx, "get_party_state", &json!({})))
                .await
                .unwrap();
            assert!(!view.to_string().contains("Harbour Jazz"), "{view}");
            assert!(playback.paused_party_queue("station").is_none());
        }
        host.shutdown().await;
    }

    /// A browser's saved queue and an offer to another device keep a directory station only once
    /// it is saved, also when the row carries no mark, and also for rows stored earlier.
    #[tokio::test]
    async fn a_browser_session_keeps_only_saved_stations() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path()).await;
        let ctx = &host.service.ctx;
        let call = |name: &'static str, args: Value| async move {
            burrata_service::handlers::call(ctx, name, args)
                .await
                .unwrap()
        };
        let id = "rb:960e57c5-0601-11e8-ae97-52543be04c81";
        let station = json!({"id":format!("radio:{id}"),"provider":"radio","providerId":id,
            "title":"Harbour Jazz","artist":"Internet radio"});
        let mut marked = station.clone();
        marked["provenance"] = json!({"temporaryRadio":true});
        let song = serde_json::to_value(test_track()).unwrap();
        let queued = |result: &Value| -> Vec<String> {
            result["session"]["queue"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect()
        };
        let save = |rows: Vec<Value>| {
            call(
                "session_save",
                json!({"deviceId":"tab","session":{"queue":rows,"index":1,"position":30,"queueRef":"a"}}),
            )
        };
        let read = || call("session_get", json!({"deviceId":"tab"}));
        for row in [&station, &marked] {
            let saved = save(vec![row.clone(), song.clone()]).await;
            assert!(saved["positionUpdates"] != true, "{saved}");
            let stored = read().await;
            assert_eq!(queued(&stored), ["local:fixture"]);
            assert_eq!(stored["session"]["index"], 0);
            // Positions counted the dropped row, so the queue has to come again.
            let update = call(
                "session_save",
                json!({"deviceId":"tab","session":{"index":1,"position":31,"queueRef":"a"}}),
            )
            .await;
            assert_eq!(update["needQueue"], true);
        }
        // A row an earlier version stored is not handed out.
        ctx.store
            .change_json_preferences(
                &[(
                    "clientSessionQueue.v2.tab".into(),
                    json!([station.clone(), song.clone()]),
                )],
                &[],
            )
            .unwrap();
        assert_eq!(queued(&read().await), ["local:fixture"]);
        // Saved, it is the owner's like any other row; unsaved again, it goes.
        let radio: burrata_core::radio_types::RadioStation = serde_json::from_value(json!({
            "id":id,"name":"Harbour Jazz","streamUrl":"https://stream.example.invalid/live",
            "sourceUrl":"","provider":"radio_browser","isCustom":false
        }))
        .unwrap();
        burrata_providers::radio::add_radio_station(radio, &ctx.store).unwrap();
        save(vec![station.clone(), song.clone()]).await;
        assert_eq!(queued(&read().await).len(), 2);
        burrata_providers::radio::remove_radio_station(id.into(), &ctx.store).unwrap();
        assert_eq!(queued(&read().await), ["local:fixture"]);
        host.shutdown().await;
    }

    #[test]
    fn vote_threshold_is_majority_with_a_minimum_of_two() {
        let s = PartySettings {
            single_guest_skip: false,
            ..settings()
        };
        assert_eq!(votes_needed(&s, 0), 2);
        assert_eq!(votes_needed(&s, 1), 2);
        assert_eq!(votes_needed(&s, 2), 2);
        assert_eq!(votes_needed(&s, 3), 2);
        assert_eq!(votes_needed(&s, 4), 3);
        assert_eq!(votes_needed(&s, 9), 5);
        let fixed = PartySettings {
            vote_threshold: Some(4),
            ..settings()
        };
        assert_eq!(votes_needed(&fixed, 2), 4);
    }

    #[test]
    fn votes_count_once_per_guest_and_only_guests_still_present() {
        let mut votes = HashSet::new();
        let present: HashSet<&str> = ["a", "b", "c"].into_iter().collect();
        let live = |id: &str| present.contains(id);
        assert_eq!(tally_vote(&mut votes, "a", live, 2), (false, 1));
        assert_eq!(tally_vote(&mut votes, "a", live, 2), (false, 1));
        assert_eq!(tally_vote(&mut votes, "b", live, 2), (true, 2));
        // A blocked guest's earlier vote no longer counts.
        let mut votes: HashSet<String> = ["gone".to_owned()].into_iter().collect();
        assert_eq!(tally_vote(&mut votes, "a", live, 2), (false, 1));
    }

    #[test]
    fn settings_patches_validate_and_leave_other_keys() {
        let mut s = settings();
        let patch = json!({"queueLimit": 5, "skipMode": "direct", "voteThreshold": 3});
        s.apply(patch.as_object().unwrap()).unwrap();
        assert_eq!(s.queue_limit, 5);
        assert_eq!(s.skip_mode, SkipMode::Direct);
        assert_eq!(s.vote_threshold, Some(3));
        assert_eq!(s.rate_limit_seconds, 20);
        s.apply(json!({"voteThreshold": null}).as_object().unwrap())
            .unwrap();
        assert_eq!(s.vote_threshold, None);
        for bad in [
            json!({"queueLimit": 0}),
            json!({"queueLimit": 51}),
            json!({"rateLimitSeconds": 3601}),
            json!({"skipMode": "sometimes"}),
            json!({"allowPlayNext": "yes"}),
            json!({"nope": 1}),
        ] {
            assert!(s.apply(bad.as_object().unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn explicit_is_read_from_provider_flags_and_labels() {
        let mut track = Track {
            title: "Song".into(),
            ..Default::default()
        };
        assert!(!is_explicit(&track));
        track.provenance = json!({"spotify": {"explicit": true}});
        assert!(is_explicit(&track));
        track.provenance = json!({"spotify": {"explicit": false}});
        assert!(!is_explicit(&track));
        track.provenance = json!({});
        track.title = "Song (Explicit)".into();
        assert!(is_explicit(&track));
        track.title = "Song".into();
        track.version = Some("Non-Explicit".into());
        assert!(!is_explicit(&track));
    }

    #[test]
    fn display_names_are_cleaned() {
        assert_eq!(sanitize_name("  Dana \n  K  ").as_deref(), Some("Dana K"));
        assert_eq!(sanitize_name("\u{7}\u{0}"), None);
        assert_eq!(sanitize_name("").as_deref(), None);
        assert_eq!(
            sanitize_name(&"x".repeat(60)).unwrap().chars().count(),
            MAX_NAME_CHARS
        );
    }

    #[test]
    fn tool_names_are_pinned() {
        assert!(TOOLS.iter().all(|name| name.contains("party")));
        assert!(GUEST_TOOLS.iter().all(|name| TOOLS.contains(name)));
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    /// The party gate before it read the preset: the same answers for every registered tool.
    fn legacy(settings: &PartySettings, tool: &str) -> bool {
        !(is_library_read_tool(tool) && !library_shared(settings))
    }

    #[test]
    fn the_party_preset_leaves_every_tool_allowed_or_denied_as_before() {
        for share in [false, true] {
            let settings = PartySettings {
                library_access: GuestLibraryAccess {
                    saved_library: share,
                    ..Default::default()
                },
                ..PartySettings::default()
            };
            assert_eq!(library_shared(&settings), share);
            for spec in burrata_service::catalog::registry().list() {
                assert_eq!(
                    check_library_access(&settings, true, &spec.name).is_ok(),
                    legacy(&settings, &spec.name),
                    "{} (share_library {share})",
                    spec.name
                );
            }
            for sources in [
                vec!["library"],
                vec!["deezer"],
                vec!["spotify"],
                vec!["library", "itunes"],
            ] {
                let args = json!({"sourceIds": sources});
                let old = sources.iter().all(|id| match *id {
                    "library" => share,
                    other => GUEST_SEARCH_SOURCES.contains(&other),
                });
                assert_eq!(
                    check_guest_search_source(&settings, &args).is_ok(),
                    old,
                    "{sources:?}"
                );
            }
        }
    }
}
