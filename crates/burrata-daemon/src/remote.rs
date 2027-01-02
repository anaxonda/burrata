//! What a network client may do.
//!
//! Everything arriving on the TLS listener is "remote". A remote call needs a
//! device token (see [`crate::tokens`]) and passes this gate before the
//! normal registry pipeline:
//!
//! - **Tier**: `read` tokens call read tools, `control` adds control tools,
//!   `manage` and `admin` may also call manage tools, but only when the
//!   daemon runs with `remoteManage: true` (config `daemon.json`, default
//!   false).
//! - **Ordinary deletions** (effect `Destructive`, or a `delete_`/`remove_`/
//!   `clear_` command, or `cancel_download`): only with an `admin` token and
//!   `remoteManage`, in two steps. A `dryRun` call returns a
//!   `confirmationToken` bound to the tool, the arguments and the token, valid
//!   [`CONFIRMATION_TTL`] and usable once; the real call must echo it.
//! - **Catastrophic actions** (factory reset, restoring a backup, wipe
//!   library, delete all downloads, account removal): never remote, whatever the token:
//!   `REMOTE_FORBIDDEN`.
//! - Every remote call is audited with the token's name ([`RemoteAudit`]).
use crate::tokens::{Device, Tier};
use burrata_service::{CommandError, CommandSpec, Effect, ErrorCode, Scope};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const CONFIRMATION_TTL: Duration = Duration::from_secs(120);
const MAX_CONFIRMATIONS: usize = 256;
pub const REMOTE_AUDIT_CAPACITY: usize = 1_000;
pub const REMOTE_AUDIT_FILE: &str = "remote-audit.log";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Normal,
    /// Track/file/playlist/bookmark/download-job/radio-station style removals.
    Deletion,
    /// Never remote.
    Catastrophic,
}

const CATASTROPHIC_NAMES: &[&str] = &[
    "restore_backup",
    "factory_reset",
    "reset_application_settings",
    "clear_playback_history",
    "reset_profile",
    "wipe_library",
    "delete_library",
    "clear_library",
    "delete_all_downloads",
    "clear_all_downloads",
    "remove_account",
    "delete_account",
    "remove_all_accounts",
];

/// The catastrophic tools the app's own embedded session may call, and only over the loopback listener
/// (the Android shell: the WebView is the person holding the device). `factory_reset` stays refused:
/// it needs a platform-specific wipe and restart that the shell does not offer.
pub const EMBEDDED_LOCAL_TOOLS: &[&str] = &[
    "restore_backup",
    "reset_application_settings",
    "clear_playback_history",
];

/// Whether `device` calling over `loopback` is the app's own embedded owner session.
pub fn is_embedded_local(device: &Device, loopback: bool) -> bool {
    loopback && device.is_embedded() && device.tier >= Tier::Manage && !device.is_guest()
}

/// Whether `name` is a catastrophic tool the embedded local owner may call.
pub fn embedded_local_allows(device: &Device, loopback: bool, name: &str) -> bool {
    is_embedded_local(device, loopback) && EMBEDDED_LOCAL_TOOLS.contains(&name)
}

/// Whether `name` is a catastrophic action. By name so a future command is
/// refused remotely without a registry change: the listed names, anything
/// starting `wipe_`, `factory_reset`, `delete_all_`, `remove_all_`,
/// `clear_all_`, or a `delete_`/`remove_` command on an account.
pub fn is_catastrophic(name: &str) -> bool {
    CATASTROPHIC_NAMES.contains(&name)
        || [
            "wipe_",
            "factory_reset",
            "delete_all_",
            "remove_all_",
            "clear_all_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || ((name.starts_with("delete_") || name.starts_with("remove_"))
            && name.contains("account"))
}

