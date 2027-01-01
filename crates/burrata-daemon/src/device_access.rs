//! What a paired device may do, as per-category switches (no access levels). The record is the
//! guests' [`GuestPermissions`] (Library, Playback, Downloads) extended with the switches only a
//! device can hold: sync, settings, connections and deleting. The token tier that enforcement
//! still uses is derived from these switches ([`derive_tier`]); it is never the source of truth.
//!
//! Which switches exist depends on the kind of device, set when it pairs ([`DeviceType`]): a web
//! browser uses the host's library directly and never holds a sync switch, so it can never receive
//! synced connection secrets; a server (hub) holds only the sync switches.
use crate::guest_access::{GuestPermissions, PlaybackAccess, PlaylistAccess, Reach};
use crate::tokens::{Device, Tier};
use burrata_service::{CommandError, CommandSpec, Effect, ErrorCode, Scope};
use serde::{Deserialize, Serialize};

/// How a device paired. Set from the pairing path, never from a user agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceType {
    /// A Burrata app (desktop or phone).
    App,
    /// A web browser paired through the web page (the most restrictive default).
    #[default]
    Browser,
    /// A Burrata server acting as a hub.
    Server,
}

impl DeviceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            DeviceType::App => "app",
            DeviceType::Browser => "browser",
            DeviceType::Server => "server",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "app" => Some(Self::App),
            "browser" => Some(Self::Browser),
            "server" => Some(Self::Server),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DevicePermissions {
    /// Library, Playback and Downloads: the same switches a guest has.
    #[serde(flatten)]
    pub shared: GuestPermissions,
    /// Sync this device's library and history with this one.
    pub sync_library: bool,
    /// Sync connections (sealed sign-ins). Never for a web browser.
    pub sync_connections: bool,
    /// Settings: change how this server or computer is set up.
    pub settings: bool,
    /// Connections: sign-ins and sources (Spotify, Soulseek, Jellyfin and the rest).
    pub connections: bool,
    /// Deleting: off unless switched on, and separate from everything else.
    pub delete: bool,
}

impl DevicePermissions {
    /// Everything this kind of device can hold, on except Deleting: the "Allow all except deletion" preset for the owner's own devices.
    pub fn full(kind: DeviceType) -> Self {
        normalize(
            Self {
                shared: GuestPermissions {
                    library: PlaylistAccess::all(),
                    search_online: true,
                    playback: PlaybackAccess::Full,
                    browser_playlists: true,
                    save_playlists_on_server: true,
                    export_playlists: true,
                    edit_playlists: PlaylistAccess::all(),
                    save_to_device: true,
                    download_on_server: true,
                    ..GuestPermissions::default()
                },
                sync_library: true,
                sync_connections: true,
                settings: true,
                connections: true,
                // Deleting is its own decision: "Allow all except deletion" never includes it.
                delete: false,
            },
            kind,
        )
    }

    pub fn control_here(&self) -> bool {
        self.shared.playback >= PlaybackAccess::Full
    }
    pub fn edits_library(&self) -> bool {
        self.shared.edit_playlists.mode == Reach::All
    }
    pub fn syncs(&self) -> bool {
        self.sync_library || self.sync_connections
    }
    /// Settings, Connections or Deleting is on: these need an encrypted (HTTPS) connection.
    pub fn manages(&self) -> bool {
        self.settings || self.connections || self.delete
    }
}

/// What a device of `kind` can hold: a browser has no sync switch; a server only the sync ones.
pub fn normalize(mut perms: DevicePermissions, kind: DeviceType) -> DevicePermissions {
    match kind {
        DeviceType::App => {}
        DeviceType::Browser => {
            perms.sync_library = false;
            perms.sync_connections = false;
        }
        DeviceType::Server => {
            let (sync_library, sync_connections) = (perms.sync_library, perms.sync_connections);
            perms = DevicePermissions {
                sync_library,
                sync_connections,
                ..Default::default()
            };
        }
    }
    perms
}

/// Whether `kind` may hold each switch, for the UI to hide the rest. Same answer the server enforces.
pub fn available(kind: DeviceType) -> serde_json::Value {
    let app = kind == DeviceType::App;
    let server = kind == DeviceType::Server;
    serde_json::json!({
        "library": !server, "playback": !server, "downloads": !server,
        "syncLibrary": app || server, "syncConnections": app || server,
        "settings": !server, "connections": !server, "delete": !server,
    })
}

