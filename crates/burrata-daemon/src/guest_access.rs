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
use serde_json::Value;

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

/// One guest's switches. The default is the minimal guest.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestPermissions {
    pub library: PlaylistAccess,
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
}

impl GuestPermissions {
    /// A party guest: searches online, may add to the queue, sees the library only when shared.
    /// A playlist this guest just saved on the host: the guest may then see and edit that one
    /// playlist (and nothing else it was not already given).
    pub fn with_own_playlist(&self, playlist_id: &str) -> Self {
        let mut next = self.clone();
        for access in [&mut next.library, &mut next.edit_playlists] {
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

    pub fn party_preset(share_library: bool) -> Self {
        Self {
            library: if share_library {
                PlaylistAccess::all()
            } else {
                PlaylistAccess::default()
            },
            search_online: true,
            playback: PlaybackAccess::Queue,
            browser_playlists: true,
            ..Self::default()
        }
    }
}

/// Tools any permissioned guest needs to start (its own limited settings view).
const BASELINE: &[&str] = &["get_settings", "get_my_permissions"];
/// Library tools that stay open with a selected-playlists library: the playlist views, checked by id.
const SELECTED_LIBRARY_TOOLS: &[&str] = &[
    "list_playlists",
    "list_collections",
    "get_playlist",
    "get_playlist_artwork",
    "list_tracks_page",
];
const SEARCH_TOOLS: &[&str] = &[
    "list_search_sources",
    "search_source",
    "catalog_artist_suggestions",
];
const QUEUE_TOOLS: &[&str] = &["queue_tracks", "play_tracks_queued"];
const FULL_PLAYBACK_TOOLS: &[&str] = &[
    "playback_command",
    "pause_playback",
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
];
const EXPORT_TOOLS: &[&str] = &[
    "preview_portable_playlist_export",
    "render_portable_playlist_export",
];
/// Reads of the host's signed-in Spotify or YouTube account (the `provider` argument says which).
const ACCOUNT_PLAYLIST_TOOLS: &[&str] = &[
    "list_remote_playlists",
    "get_remote_playlist",
    "search_remote_playlists",
];
const SERVER_DOWNLOAD_TOOLS: &[&str] = &[
    "download_on_server",
    "list_download_operations",
    "get_download_operation",
    "download_server_status",
];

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

/// Whether a guest with `perms` may call `spec` with `args`. Deny by default.
pub fn gate(
    perms: &GuestPermissions,
    spec: &CommandSpec,
    args: &Value,
) -> Result<(), CommandError> {
    let name = spec.name.as_str();
    if BASELINE.contains(&name) {
        return Ok(());
    }
    if name == "party_start" {
        if !perms.can_start_party {
            return Err(denied(
                "The host has not allowed this guest to start a Party",
            ));
        }
        if !args.as_object().is_some_and(|args| args.is_empty()) {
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
        return if allowed {
            Ok(())
        } else {
            Err(denied("The host has not shared that account with guests"))
        };
    }
    if name == "catalog_artist_suggestions" {
        // MusicBrainz is public; Spotify is the host's sign-in and needs its own choice.
        let provider = args.get("provider").and_then(Value::as_str).unwrap_or("");
        return match provider {
            "musicbrainz" if perms.search_online => Ok(()),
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
        return Err(denied(format!("guests cannot call {name}")));
    }
    if crate::party::is_library_read_tool(name) {
        return match perms.library.mode {
            Reach::None => Err(denied("The host has not shared their library with guests")),
            Reach::All => Ok(()),
            Reach::Selected if SELECTED_LIBRARY_TOOLS.contains(&name) => {
                let ids = arg_ids(args, &["playlistId", "collectionIds", "collectionId"]);
                let playlist_page = name != "list_tracks_page"
                    || (matches!(args["view"].as_str(), Some("collection" | "collections"))
                        && !args["hasNote"].as_bool().unwrap_or_default());
                if matches!(name, "list_playlists" | "list_collections")
                    || (playlist_page
                        && !ids.is_empty()
                        && ids.iter().all(|id| perms.library.covers(id)))
                {
                    Ok(())
                } else {
                    Err(denied("That playlist is not shared with guests"))
                }
            }
            Reach::Selected => Err(denied(
                "The host shared only selected playlists with guests",
            )),
        };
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
                share_library: perms.library.mode == Reach::All,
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
            && ids.iter().all(|id| perms.library.covers(id))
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
    Err(denied(format!("guests cannot call {name}")))
}

/// Whether this tool, once allowed to a permissioned guest, runs with the full principal
/// (the guest's token is read-only, but these control tools were just allowed by a switch).
pub fn needs_full_principal(spec: &CommandSpec) -> bool {
    spec.scope != Scope::Read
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
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(name: &str) -> &'static CommandSpec {
        burrata_service::catalog::registry()
            .lookup(name)
            .unwrap_or_else(|| panic!("no tool {name}"))
    }
    fn ok(perms: &GuestPermissions, name: &str, args: Value) -> bool {
        gate(perms, spec(name), &args).is_ok()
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
            "get_track",
        ] {
            assert!(
                !ok(&p, whole, json!({})),
                "{whole} exposes the whole library"
            );
        }
        p.library = PlaylistAccess::all();
        assert!(
            ok(&p, "list_tracks", json!({})) && ok(&p, "get_playlist", json!({"playlistId":"p9"}))
        );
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
        p.library = PlaylistAccess::all();
        assert!(ok(&p, "search_source", q(json!(["library"]))));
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
        assert!(ok(
            &p,
            "move_playlist_entry",
            json!({"playlistId":"p1","from":0,"to":1})
        ));
        p.edit_playlists = PlaylistAccess::all();
        assert!(ok(
            &p,
            "append_playlist_entries",
            json!({"playlistId":"p2"})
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
    fn signed_in_accounts_are_one_choice_per_service_and_off_by_default() {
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
    fn the_party_preset_is_the_same_switches() {
        let party = GuestPermissions::party_preset(false);
        assert!(party.search_online && party.playback == PlaybackAccess::Queue);
        assert_eq!(party.library.mode, Reach::None);
        assert_eq!(
            GuestPermissions::party_preset(true).library.mode,
            Reach::All
        );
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
}