pub fn classify(spec: &CommandSpec) -> Class {
    let name = spec.name.as_str();
    if is_catastrophic(name) {
        Class::Catastrophic
    } else if spec.effects.contains(Effect::Destructive)
        || ["delete_", "remove_", "clear_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        || name == "cancel_download"
    {
        Class::Deletion
    } else {
        Class::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Allowed only as the two-step flow (admin token).
    NeedsConfirmation,
}

/// The manage-scope tools a device with per-device sync access may call.
pub const SYNC_TOOLS: &[&str] = &[
    "start_device_sync",
    "get_device_sync_status",
    "stop_device_sync",
];

#[derive(Debug, Clone, Copy)]
pub struct RemotePolicy {
    /// Config `remoteManage` (default false).
    pub remote_manage: bool,
}

impl RemotePolicy {
    /// Whether a caller can read the host's explicitly linked album playlist.
    pub(crate) fn may_view_linked_album_source(&self, device: &Device, loopback: bool) -> bool {
        if device.is_guest() || device.is_party_guest() || device.tier < Tier::Manage {
            return false;
        }
        is_embedded_local(device, loopback)
            || (self.remote_manage && crate::device_access::of(device).manages())
    }

    pub fn check(&self, tier: Tier, spec: &CommandSpec) -> Result<Verdict, CommandError> {
        let class = classify(spec);
        if class == Class::Catastrophic {
            return Err(CommandError::new(
                ErrorCode::RemoteForbidden,
                format!(
                    "{} is never available to remote clients; run it on the device",
                    spec.name
                ),
            ));
        }
        let tier_allows = if tier == Tier::Downloads {
            matches!(
                spec.name.as_str(),
                "download_on_server"
                    | "list_download_operations"
                    | "resolve_album_import"
                    | "find_server_candidates"
            )
        } else {
            match spec.scope {
                Scope::Read => true,
                Scope::Control => tier >= Tier::Control,
                Scope::Manage => tier >= Tier::Manage,
            }
        };
        if !tier_allows {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                format!(
                    "a {} token cannot call {}-scoped tools",
                    tier.as_str(),
                    spec.scope.as_str()
                ),
            ));
        }
        if (spec.scope == Scope::Manage || class == Class::Deletion) && !self.remote_manage {
            return Err(CommandError::new(
                ErrorCode::RemoteForbidden,
                "remote manage is off: set remoteManage to true in daemon.json on the device and restart",
            ));
        }
        if class == Class::Deletion {
            if tier != Tier::Admin {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "remote deletions need an admin token minted on the device",
                ));
            }
            return Ok(Verdict::NeedsConfirmation);
        }
        Ok(Verdict::Allow)
    }

    /// Whether `tier` may see (and use) `spec` in listings.
    pub fn visible(&self, tier: Tier, spec: &CommandSpec) -> bool {
        self.check(tier, spec).is_ok()
    }

    /// [`RemotePolicy::check`] for a concrete device: guests are further
    /// limited to [`guest_allows`].
    pub fn check_device(
        &self,
        device: &Device,
        spec: &CommandSpec,
    ) -> Result<Verdict, CommandError> {
        if spec.name == "library_artists_by_area"
            && !device.is_embedded()
            && (crate::web::role_of(device) != crate::web::Role::Owner
                || device.tier < Tier::Control
                || !crate::device_access::of(device)
                    .shared
                    .shares_saved_library())
        {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "Artist library membership is available to the library owner",
            ));
        }
        if spec.name == "get_stream_beats" && !crate::stream::web_beats::allowed(device) {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "Full access required",
            ));
        }
        // Selection uses public_choice under GUEST_CATALOG. The HTTP gate
        // requires a visible track and refuses pasted or account choices.
        if device.is_party_guest() && spec.name == "select_lyric_candidate" {
            return Ok(Verdict::Allow);
        }
        // Party tools (item 73c): only a party guest may add or vote, whatever
        // its read-only token tier; nobody else may call them over the network.
        if crate::party::is_guest_tool(&spec.name)
            && (spec.name != "party_control" || device.is_party_guest())
        {
            return if device.is_party_guest() {
                Ok(Verdict::Allow)
            } else {
                Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    format!("{} is for party guests only", spec.name),
                ))
            };
        }
        // A party guest is held to an explicit allow-list (a new tool is
        // denied by default), on top of the browser-guest rule below.
        if device.is_party_guest() && !crate::party::party_guest_allows(spec) {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                format!("party guests cannot call {}", spec.name),
            ));
        }
        if device.is_guest() && !guest_allows(spec) {
            eprintln!("burrata-daemon: guest tool refused: {}", spec.name);
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "The host has not shared this with guests",
            ));
        }
        // A Connections-only token remains read-tier outside the peer protocol.
        if spec.name == "device_sync_peer" && device.connections_only_sync() {
            return Ok(Verdict::Allow);
        }
        // One device the owner allowed to sync may use the sync tools without
        // the global remoteManage switch; nothing else of the manage scope. A web browser never
        // syncs: it uses the host's library directly and must not receive synced connections.
        if device.sync_allowed
            && device.device_type != crate::device_access::DeviceType::Browser
            && crate::tokens::can_hold_sync(device.tier, &device.name)
            && SYNC_TOOLS.contains(&spec.name.as_str())
        {
            return Ok(Verdict::Allow);
        }
        // The app's own embedded session is the person holding this device: like the desktop app, its ordinary deletions need
        // no remote two-step. Catastrophic tools classify separately and stay refused; paired, LAN and token clients are unchanged.
        if device.is_embedded() && classify(spec) == Class::Deletion {
            return Ok(Verdict::Allow);
        }
        let verdict = self.check(device.tier, spec)?;
        // A device (not a guest: guests have their own switches) is held to its switches, too.
        if !device.is_guest()
            && !device.is_party_guest()
            && !device.is_embedded()
            && device.tier != crate::tokens::Tier::Downloads
        {
            crate::device_access::gate(&crate::device_access::of(device), spec)?;
        }
        Ok(verdict)
    }

    pub fn visible_to(&self, device: &Device, spec: &CommandSpec) -> bool {
        self.check_device(device, spec).is_ok()
    }
}

struct Pending {
    device_id: String,
    tool: String,
    arguments: String,
    expires: Instant,
}

/// Read tools a browser guest may not call: server settings and paths,
/// connector and credential state, downloads and the host file system,
/// backups, diagnostics, and the owner's private data (notes, bookmarks,
/// playback history, account-bound remote playlists). A guest browses and
/// plays the shared library; everything else about the server is the owner's.
/// Any read tool not named here is allowed, so new read tools need a decision:
/// the `guest_policy` test pins the resulting allowed set.
pub const GUEST_DENIED_READ: &[&str] = &[
    "library_artists_by_area",
    // They read or change saved songs by id, or search the host's own sources.
    "discover_music",
    "get_track_details",
    "poll_music_search",
    "prepare_bandcamp_playback_source",
    "prepare_playback_catalog_identity",
    "resolve_any",
    // They follow the host's playback, its Soulseek searches and its artist link choices.
    "get_youtube_transcript",
    "poll_search_source",
    "preview_artist_links",
    "get_waveform_analysis",
    "get_output_delay",
    "get_beat_correction",
    "get_album_loudness",
    "rename_this_device",
    "get_device_name",
    "browse_jellyfin",
    "get_jellyfin_status",
    "get_jellyfin_track_artwork",
    "get_subsonic_status",
    "get_subsonic_track_artwork",
    "browse_subsonic",
    "get_server_link_status",
    "get_server_visibility",
    "list_tailnet_servers",
    "preview_import_tracks",
    "load_browser_import",
    "check_downloads_page",
    "preview_unsorted_library_entries",
    "start_directory_sort_availability",
    "get_directory_sort_availability",
    "search_remote_playlists",
    "load_youtube_transcript",
    "get_release_setup",
    "get_cached_stream_analysis",
    "get_cached_stream_media_analysis",
    "find_soulseek_album_candidates",
    "get_playback_waveform",
    "list_local_album_matches",
    "enrich_chapters",
    "get_radio_history_setting",
    "poll_radio_station",
    "identify_radio_station",
    "local_ownership",
    "filter_owned_for_download",
    "list_track_prefix",
    "get_musicbrainz_recording_credits",
    "read_analysis_cache_record",
    "load_snapshot",
    "list_snapshots",
    "get_chart",
    "cancel_slskd_search",
    "capture_main_ui",
    "check_dependencies",
    "check_library_files",
    "get_app_status",
    "check_youtube_support_update",
    "diagnose_youtube_support",
    "download_jobs",
    "estimate_backup",
    "explain_playback_failure",
    "find_download_candidates",
    "find_server_candidates",
    "get_acquisition_preferences",
    "get_artist_overrides",
    "get_automation_audit",
    "get_autotag_status",
    "get_backup_job",
    "get_backup_schedule",
    "get_catalog_release_download_status",
    "get_connections",
    "get_directory_scan",
    "get_download_operation",
    "get_history_mirror_options",
    "get_lidarr_status",
    "get_local_playlist_download_status",
    "get_managed_provider_session_status",
    "get_managed_slskd_download_settings",
    "get_notes",
    "get_organize_downloads",
    "get_playback_diagnostics_report",
    "get_playback_diagnostics_status",
    "get_playback_history_entry",
    "get_playlist_mirror_options",
    "get_playlist_sync_preview",
    "get_relocate_assets_undo",
    "get_remote_playlist_import_job",
    "get_slskd_search",
    "get_slskd_shares",
    "get_soulseek_share",
    // Play counts, timestamps and session ids: the owner's listening history.
    "get_track_library_summary",
    "get_youtube_support_status",
    "inspect_backup",
    "inspect_native_output",
    "lidarr_album_status",
    "list_backups",
    "list_browser_imports",
    "list_directory_children",
    "get_folder_index_status",
    "list_directory_roots",
    "list_saf_library_folders",
    "scan_saf_library_folder",
    "list_download_operations",
    "download_server_status",
    "list_download_watches",
    "list_notes",
    "list_playback_history",
    "list_recent_failures",
    "list_remote_playlist_bindings",
    "list_remote_playlists",
    "list_track_bookmarks",
    "list_track_files",
    "list_track_files_for_recordings",
    "list_track_info_files",
    "notes_markers",
    "verify_spotify_album_membership",
    "browse_spotify_track",
    "get_lastfm_top_track_artwork",
    "resolve_radio_station_artwork",
    "resolve_radio_station_artwork_large",
    "resolve_recording_metadata",
    "cached_spotify_artist_ref",
    "catalog_artist_corroborate",
    "resolve_artist_biography_entities",
    "resolve_artist_biography_links",
    // Web gap tools: local matching reveals what the host owns; the rest touch server state or the host's accounts.
    "match_artist_playback_sources",
    "list_artist_local_assets_page",
    "list_release_owned_tracks",
    "catalog_search_verified_playback_links",
    "get_autotag_settings",
    "remote_playlist_connection_status",
    "notes_album_summaries",
    "preview_backup_restore",
    "preview_organize_downloads",
    "preview_portable_playlist_export",
    "preview_relocate_assets",
    "render_history_playlist_export",
    "render_portable_playlist_export",
    "preview_history_playlist_export",
    "scan_local_playlists",
    "search_playback_history",
    "search_remote_playlist_writeback_candidates",
    "start_slskd_search",
    "browse_directory",
    "browse_soulseek_directory",
    "test_connections",
];