/// The tier enforcement still uses, from the switches.
pub fn derive_tier(perms: &DevicePermissions) -> Tier {
    if perms.delete {
        // Remote deletions are the admin tier's two-step flow; the Deleting switch is what grants it.
        Tier::Admin
    } else if perms.manages() {
        Tier::Manage
    } else if perms.control_here() || perms.edits_library() || perms.shared.download_on_server {
        Tier::Control
    } else {
        Tier::Read
    }
}

/// The switches a record made before switches existed is held to: what its tier could do.
pub fn from_tier(tier: Tier, kind: DeviceType, sync_allowed: bool) -> DevicePermissions {
    let mut perms = match tier {
        Tier::Admin => DevicePermissions {
            delete: true,
            ..DevicePermissions::full(DeviceType::App)
        },
        Tier::Manage => DevicePermissions::full(DeviceType::App),
        Tier::Control => DevicePermissions {
            shared: GuestPermissions {
                library: PlaylistAccess::all(),
                search_online: true,
                playback: PlaybackAccess::Full,
                browser_playlists: true,
                save_playlists_on_server: true,
                export_playlists: true,
                edit_playlists: PlaylistAccess::all(),
                save_to_device: true,
                download_on_server: true,
                ..GuestPermissions::default()
            },
            ..Default::default()
        },
        Tier::Read => DevicePermissions {
            shared: GuestPermissions {
                library: PlaylistAccess::all(),
                search_online: true,
                browser_playlists: true,
                save_to_device: true,
                ..GuestPermissions::default()
            },
            ..Default::default()
        },
        Tier::Downloads => DevicePermissions {
            shared: GuestPermissions {
                download_on_server: true,
                ..GuestPermissions::default()
            },
            ..Default::default()
        },
    };
    if sync_allowed {
        perms.sync_library = true;
        perms.sync_connections = true;
    }
    normalize(perms, kind)
}

/// A short summary for the devices list: "Allow all except deletion", or the categories that are on.
pub fn summary(perms: &DevicePermissions, kind: DeviceType) -> String {
    if perms == &DevicePermissions::full(kind) && kind != DeviceType::Server {
        return "Allow all except deletion".into();
    }
    let mut parts = Vec::new();
    if perms.shared.library.mode != Reach::None {
        parts.push("Library");
    }
    if perms.control_here() || perms.shared.playback == PlaybackAccess::Queue {
        parts.push("Playback");
    }
    if perms.syncs() {
        parts.push("Sync");
    }
    if perms.shared.download_on_server || perms.shared.save_to_device {
        parts.push("Downloads");
    }
    if perms.settings || perms.connections {
        parts.push("Settings");
    }
    if perms.delete {
        parts.push("Deleting");
    }
    if parts.is_empty() {
        "Paired only".into()
    } else {
        parts.join(" · ")
    }
}

