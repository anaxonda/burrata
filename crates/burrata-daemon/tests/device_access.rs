//! Paired devices hold per-category switches. These tests pin how an older token file (written before
//! switches and device types existed) is read, and that each switch decides what a device may call.
use burrata_daemon::{
    device_access::{self, DevicePermissions, DeviceType},
    remote::RemotePolicy,
    tokens::{Tier, TokenStore, TOKENS_FILE},
};
use burrata_service::catalog::registry;
use serde_json::{json, Value};

/// An old-format token file: the fields only the version before switches wrote.
fn old_file(dir: &std::path::Path) -> (Vec<String>, Vec<String>) {
    let store = TokenStore::open(dir).unwrap();
    let mut ids = Vec::new();
    let mut tokens = Vec::new();
    for (name, tier) in [
        ("Pixel (desktop link)", Tier::Control),
        ("junco link", Tier::Manage),
        ("Quiet app", Tier::Read),
        ("Firefox 5a1b2c", Tier::Manage),
    ] {
        let (info, token) = store.create(name, tier).unwrap();
        ids.push(info.id);
        tokens.push(token);
    }
    drop(store);
    let path = dir.join(TOKENS_FILE);
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let records = file["tokens"].as_array_mut().unwrap();
    // The phone and junco links were let sync by their owner; the last is a browser session (it expires).
    records[0]["syncAllowed"] = json!(true);
    records[1]["syncAllowed"] = json!(true);
    records[3]["expiresAt"] = json!("2099-01-01T00:00:00Z");
    for record in records.iter() {
        assert!(record.get("deviceType").is_none() && record.get("permissions").is_none());
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&file).unwrap()).unwrap();
    (ids, tokens)
}

#[test]
fn an_old_token_file_keeps_its_sync_linked_apps_apps_and_their_sync_working() {
    let dir = tempfile::tempdir().unwrap();
    let (ids, tokens) = old_file(dir.path());
    let store = TokenStore::open(dir.path()).unwrap();
    let kind = |id: &str| {
        store
            .list()
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .unwrap()
    };
    // The desktop-phone and desktop-junco links stay apps, keep sync, and keep what their tier allowed.
    let phone = kind(&ids[0]);
    assert_eq!(phone.device_type, DeviceType::App);
    assert!(phone.sync_allowed && phone.permissions.syncs());
    assert!(phone.permissions.control_here() && !phone.permissions.settings);
    let junco = kind(&ids[1]);
    assert_eq!(junco.device_type, DeviceType::App);
    assert!(junco.permissions.syncs() && junco.permissions.settings && !junco.permissions.delete);
    // An app that never synced is still an app, so the owner can still switch sync on for it.
    assert_eq!(kind(&ids[2]).device_type, DeviceType::App);
    store.set_sync(&ids[2], false).unwrap();
    // A browser session is a browser and has no sync.
    let browser = kind(&ids[3]);
    assert_eq!(browser.device_type, DeviceType::Browser);
    assert!(!browser.permissions.syncs());
    assert!(
        store.set_sync(&ids[3], true).is_err(),
        "a browser cannot be given sync"
    );

    // Enforcement: the synced apps may call the sync tools without remote manage; the browser may not.
    let policy = RemotePolicy {
        remote_manage: false,
    };
    let sync_tool = registry().lookup("start_device_sync").unwrap();
    for (n, allowed) in [(0, true), (1, true), (3, false)] {
        let device = store.authenticate(&tokens[n]).unwrap();
        assert_eq!(
            policy.check_device(&device, sync_tool).is_ok(),
            allowed,
            "{}",
            device.name
        );
    }
    // The records are read, not rewritten into a different meaning: the file still has no switches until one changes.
    let again = TokenStore::open(dir.path()).unwrap();
    assert_eq!(
        again
            .list()
            .unwrap()
            .into_iter()
            .find(|i| i.id == ids[1])
            .unwrap()
            .permissions,
        junco.permissions
    );
    assert_eq!(device_access::derive_tier(&junco.permissions), Tier::Manage);
}

#[test]
fn each_switch_decides_what_a_paired_device_may_call_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::open(dir.path()).unwrap();
    let (info, token) = store.create("tablet", Tier::Read).unwrap();
    let policy = RemotePolicy {
        remote_manage: true,
    };
    let may = |tool: &str| {
        let device = store.authenticate(&token).unwrap();
        policy
            .check_device(&device, registry().lookup(tool).unwrap())
            .is_ok()
    };
    assert!(may("list_playlists") && !may("pause_playback") && !may("update_settings"));
    let mut perms = DevicePermissions::default();
    perms.shared.library = burrata_daemon::guest_access::PlaylistAccess::all();
    perms.shared.playback = burrata_daemon::guest_access::PlaybackAccess::Full;
    store.set_permissions(&info.id, perms.clone()).unwrap();
    assert!(may("pause_playback") && !may("update_settings") && !may("connect_jellyfin"));
    perms.settings = true;
    store.set_permissions(&info.id, perms.clone()).unwrap();
    assert!(may("update_settings") && !may("connect_jellyfin") && !may("delete_track_file"));
    perms.connections = true;
    store.set_permissions(&info.id, perms.clone()).unwrap();
    assert!(may("connect_jellyfin") && !may("delete_track_file"));
    // Deleting is its own switch, and Allow all except deletion does not include it.
    store
        .set_permissions(&info.id, DevicePermissions::full(DeviceType::App))
        .unwrap();
    assert!(may("update_settings") && !may("delete_track_file"));
    perms.delete = true;
    store.set_permissions(&info.id, perms).unwrap();
    assert!(may("delete_track_file"));
}