/// Settings keys a guest may read through `get_settings` (display and
/// playback preferences). Everything else - paths, tool locations, download
/// and connector options - stays on the server.
pub const GUEST_SETTINGS_KEYS: &[&str] = &[
    "theme",
    "showProviderCounts",
    "hideLibraryDuplicates",
    "searchSuggestionsEnabled",
    "showLibraryCatalogFilter",
    "markMissingDownloads",
    "markUnplayableRadioSongs",
    "groupUnspecifiedReleaseTypes",
    "artistBiographySourceOrder",
    "artistImageSourceOrder",
    "crossfadeEnabled",
    "crossfadeSeconds",
    "softNextEnabled",
    "playRadioOnClick",
    "autoPreview",
    "previewDelayMs",
    "matchingLevel",
];

/// Whether a browser guest may use `spec`: read scope only, and not one of
/// the server-private reads in [`GUEST_DENIED_READ`].
pub fn guest_allows(spec: &CommandSpec) -> bool {
    spec.scope == Scope::Read && !GUEST_DENIED_READ.contains(&spec.name.as_str())
}

/// `get_settings` for a guest: only [`GUEST_SETTINGS_KEYS`].
pub fn guest_settings(settings: &mut Value) {
    if let Some(object) = settings.as_object_mut() {
        object.retain(|key, _| GUEST_SETTINGS_KEYS.contains(&key.as_str()));
    }
}

/// Outstanding confirmation tokens (in memory: a restart voids them).
#[derive(Default)]
pub struct Confirmations(Mutex<HashMap<String, Pending>>);

fn bound_arguments(arguments: &Value) -> String {
    let value = if arguments.is_null() {
        &serde_json::json!({})
    } else {
        arguments
    };
    burrata_service::canonical(value)
}

impl Confirmations {
    pub fn issue(&self, device: &Device, tool: &str, arguments: &Value) -> String {
        self.issue_at(device, tool, arguments, Instant::now())
    }