/// Tools that sign in to, configure or forget a source or account: the Connections switch.
fn is_connection_tool(name: &str) -> bool {
    ["connect_", "disconnect_", "link_", "unlink_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || ["connection", "connector", "credential", "sign_in"]
            .iter()
            .any(|part| name.contains(part))
}

fn denied(name: &str, switch: &str) -> CommandError {
    CommandError::new(
        ErrorCode::TokenScopeDenied,
        format!("{name} needs the {switch} switch, which is off for this device"),
    )
}

/// Whether a device holding `perms` may call `spec`: every switch the tool's effects need must be on.
/// The tier check ([`crate::remote::RemotePolicy::check`]) still applies on top; sync tools are
/// answered by the sync switches before this.
pub fn gate(perms: &DevicePermissions, spec: &CommandSpec) -> Result<(), CommandError> {
    let name = spec.name.as_str();
    let has = |effect: Effect| spec.effects.contains(effect);
    if has(Effect::Destructive) && !perms.delete {
        return Err(denied(name, "Deleting"));
    }
    if has(Effect::Playback) && !perms.control_here() {
        return Err(denied(name, "Playback"));
    }
    match spec.scope {
        Scope::Read => {
            if crate::party::is_library_read_tool(name) && perms.shared.library.mode == Reach::None
            {
                return Err(denied(name, "Library"));
            }
        }
        Scope::Control => {
            // Deletion-class playlist changes still use the remote deletion policy.
            if !perms.edits_library()
                && (crate::guest_access::playlist_write(name)
                    || matches!(
                        name,
                        "create_collection" | "rename_collection" | "add_to_collection"
                    ))
                && crate::remote::classify(spec) != crate::remote::Class::Deletion
            {
                return Err(denied(name, "Edit playlists"));
            }
            if !(perms.control_here() || perms.edits_library()) {
                return Err(denied(name, "Playback or Library editing"));
            }
            if has(Effect::Downloads) && !perms.shared.download_on_server {
                return Err(denied(name, "Downloads"));
            }
        }
        Scope::Manage => {
            let connection = has(Effect::ProviderAccount) || is_connection_tool(name);
            if connection && !perms.connections {
                return Err(denied(name, "Connections"));
            }
            if !connection && (has(Effect::Settings) || has(Effect::Filesystem)) && !perms.settings
            {
                return Err(denied(name, "Settings"));
            }
            if has(Effect::Downloads) && !perms.shared.download_on_server && !perms.settings {
                return Err(denied(name, "Downloads"));
            }
            if !perms.manages() {
                return Err(denied(name, "Settings"));
            }
        }
    }
    Ok(())
}

/// The device's switches: the saved record, or what its tier allowed before switches existed.
pub fn of(device: &Device) -> DevicePermissions {
    device
        .permissions
        .clone()
        .unwrap_or_else(|| from_tier(device.tier, device.device_type, device.sync_allowed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tier_follows_the_switches_and_full_access_is_one_preset() {
        let full = DevicePermissions::full(DeviceType::App);
        assert_eq!(derive_tier(&full), Tier::Manage);
        assert_eq!(summary(&full, DeviceType::App), "Allow all except deletion");
        let mut some = DevicePermissions::default();
        some.shared.library = PlaylistAccess::all();
        assert_eq!(derive_tier(&some), Tier::Read);
        some.shared.playback = PlaybackAccess::Full;
        assert_eq!(derive_tier(&some), Tier::Control);
        assert_eq!(summary(&some, DeviceType::App), "Library · Playback");
        some.settings = true;
        assert_eq!(derive_tier(&some), Tier::Manage);
        some.delete = true;
        assert_eq!(derive_tier(&some), Tier::Admin);
        assert!(summary(&some, DeviceType::App).ends_with("Deleting"));
    }

    #[test]
    fn a_browser_never_holds_sync_and_a_server_only_sync() {
        let full = DevicePermissions::full(DeviceType::Browser);
        assert!(!full.sync_library && !full.sync_connections && full.settings && !full.delete);
        let server = DevicePermissions::full(DeviceType::Server);
        assert!(server.sync_library && server.sync_connections);
        assert!(!server.settings && !server.delete && server.shared.library.mode == Reach::None);
        assert_eq!(
            derive_tier(&DevicePermissions {
                delete: true,
                ..full
            }),
            Tier::Admin
        );
        let mut asked = DevicePermissions::default();
        asked.sync_connections = true;
        assert!(!normalize(asked, DeviceType::Browser).sync_connections);
        assert_eq!(available(DeviceType::Browser)["syncConnections"], false);
        assert_eq!(available(DeviceType::App)["syncConnections"], true);
        assert_eq!(available(DeviceType::Server)["library"], false);
    }

    #[test]
    fn older_records_keep_what_their_tier_could_do() {
        let control = from_tier(Tier::Control, DeviceType::App, false);
        assert!(control.control_here() && control.edits_library());
        assert!(!control.settings && !control.delete && !control.syncs());
        let read = from_tier(Tier::Read, DeviceType::Browser, false);
        assert!(!read.control_here() && read.shared.library.mode == Reach::All);
        let owner = from_tier(Tier::Manage, DeviceType::App, false);
        assert_eq!(owner, DevicePermissions::full(DeviceType::App));
        // A browser left over from before is held to browser switches even when it was an owner.
        let browser = from_tier(Tier::Manage, DeviceType::Browser, true);
        assert!(!browser.syncs() && browser.settings);
        assert_eq!(derive_tier(&control), Tier::Control);
    }

    fn spec(name: &str) -> &'static burrata_service::CommandSpec {
        burrata_service::catalog::registry()
            .lookup(name)
            .unwrap_or_else(|| panic!("{name}"))
    }

    fn base() -> DevicePermissions {
        let mut perms = DevicePermissions::default();
        perms.shared.library = PlaylistAccess::all();
        perms
    }

    #[test]
    fn playback_and_ordinary_playlist_writes_require_their_own_switches() {
        let mut editing = base();
        editing.shared.edit_playlists = PlaylistAccess::all();
        editing.settings = true;
        let mut playing = base();
        playing.shared.playback = PlaybackAccess::Full;
        playing.settings = true;

        for name in [
            "playback_command",
            "set_pause_after",
            "measure_output_delay",
        ] {
            assert!(gate(&editing, spec(name)).is_err(), "{name}");
            assert!(gate(&playing, spec(name)).is_ok(), "{name}");
        }
        for name in [
            "create_playlist",
            "add_tracks_to_playlist",
            "append_playlist_entries",
            "move_playlist_entry",
            "create_collection",
            "rename_collection",
            "add_to_collection",
        ] {
            assert!(gate(&editing, spec(name)).is_ok(), "{name}");
            assert!(gate(&playing, spec(name)).is_err(), "{name}");
        }

        // A retained legacy Queue value must not supply full playback access.
        editing.shared.playback = PlaybackAccess::Queue;
        for name in ["queue_tracks", "playback_command", "set_pause_after"] {
            assert!(gate(&editing, spec(name)).is_err(), "{name}");
        }

        // Removing occurrences remains subject to the remote deletion policy,
        // rather than gaining a new requirement in this switch gate.
        assert!(gate(&playing, spec("remove_playlist_entries")).is_ok());
    }

    #[test]
    fn every_switch_gates_exactly_its_tools() {
        let library_only = base();
        assert!(gate(&library_only, spec("list_playlists")).is_ok());
        // Library off hides the library reads.
        assert!(gate(&DevicePermissions::default(), spec("list_tracks")).is_err());
        // Playback effects need Control playback here.
        assert!(gate(&library_only, spec("pause_playback")).is_err());
        let mut playing = base();
        playing.shared.playback = PlaybackAccess::Full;
        assert!(gate(&playing, spec("pause_playback")).is_ok());
        assert!(gate(&playing, spec("update_settings")).is_err());
        // Editing playlists is its own switch.
        let mut editing = base();
        editing.shared.edit_playlists = PlaylistAccess::all();
        assert!(gate(&editing, spec("add_tracks_to_playlist")).is_ok());
        // Downloads on the server are a switch of their own, even for a device that controls.
        assert!(gate(&playing, spec("download_on_server")).is_err());
        playing.shared.download_on_server = true;
        assert!(gate(&playing, spec("download_on_server")).is_ok());
        // Settings, Connections and Deleting are separate: each opens only its own tools.
        let mut settings = base();
        settings.settings = true;
        assert!(gate(&settings, spec("update_settings")).is_ok());
        assert!(gate(&settings, spec("connect_jellyfin")).is_err());
        assert!(gate(&settings, spec("save_connections")).is_err());
        let mut connections = base();
        connections.connections = true;
        assert!(gate(&connections, spec("connect_jellyfin")).is_ok());
        assert!(gate(&connections, spec("save_connections")).is_ok());
        assert!(gate(&connections, spec("update_settings")).is_err());
        let all_but_delete = DevicePermissions {
            delete: false,
            ..DevicePermissions::full(DeviceType::App)
        };
        let destructive = ["delete_track_file", "clear_playback_history"]
            .into_iter()
            .find(|name| burrata_service::catalog::registry().lookup(name).is_some())
            .expect("a deleting tool");
        assert!(gate(&all_but_delete, spec(destructive)).is_err());
        let with_delete = DevicePermissions {
            delete: true,
            ..DevicePermissions::full(DeviceType::App)
        };
        assert!(gate(&with_delete, spec(destructive)).is_ok());
    }
}