    pub fn issue_at(&self, device: &Device, tool: &str, arguments: &Value, now: Instant) -> String {
        let token = format!("cfm_{}", Uuid::new_v4().simple());
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, entry| entry.expires > now);
        if pending.len() >= MAX_CONFIRMATIONS {
            if let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(key, _)| key.clone())
            {
                pending.remove(&oldest);
            }
        }
        pending.insert(
            token.clone(),
            Pending {
                device_id: device.id.clone(),
                tool: tool.to_owned(),
                arguments: bound_arguments(arguments),
                expires: now + CONFIRMATION_TTL,
            },
        );
        token
    }

    pub fn consume(
        &self,
        presented: Option<&str>,
        device: &Device,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), CommandError> {
        self.consume_at(presented, device, tool, arguments, Instant::now())
    }

    /// Single use: a presented token is spent whether or not it matches.
    pub fn consume_at(
        &self,
        presented: Option<&str>,
        device: &Device,
        tool: &str,
        arguments: &Value,
        now: Instant,
    ) -> Result<(), CommandError> {
        let required = || {
            CommandError::new(
                ErrorCode::ConfirmationRequired,
                format!(
                    "{tool} deletes data: call it with dryRun first, then repeat the call with the returned confirmationToken"
                ),
            )
        };
        let token = presented.ok_or_else(required)?;
        let entry = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::ConfirmationRequired,
                    "confirmationToken is unknown or already used; request a new one with dryRun",
                )
            })?;
        if entry.expires <= now {
            return Err(CommandError::new(
                ErrorCode::ConfirmationRequired,
                "confirmationToken expired; request a new one with dryRun",
            ));
        }
        if entry.device_id != device.id
            || entry.tool != tool
            || entry.arguments != bound_arguments(arguments)
        {
            return Err(CommandError::new(
                ErrorCode::ConfirmationRequired,
                "confirmationToken was issued for a different call or token; request a new one with dryRun",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAuditEntry {
    pub at: DateTime<Utc>,
    pub token_name: String,
    pub token_id: String,
    pub tier: &'static str,
    pub tool: String,
    pub dry_run: bool,
    pub outcome_code: String,
}

/// Every remote call, with the token's name. Held in a bounded ring; calls
/// that change something (anything beyond a read) and every refusal are also
/// appended to `remote-audit.log` (one JSON object per line) so they survive
/// a restart.
#[derive(Default)]
pub struct RemoteAudit {
    ring: Mutex<VecDeque<RemoteAuditEntry>>,
    file: Option<PathBuf>,
}

impl RemoteAudit {
    pub fn with_file(path: PathBuf) -> Self {
        Self {
            ring: Mutex::default(),
            file: Some(path),
        }
    }

    pub fn record(&self, device: &Device, tool: &str, dry_run: bool, outcome: &str, durable: bool) {
        let entry = RemoteAuditEntry {
            at: Utc::now(),
            token_name: device.name.clone(),
            token_id: device.id.clone(),
            tier: device.tier.as_str(),
            tool: tool.to_owned(),
            dry_run,
            outcome_code: outcome.to_owned(),
        };
        if durable || outcome != "OK" {
            if let (Some(path), Ok(line)) = (&self.file, serde_json::to_string(&entry)) {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if ring.len() == REMOTE_AUDIT_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    /// A browser sign-in attempt: not a device call, so no token. Always written to the
    /// durable log. Never put a code, token or address in `tool`.
    pub fn record_event(&self, tool: &str, outcome: &str) {
        let device = Device {
            id: String::new(),
            name: "web".into(),
            tier: Tier::Read,
            sync_allowed: false,
            device_type: crate::device_access::DeviceType::App,
            permissions: None,
        };
        self.record(&device, tool, false, outcome, true);
    }

    pub fn latest(&self, limit: usize) -> Vec<RemoteAuditEntry> {
        let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.iter().rev().take(limit).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_service::catalog::registry;
    use serde_json::json;

    fn device(tier: Tier) -> Device {
        Device {
            id: "d1".into(),
            name: "phone".into(),
            tier,
            sync_allowed: false,
            device_type: crate::device_access::DeviceType::App,
            permissions: None,
        }
    }

    fn spec(name: &str) -> &'static CommandSpec {
        registry().lookup(name).unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn linked_album_source_visibility_requires_management_or_the_embedded_owner() {
        let enabled = RemotePolicy {
            remote_manage: true,
        };
        let disabled = RemotePolicy {
            remote_manage: false,
        };
        assert!(!enabled.may_view_linked_album_source(&device(Tier::Control), false));
        assert!(enabled.may_view_linked_album_source(&device(Tier::Manage), false));
        assert!(!disabled.may_view_linked_album_source(&device(Tier::Manage), false));

        let mut limited = device(Tier::Manage);
        limited.permissions = Some(crate::device_access::DevicePermissions::default());
        assert!(!enabled.may_view_linked_album_source(&limited, false));

        let mut embedded = device(Tier::Manage);
        embedded.name = format!("{}Owner", crate::tokens::EMBEDDED_PREFIX);
        assert!(disabled.may_view_linked_album_source(&embedded, true));
        assert!(!disabled.may_view_linked_album_source(&embedded, false));
    }

    #[test]
    fn one_device_with_sync_access_gets_only_the_sync_tools_without_remote_manage() {
        let policy = RemotePolicy {
            remote_manage: false,
        };
        let mut phone = device(Tier::Control);
        for tool in SYNC_TOOLS {
            assert!(policy.check_device(&phone, spec(tool)).is_err(), "{tool}");
        }
        phone.sync_allowed = true;
        for tool in SYNC_TOOLS {
            assert_eq!(policy.check_device(&phone, spec(tool)), Ok(Verdict::Allow));
        }
        // Nothing else of the manage scope opens up.
        for name in [
            "set_device_sync_access",
            "update_paired_device",
            "get_guest_access",
            "set_guest_access",
            "give_guest_lasting_access",
            "revoke_paired_device",
            "create_backup",
        ] {
            assert!(policy.check_device(&phone, spec(name)).is_err(), "{name}");
        }
        // Not for a guest or a downloads-only device, whatever the flag says.
        let mut downloads = device(Tier::Downloads);
        downloads.sync_allowed = true;
        assert!(policy
            .check_device(&downloads, spec("start_device_sync"))
            .is_err());
        let mut guest = device(Tier::Read);
        guest.name = format!("{}x", crate::tokens::GUEST_PREFIX);
        guest.sync_allowed = true;
        assert!(policy
            .check_device(&guest, spec("start_device_sync"))
            .is_err());
        // The request tool is open to a control device but not to downloads-only.
        assert!(policy
            .check_device(&device(Tier::Control), spec("request_device_sync_access"))
            .is_ok());
        assert!(policy
            .check_device(&device(Tier::Downloads), spec("request_device_sync_access"))
            .is_err());
    }

    #[test]
    fn owner_devices_manage_by_default_and_the_lock_stops_everyone_remote() {
        let open = RemotePolicy {
            remote_manage: true,
        };
        let locked = RemotePolicy {
            remote_manage: false,
        };
        for tool in [
            "update_settings",
            "link_server",
            "save_library_connectors",
            "burrata_update",
        ] {
            // An owner (manage-tier) device may; a control device and a guest may not.
            assert!(
                open.check_device(&device(Tier::Manage), spec(tool)).is_ok(),
                "{tool}"
            );
            assert!(
                open.check_device(&device(Tier::Control), spec(tool))
                    .is_err(),
                "{tool}"
            );
            let mut guest = device(Tier::Read);
            guest.name = format!("{}x", crate::tokens::GUEST_PREFIX);
            assert!(open.check_device(&guest, spec(tool)).is_err(), "{tool}");
            // "Only allow changes from this machine": not even an owner device.
            assert!(
                locked
                    .check_device(&device(Tier::Manage), spec(tool))
                    .is_err(),
                "{tool}"
            );
        }
    }

    #[test]
    fn classification_of_the_registry() {
        let deletions: Vec<_> = registry()
            .list()
            .iter()
            .filter(|spec| classify(spec) == Class::Deletion)
            .map(|spec| spec.name.as_str())
            .collect();
        for expected in [
            "remove_radio_station",
            "remove_playlist_entries",
            "clear_playback_diagnostics",
            "cancel_download",
        ] {
            assert!(deletions.contains(&expected), "{expected} in {deletions:?}");
        }
        // restore_backup (it replaces the whole profile) and the slice 8
        // resets are catastrophic and local-only; the other names are refused regardless, and a new command
        // matching them would be too.
        let catastrophic: Vec<_> = registry()
            .list()
            .iter()
            .filter(|s| classify(s) == Class::Catastrophic)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(
            catastrophic,
            [
                "restore_backup",
                "reset_application_settings",
                "clear_playback_history",
                "factory_reset"
            ]
        );
        for name in [
            "factory_reset",
            "wipe_library",
            "delete_all_downloads",
            "remove_account",
            "delete_account",
            "wipe_everything",
            "delete_provider_account",
        ] {
            assert!(is_catastrophic(name), "{name}");
        }
        assert!(!is_catastrophic("remove_radio_station"));
        assert!(!is_catastrophic("play_tracks"));
    }

    #[test]
    fn tiers_scope_the_tools() {
        let policy = RemotePolicy {
            remote_manage: true,
        };
        assert!(policy
            .check(Tier::Downloads, spec("download_on_server"))
            .is_ok());
        assert!(policy
            .check(Tier::Downloads, spec("list_download_operations"))
            .is_ok());
        assert!(policy
            .check(Tier::Downloads, spec("pause_playback"))
            .is_err());
        assert!(policy
            .check(Tier::Downloads, spec("library_stats"))
            .is_err());
        let read = spec("library_stats");
        let control = spec("pause_playback");
        let manage = spec("create_track_bookmark");
        assert_eq!(policy.check(Tier::Read, read), Ok(Verdict::Allow));
        assert_eq!(
            policy.check(Tier::Read, control).unwrap_err().code,
            ErrorCode::TokenScopeDenied
        );
        assert_eq!(policy.check(Tier::Control, control), Ok(Verdict::Allow));
        assert_eq!(
            policy.check(Tier::Control, manage).unwrap_err().code,
            ErrorCode::TokenScopeDenied
        );
        assert_eq!(policy.check(Tier::Manage, manage), Ok(Verdict::Allow));
        assert_eq!(policy.check(Tier::Admin, manage), Ok(Verdict::Allow));
    }

    #[test]
    fn album_source_status_and_preview_require_the_same_access_as_selection() {
        // Even the automatic listing can contain the identifier of an
        // unlisted playlist when it is the selected source.
        for name in ["find_album_sources", "set_album_source"] {
            let command = spec(name);
            let policy = RemotePolicy {
                remote_manage: true,
            };
            for tier in [Tier::Read, Tier::Control, Tier::Downloads] {
                assert!(!policy.visible(tier, command));
                assert_eq!(
                    policy.check(tier, command).unwrap_err().code,
                    ErrorCode::TokenScopeDenied
                );
            }
            assert_eq!(policy.check(Tier::Manage, command), Ok(Verdict::Allow));
            let locked = RemotePolicy {
                remote_manage: false,
            };
            assert!(!locked.visible(Tier::Admin, command));
        }
    }

    #[test]
    fn remote_manage_is_off_by_default() {
        let policy = RemotePolicy {
            remote_manage: false,
        };
        let manage = spec("create_track_bookmark");
        for tier in [Tier::Manage, Tier::Admin] {
            assert_eq!(
                policy.check(tier, manage).unwrap_err().code,
                ErrorCode::RemoteForbidden
            );
        }
        // Control tools still work without remoteManage.
        assert_eq!(
            policy.check(Tier::Control, spec("pause_playback")),
            Ok(Verdict::Allow)
        );
        assert!(!policy.visible(Tier::Admin, manage));
        assert!(policy.visible(Tier::Admin, spec("pause_playback")));
    }

    #[test]
    fn deletions_need_admin_and_confirmation() {
        let policy = RemotePolicy {
            remote_manage: true,
        };
        let deletion = spec("remove_playlist_entries");
        assert_eq!(
            policy.check(Tier::Admin, deletion),
            Ok(Verdict::NeedsConfirmation)
        );
        for tier in [Tier::Control, Tier::Manage] {
            assert_eq!(
                policy.check(tier, deletion).unwrap_err().code,
                ErrorCode::TokenScopeDenied
            );
        }
        let off = RemotePolicy {
            remote_manage: false,
        };
        assert_eq!(
            off.check(Tier::Admin, deletion).unwrap_err().code,
            ErrorCode::RemoteForbidden
        );
    }

    #[test]
    fn confirmation_is_bound_single_use_and_expires() {
        let confirmations = Confirmations::default();
        let admin = device(Tier::Admin);
        let args = json!({"playlistId":"p","trackIds":["a"]});
        let now = Instant::now();
        let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
        // Different args, tool or device: refused, and the token is spent.
        for (device, tool, arguments) in [
            (
                admin.clone(),
                "remove_playlist_entries",
                json!({"playlistId":"p","trackIds":["b"]}),
            ),
            (admin.clone(), "remove_radio_station", args.clone()),
            (
                Device {
                    id: "d2".into(),
                    ..admin.clone()
                },
                "remove_playlist_entries",
                args.clone(),
            ),
        ] {
            let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
            let error = confirmations
                .consume_at(Some(&token), &device, tool, &arguments, now)
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::ConfirmationRequired);
            assert!(confirmations
                .consume_at(Some(&token), &admin, "remove_playlist_entries", &args, now)
                .is_err());
        }
        // The real one works once; key order does not matter.
        let reordered = json!({"trackIds":["a"],"playlistId":"p"});
        confirmations
            .consume_at(
                Some(&token),
                &admin,
                "remove_playlist_entries",
                &reordered,
                now,
            )
            .unwrap();
        assert!(confirmations
            .consume_at(Some(&token), &admin, "remove_playlist_entries", &args, now)
            .is_err());
        // Missing and expired.
        assert_eq!(
            confirmations
                .consume_at(None, &admin, "remove_playlist_entries", &args, now)
                .unwrap_err()
                .code,
            ErrorCode::ConfirmationRequired
        );
        let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
        assert!(confirmations
            .consume_at(
                Some(&token),
                &admin,
                "remove_playlist_entries",
                &args,
                now + CONFIRMATION_TTL + Duration::from_secs(1)
            )
            .is_err());
        // Null and empty arguments bind the same.
        let token = confirmations.issue_at(&admin, "x", &Value::Null, now);
        confirmations
            .consume_at(Some(&token), &admin, "x", &json!({}), now)
            .unwrap();
    }

    #[test]
    fn audit_keeps_token_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(REMOTE_AUDIT_FILE);
        let audit = RemoteAudit::with_file(path.clone());
        let phone = device(Tier::Control);
        audit.record(&phone, "library_stats", false, "OK", false);
        audit.record(&phone, "pause_playback", false, "OK", true);
        audit.record(
            &phone,
            "create_track_bookmark",
            false,
            "TOKEN_SCOPE_DENIED",
            true,
        );
        let latest = audit.latest(10);
        assert_eq!(latest.len(), 3);
        assert_eq!(latest[0].token_name, "phone");
        let logged = std::fs::read_to_string(path).unwrap();
        assert_eq!(logged.lines().count(), 2, "reads are ring-only: {logged}");
        assert!(logged.contains("\"tokenName\":\"phone\""));
    }

    /// Every tool a browser guest may call, from the registry. A new read
    /// tool shows up here (allowed by default), so adding one forces a
    /// decision: extend `GUEST_DENIED_READ` or update this list.
    const GUEST_ALLOWED: &[&str] = &[
        "list_dictionaries",
        "lookup_dictionary_word",
        "lookup_word_online",
        "lookup_recording_artwork",
        "resolve_classical_work_composer",
        "catalog_artist_suggestions",
        "catalog_artist_crosswalk",
        "catalog_search_identity_links",
        "catalog_search_release_links",
        "resolve_bandcamp_artist_alias",
        "analysis_status",
        "assess_download_source",
        "browse_remote_artist_tracks",
        "browse_youtube_channel_videos",
        "count_assets",
        "get_my_permissions",
        // Reads what is remembered and never has a text written: see
        // `only_an_owners_device_has_an_artist_text_written`.
        "get_artist_ai_text",
        "get_artist_artwork",
        "get_artist_collaborations",
        "get_artist_discography",
        "get_artist_profile",
        "get_artist_releases",
        "get_artist_top_tracks",
        "get_artist_tracks",
        "get_asset_by_id",
        "get_capabilities",
        "get_changes",
        "get_chart_memberships",
        "get_discogs_master_versions",
        "get_library_entity",
        "get_library_track_membership",
        "get_live_bpm",
        "get_live_playback_estimates",
        "get_loudness_analysis_status",
        "get_loudness_settings",
        "get_lyrics",
        "get_party_state",
        "get_playback_snapshot",
        "get_playlist",
        "get_playlist_artwork",
        "get_playlist_enrichment_status",
        "get_playlist_hierarchy",
        "get_playlist_preferences",
        "get_radio_playlist_option",
        "get_radio_song_track",
        "get_release_editions",
        "get_release_tracks",
        "get_remote_album_tracks",
        "get_remote_artist",
        "get_remote_playlist",
        "get_remote_track",
        "get_selected_analysis",
        "get_settings",
        "get_sidebar_layout",
        "get_song_radio",
        "get_station_details",
        "get_track",
        "get_track_detections",
        "get_tracks",
        "resolve_youtube_display_artist",
        "get_cached_track_album",
        "resolve_track_album",
        "inspect_audio_source",
        "inspect_source_chapters",
        "library_stats",
        "list_assets",
        "list_assets_by_ids",
        "list_collections",
        "list_deleted_collections",
        "list_enrichment_suggestions",
        "list_favorite_track_ids",
        "list_genres",
        "list_library_albums_for_track",
        "list_library_entities",
        "list_library_entity_tracks",
        "list_playlists",
        "list_radio_playlist_targets",
        "list_radio_stations",
        "list_search_sources",
        "list_tracks",
        "list_tracks_page",
        "load_youtube_video_description",
        "resolve_youtube_link",
        "playback_state",
        "prepare_download_match_identity",
        "prepare_spotify_recording_crosswalk",
        "public_spotify_duration_repair_running",
        "query_tracks",
        "resolve_portable_playback_candidate",
        "search_albums",
        "search_artists",
        "search_audio_sources",
        "search_library",
        "search_lyric_candidates",
        "search_radio_stations",
        "search_source",
        "search_tracks",
        "search_live_artists",
        "list_live_shows",
        "list_live_venues",
        "get_live_show",
        "search_live_songs",
        "list_live_collections",
        "list_live_collection_shows",
        "list_composer_works",
        "get_catalog_work",
        "list_work_recordings",
        "search_artist_areas",
        "list_artists_by_area",
        "get_artist_popularity",
        "get_regional_song_chart",
        "get_period_popularity",
        "youtube_upload_dates",
        "ui_list_library_entities",
        "ui_list_tracks_page",
        "wait_for",
    ];

    /// Read tools in `GUEST_ALLOWED` that `guest_access::gate` refuses on purpose even to a guest
    /// with every switch on (host-private state or data the guest UI never needs). Each is
    /// reachable through no permission; keeping them here makes that a decision, not drift.
    const INTENTIONALLY_DENIED: &[&str] = &[
        "get_changes",
        "get_live_bpm",
        "get_live_playback_estimates",
        "get_track_detections",
        "list_genres",
        "get_radio_song_track",
        "wait_for",
        "inspect_audio_source",
        "inspect_source_chapters",
        "analysis_status",
        "assess_download_source",
        "count_assets",
        "get_chart_memberships",
        "get_library_track_membership",
        "get_loudness_analysis_status",
        "get_loudness_settings",
        "get_party_state",
        "get_playlist_enrichment_status",
        "get_playlist_hierarchy",
        "get_playlist_preferences",
        "get_radio_playlist_option",
        "get_selected_analysis",
        "get_asset_by_id",
        "library_stats",
        "list_assets",
        "list_assets_by_ids",
        "list_deleted_collections",
        "list_enrichment_suggestions",
        "list_favorite_track_ids",
        "list_library_albums_for_track",
        "list_library_entities",
        "list_radio_playlist_targets",
        "list_tracks",
        "prepare_download_match_identity",
        "prepare_spotify_recording_crosswalk",
        "public_spotify_duration_repair_running",
        "query_tracks",
        "resolve_portable_playback_candidate",
        "search_audio_sources",
        "search_library",
    ];

    /// Every tool in `GUEST_ALLOWED` is reachable by some permission or listed as intentionally
    /// denied, and the two lists never overlap, so `gate` and `guest_allows` cannot drift apart.
    #[test]
    fn gate_and_the_guest_allow_list_stay_in_sync() {
        use crate::guest_access::{
            catalog_fixtures::{public_artist, public_release},
            gate, GuestPermissions,
        };
        let everything: GuestPermissions = serde_json::from_value(json!({
            "libraryAccess": {"savedLibrary": true, "jellyfin": true, "subsonic": true,
                              "playlists": {"mode": "all"}},
            "searchOnline": true, "playback": "full", "spotify": "playlists", "youtube": "playlists",
            "savePlaylistsOnServer": true, "exportPlaylists": true, "saveToDevice": true,
            "radioStations":{"mode":"all"}, "editPlaylists": {"mode": "all"}, "downloadOnServer": true, "canStartParty": true
        }))
        .unwrap();
        let args = json!({
            "track": {"title": "T", "artist": "A"},
            "visibleTrack": {"trackName": "T", "artistName": "A", "durationSeconds": 1},
            "trackId": "youtube:abcdefghijk", "ids": ["youtube:abcdefghijk"], "collectionId": "p", "collectionIds": ["p"],
            "stationId":"shared:main","playlistId": "p", "view": "collection", "provider": "musicbrainz",
            "sourceIds": ["youtube"], "providers": ["youtube"], "query": "q"
        });
        let registry = burrata_service::catalog::registry();
        let mut unreachable = Vec::new();
        let mut wrongly_listed = Vec::new();
        for name in GUEST_ALLOWED {
            let spec = registry.lookup(name).unwrap_or_else(|| panic!("{name}"));
            // Account tools name their provider in the arguments.
            let reachable = ["musicbrainz", "spotify", "youtube"]
                .iter()
                .any(|provider| {
                    let mut args = args.clone();
                    args["provider"] = json!(provider);
                    // Track lists refuse any argument they do not know.
                    if matches!(*name, "list_tracks_page" | "ui_list_tracks_page") {
                        args = json!({"view": "collection", "collectionId": "p"});
                    }
                    if matches!(*name, "get_library_entity" | "list_library_entity_tracks") {
                        args = json!({"id": "guest-album:x"});
                    }
                    args = match *name {
                        "ui_list_library_entities" => json!({"kind":"album"}),
                        "get_artist_artwork"
                        | "get_artist_collaborations"
                        | "get_artist_discography"
                        | "get_artist_profile"
                        | "get_artist_releases"
                        | "get_artist_tracks" => json!({"artist":public_artist()}),
                        "get_artist_top_tracks" => {
                            json!({"artist":{"provider":"youtube-music","id":"UC1234567890123456789012"}})
                        }
                        "catalog_artist_crosswalk" => {
                            json!({"artist":public_artist(),"name":"Fixture artist"})
                        }
                        "get_release_tracks" => json!({"release":public_release()}),
                        "get_release_editions" => {
                            json!({"release":public_release(),"artist":public_artist()})
                        }
                        _ => args,
                    };
                    gate(&everything, spec, &args).is_ok()
                });
            let listed = INTENTIONALLY_DENIED.contains(name);
            if !reachable && !listed {
                unreachable.push(*name);
            }
            if reachable && listed {
                wrongly_listed.push(*name);
            }
        }
        assert!(
            unreachable.is_empty(),
            "no permission enables: {unreachable:?}"
        );
        assert!(
            wrongly_listed.is_empty(),
            "listed as denied but reachable: {wrongly_listed:?}"
        );
        for name in INTENTIONALLY_DENIED {
            assert!(
                GUEST_ALLOWED.contains(name),
                "{name} is not in GUEST_ALLOWED"
            );
        }
    }

    #[test]
    fn guest_policy_pins_the_allowed_tool_set() {
        let registry = burrata_service::catalog::registry();
        let allowed: Vec<&str> = registry
            .list()
            .iter()
            .filter(|spec| !spec.drives_ui() && guest_allows(spec))
            .map(|spec| spec.name.as_str())
            .collect();
        let mut expected = GUEST_ALLOWED.to_vec();
        expected.sort_unstable();
        let mut got = allowed.clone();
        got.sort_unstable();
        assert_eq!(got, expected);
        // Neither album playback nor delegated party control grants host settings access.
        for name in [
            "set_loudness_settings",
            "measure_album_loudness",
            "set_party_settings",
            "get_party",
        ] {
            assert!(!guest_allows(registry.lookup(name).unwrap()));
        }
        // Guests are read-only, whatever the deny list says.
        assert!(registry
            .list()
            .iter()
            .filter(|spec| guest_allows(spec))
            .all(|spec| spec.scope == Scope::Read));
        // The deny list names only real read tools, sorted-insensitive and unique.
        for name in GUEST_DENIED_READ {
            let spec = registry.lookup(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(spec.scope, Scope::Read, "{name}");
        }
        let unique: std::collections::HashSet<_> = GUEST_DENIED_READ.iter().collect();
        assert_eq!(unique.len(), GUEST_DENIED_READ.len());
        // Server settings, paths, connector state, credentials, tokens and
        // device lists are never guest-readable: no allowed tool may look
        // like one (get_settings is allowed only through its filtered subset).
        for name in &allowed {
            for word in [
                "connection",
                "credential",
                "token",
                "device",
                "slskd",
                "lidarr",
                "jellyfin",
                "backup",
                "directory",
                "dependenc",
                "audit",
                "diagnos",
                "organize",
                "relocate",
            ] {
                assert!(
                    !name.contains(word),
                    "{name} is guest-allowed but looks server-private ({word})"
                );
            }
        }
    }

    /// Every tool a party guest sees or may call: an allow-list, so a new
    /// tool is denied until it is named in `PARTY_GUEST_TOOLS`.
    const PARTY_GUEST_ALLOWED: &[&str] = &[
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
        "get_lyrics",
        "search_lyric_candidates",
        "select_lyric_candidate",
        "catalog_artist_suggestions",
        "get_artist_discography",
        "get_artist_top_tracks",
        "get_capabilities",
        "get_library_entity",
        "get_party_state",
        "get_playback_snapshot",
        "get_playlist",
        "get_playlist_artwork",
        "get_track",
        "get_tracks",
        "list_collections",
        "list_library_entity_tracks",
        "list_playlists",
        "list_tracks_page",
        "party_add_to_queue",
        "party_control",
        "party_rename_self",
        "party_set_paused",
        "party_vote_skip",
        "playback_state",
        "search_albums",
        "search_artists",
        "search_source",
        "search_tracks",
        "ui_list_library_entities",
        "ui_list_tracks_page",
    ];

    #[test]
    fn guest_playback_isolation_legacy_party_and_owner() {
        let policy = RemotePolicy {
            remote_manage: false,
        };
        let registry = burrata_service::catalog::registry();
        let mut legacy = device(Tier::Read);
        legacy.name = format!("{}legacy", crate::tokens::GUEST_PREFIX);
        let mut party = legacy.clone();
        party.name = format!("{}test", crate::tokens::PARTY_GUEST_PREFIX);
        let owner = device(Tier::Manage);
        for name in ["get_app_status", "burrata_update"] {
            let spec = registry.lookup(name).unwrap();
            assert!(policy.check_device(&legacy, spec).is_err());
            assert!(policy.check_device(&party, spec).is_err());
        }
        for name in ["pause_playback", "queue_tracks", "get_stream_beats"] {
            let spec = registry.lookup(name).unwrap();
            assert!(policy.check_device(&legacy, spec).is_err(), "{name}");
            assert!(policy.check_device(&party, spec).is_err(), "{name}");
            assert!(policy.check_device(&owner, spec).is_ok(), "{name}");
        }
        for name in crate::party::GUEST_TOOLS {
            let spec = registry.lookup(name).unwrap();
            assert!(policy.check_device(&legacy, spec).is_err(), "{name}");
            assert!(policy.check_device(&party, spec).is_ok(), "{name}");
        }
    }

    #[test]
    fn party_guest_policy_pins_the_allowed_tool_set() {
        let registry = burrata_service::catalog::registry();
        let party = Device {
            id: "g1".into(),
            name: format!("{}x", crate::tokens::PARTY_GUEST_PREFIX),
            tier: Tier::Read,
            sync_allowed: false,
            device_type: crate::device_access::DeviceType::Browser,
            permissions: None,
        };
        assert!(party.is_party_guest());
        let policy = RemotePolicy {
            remote_manage: false,
        };
        let mut got: Vec<&str> = registry
            .list()
            .iter()
            .filter(|spec| !spec.drives_ui() && policy.visible_to(&party, spec))
            .map(|spec| spec.name.as_str())
            .collect();
        got.sort_unstable();
        let mut expected = PARTY_GUEST_ALLOWED.to_vec();
        expected.sort_unstable();
        assert_eq!(got, expected);
        // Every allow-listed name is a real tool, and nothing outside the
        // lists is reachable: a tool absent from both is denied.
        for name in crate::party::PARTY_GUEST_TOOLS
            .iter()
            .chain(crate::party::PARTY_PAGES)
        {
            assert!(registry.lookup(name).is_some(), "{name}");
        }
        for spec in registry.list() {
            let named = crate::party::PARTY_GUEST_TOOLS.contains(&spec.name.as_str())
                || crate::party::PARTY_PAGES.contains(&spec.name.as_str())
                || crate::party::is_library_read_tool(&spec.name);
            if !named {
                assert!(
                    !policy.visible_to(&party, spec),
                    "{} must be denied to party guests",
                    spec.name
                );
            }
        }
        // Server-private tools and the owner's party controls stay denied.
        for name in [
            "get_party",
            "party_start",
            "party_end",
            "set_party_settings",
            "get_settings",
            "get_network_share",
            "create_share_invite",
            "get_artist_overrides",
            "list_track_info_files",
        ] {
            if let Some(spec) = registry.lookup(name) {
                assert!(
                    policy.check_device(&party, spec).is_err(),
                    "{name} must be denied to party guests"
                );
            }
        }
    }

    #[test]
    fn guest_settings_keep_only_display_preferences() {
        let mut settings = serde_json::json!({
            "theme": "dark",
            "musicDirectory": "/srv/music",
            "ytDlpPath": "/usr/bin/yt-dlp",
            "ffmpegPath": "/usr/bin/ffmpeg",
            "playlistDirectories": ["/x"],
            "preferredDownloadSource": "soulseek",
            "crossfadeSeconds": 4,
            "markMissingDownloads": true,
        });
        guest_settings(&mut settings);
        assert_eq!(
            settings,
            serde_json::json!({"theme":"dark","crossfadeSeconds":4,"markMissingDownloads":true})
        );
    }

    #[test]
    fn embedded_local_tools_need_the_embedded_session_on_loopback() {
        let mut embedded = device(Tier::Manage);
        embedded.name = format!("{}abc123", crate::tokens::EMBEDDED_PREFIX);
        let paired = device(Tier::Manage);
        for name in EMBEDDED_LOCAL_TOOLS {
            assert!(is_catastrophic(name), "{name}");
            assert!(embedded_local_allows(&embedded, true, name), "{name}");
            assert!(
                !embedded_local_allows(&embedded, false, name),
                "{name} off loopback"
            );
            assert!(
                !embedded_local_allows(&paired, true, name),
                "{name} for a paired device"
            );
        }
        let mut read_only = embedded.clone();
        read_only.tier = Tier::Read;
        assert!(!embedded_local_allows(&read_only, true, "restore_backup"));
        assert!(!embedded_local_allows(&embedded, true, "factory_reset"));
        assert!(!embedded_local_allows(&embedded, true, "wipe_library"));
    }

    #[test]
    fn the_embedded_session_deletes_without_the_remote_two_step_and_nothing_else_changes() {
        let policy = RemotePolicy {
            remote_manage: true,
        };
        let mut embedded = device(Tier::Manage);
        embedded.name = format!("{}abc123", crate::tokens::EMBEDDED_PREFIX);
        assert!(embedded.is_embedded());
        // Ordinary deletions are allowed outright for the app's own session.
        for tool in ["delete_track_bookmark", "remove_playlist_entries"] {
            if registry().lookup(tool).is_some() {
                assert_eq!(
                    policy.check_device(&embedded, spec(tool)),
                    Ok(Verdict::Allow),
                    "{tool}"
                );
            }
        }
        // A paired or LAN owner session (manage tier, ordinary name) still gets the two-step or a refusal.
        let paired = device(Tier::Manage);
        assert!(!paired.is_embedded());
        assert!(policy
            .check_device(&paired, spec("delete_track_bookmark"))
            .is_err());
        assert_eq!(
            policy.check_device(&device(Tier::Admin), spec("delete_track_bookmark")),
            Ok(Verdict::NeedsConfirmation)
        );
        // Catastrophic tools stay refused, even for the embedded session.
        for tool in CATASTROPHIC_NAMES {
            if registry().lookup(tool).is_some() {
                assert!(
                    policy.check_device(&embedded, spec(tool)).is_err(),
                    "{tool}"
                );
            }
        }
    }
}
