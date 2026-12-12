//! Device sync between in-process daemons: pairing, hub relay, convergence,
//! sealed connection secrets, group removal, unlink.
use burrata_core::models::Track;
use burrata_daemon::{
    start, sync_peers::StoredPeerDirectory, tokens::Tier, DaemonConfig, RunningDaemon,
};
use burrata_providers::connections::CredentialStore;
use burrata_service::device_sync::{
    connections::{jellyfin_create_key, BuiltinConnections, ConnItem, ConnectionsHost, SignInHost},
    DeviceSyncService, PeerDirectory,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct MemoryKeyring(Mutex<HashMap<String, String>>);
impl CredentialStore for MemoryKeyring {
    fn get(&self, p: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(p).cloned())
    }
    fn set(&self, p: &str, s: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(p.into(), s.into());
        Ok(())
    }
    fn delete(&self, p: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(p);
        Ok(())
    }
}

struct Node {
    name: String,
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    keyring: Arc<MemoryKeyring>,
}

async fn node(name: &str, hub: bool) -> Node {
    let dir = tempfile::tempdir().unwrap();
    let keyring = Arc::new(MemoryKeyring::default());
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    config.credentials = Some(keyring.clone());
    config.sync_name = Some(name.into());
    config.sync_hub = Some(hub);
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    Node {
        name: name.into(),
        dir,
        daemon,
        keyring,
    }
}

impl Node {
    fn sync(&self) -> Arc<DeviceSyncService> {
        self.daemon.service.ctx.device_sync.clone().unwrap()
    }
    fn store(&self) -> Arc<burrata_store::storage::Store> {
        self.daemon.service.ctx.store.clone()
    }
    /// `self` pairs as an owner-tier client of `server` (as after Pair in the app).
    fn pair_to(&self, server: &Node, tier: Tier) -> String {
        self.pair_to_with_token(server, tier).0
    }
    fn pair_to_with_token(&self, server: &Node, tier: Tier) -> (String, String) {
        let token = server.daemon.devices.create(&self.name, tier).unwrap().1;
        let address = format!(
            "https://127.0.0.1:{}",
            server.daemon.network_addr.unwrap().port()
        );
        let id = StoredPeerDirectory::new(self.dir.path(), self.keyring.clone())
            .add(
                &server.name,
                &address,
                server.daemon.tls_fingerprint.as_deref(),
                &token,
            )
            .unwrap();
        (id, token)
    }
    fn track(&self, id: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            artist: "Artist".into(),
            title: format!("Song {id}"),
            ..Track::default()
        }
    }
    fn playlist_ids(&self, pid: &str) -> Vec<String> {
        self.store()
            .list_playlist_occurrences(pid)
            .unwrap()
            .iter()
            .map(|o| o.listing_id.clone())
            .collect()
    }
}

fn all() -> Value {
    json!(["library", "history", "settings", "connections"])
}

fn cats(v: Value) -> Vec<String> {
    serde_json::from_value(v).unwrap()
}

/// Full two-device confirmation: request, accept on the responder, code on the initiator.
async fn join(initiator: &Node, responder: &Node, categories: Value) {
    initiator
        .sync()
        .start(&responder.name, cats(categories), false)
        .await
        .unwrap();
    // The code is only visible on the responder after it accepts.
    let before = responder.sync().status().unwrap();
    assert!(
        before["incoming"][0]["code"].is_null(),
        "no code before accepting"
    );
    responder.sync().accept(None, true, None).unwrap();
    let code = responder.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    initiator
        .sync()
        .confirm(&responder.name, &code)
        .await
        .unwrap();
}

async fn sync_all(nodes: &[&Node]) {
    for _ in 0..2 {
        for n in nodes {
            n.sync().sync_now(None).await.unwrap();
        }
    }
}

fn peer_state(node: &Node, name: &str) -> String {
    node.sync().status().unwrap()["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .map(|p| p["state"].as_str().unwrap().to_owned())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_needs_both_devices_the_right_code_and_an_owner_token() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    desktop
        .sync()
        .start("Phone", cats(all()), false)
        .await
        .unwrap();
    // Confirming before the other side accepted fails; a wrong code fails.
    assert!(desktop.sync().confirm("Phone", "000000").await.is_err());
    phone.sync().accept(None, true, None).unwrap();
    let code = phone.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let wrong = if code == "111111" { "222222" } else { "111111" };
    assert!(desktop.sync().confirm("Phone", wrong).await.is_err());
    desktop.sync().confirm("Phone", &code).await.unwrap();
    assert_eq!(peer_state(&desktop, "Phone"), "active");
    assert_eq!(peer_state(&phone, "Desktop"), "active");
    let group = desktop.store().sync_group_id().unwrap();
    assert_eq!(
        phone.store().sync_group_id().unwrap(),
        group,
        "joining adds the device to the group"
    );

    // A control-tier (non-owner) token can not use the peer channel.
    let reader = node("Reader", false).await;
    reader.pair_to(&phone, Tier::Control);
    let error = reader
        .sync()
        .start("Phone", cats(all()), false)
        .await
        .unwrap_err();
    assert!(error.message.contains("owner"), "{}", error.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn library_syncs_both_ways_and_concurrent_edits_converge() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    let pid = desktop.store().create_collection("Road").unwrap().id;
    desktop
        .store()
        .replace_playlist_entries(
            &pid,
            &[desktop.track("1"), desktop.track("2"), desktop.track("3")],
        )
        .unwrap();
    desktop
        .store()
        .set_note("artist", "name:a", "A", "from desktop", None)
        .unwrap();
    phone
        .store()
        .set_note("album", "album:a|b", "B", "from phone", None)
        .unwrap();
    sync_all(&[&desktop, &phone]).await;
    assert_eq!(
        phone.playlist_ids(&pid),
        ["fixture:1", "fixture:2", "fixture:3"]
    );
    assert_eq!(
        desktop
            .store()
            .get_note("album", "album:a|b")
            .unwrap()
            .unwrap()
            .body,
        "from phone"
    );
    // Concurrent: desktop reorders, phone appends; both edit the same note.
    desktop
        .store()
        .replace_playlist_entries(
            &pid,
            &[desktop.track("3"), desktop.track("1"), desktop.track("2")],
        )
        .unwrap();
    phone
        .store()
        .replace_playlist_entries(
            &pid,
            &[
                phone.track("1"),
                phone.track("2"),
                phone.track("3"),
                phone.track("4"),
            ],
        )
        .unwrap();
    desktop
        .store()
        .set_note("artist", "name:a", "A", "d2", None)
        .unwrap();
    phone
        .store()
        .set_note("artist", "name:a", "A", "p2", None)
        .unwrap();
    sync_all(&[&desktop, &phone]).await;
    assert_eq!(desktop.playlist_ids(&pid), phone.playlist_ids(&pid));
    assert_eq!(desktop.playlist_ids(&pid).len(), 4);
    assert_eq!(
        desktop
            .store()
            .get_note("artist", "name:a")
            .unwrap()
            .unwrap()
            .body,
        phone
            .store()
            .get_note("artist", "name:a")
            .unwrap()
            .unwrap()
            .body
    );
    let status = desktop.sync().status().unwrap();
    assert_eq!(status["peers"][0]["pendingLocal"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_catches_up_from_the_hub_alone_and_edits_converge_through_it() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    // The phone joins the group through the hub (any member works).
    join(&phone, &hub, all()).await;
    assert_eq!(
        phone.store().sync_group_id().unwrap(),
        desktop.store().sync_group_id().unwrap()
    );

    let pid = desktop.store().create_collection("Mix").unwrap().id;
    desktop
        .store()
        .replace_playlist_entries(&pid, &[desktop.track("1"), desktop.track("2")])
        .unwrap();
    desktop
        .store()
        .set_note("artist", "name:x", "X", "offline edit", None)
        .unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    // The desktop goes away; the phone is online only with the hub.
    desktop.daemon.shutdown().await;
    phone.sync().sync_now(None).await.unwrap();
    assert_eq!(phone.playlist_ids(&pid), ["fixture:1", "fixture:2"]);
    assert_eq!(
        phone
            .store()
            .get_note("artist", "name:x")
            .unwrap()
            .unwrap()
            .body,
        "offline edit"
    );
    let status = phone.sync().status().unwrap();
    assert_eq!(status["syncedVia"][0], "Home server");
    assert_eq!(status["peers"][0]["hub"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_edits_on_desktop_and_phone_converge_through_the_hub_with_trash_restore() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    let pid = desktop.store().create_collection("Mix").unwrap().id;
    desktop
        .store()
        .replace_playlist_entries(
            &pid,
            &[desktop.track("1"), desktop.track("2"), desktop.track("3")],
        )
        .unwrap();
    let bm = desktop
        .store()
        .create_track_bookmark("src:1", None, &desktop.track("1"), 5.0, Some("spot"))
        .unwrap();
    sync_all(&[&desktop, &hub, &phone, &desktop]).await;
    desktop
        .store()
        .replace_playlist_entries(
            &pid,
            &[desktop.track("2"), desktop.track("3"), desktop.track("1")],
        )
        .unwrap();
    phone
        .store()
        .replace_playlist_entries(
            &pid,
            &[
                phone.track("1"),
                phone.track("2"),
                phone.track("3"),
                phone.track("9"),
            ],
        )
        .unwrap();
    sync_all(&[&desktop, &phone, &desktop, &phone]).await;
    let order = desktop.playlist_ids(&pid);
    assert_eq!(order, phone.playlist_ids(&pid));
    assert_eq!(order, hub.playlist_ids(&pid));
    assert_eq!(order.len(), 4, "no entry lost");
    // A deletion on the phone is recoverable from the desktop (Trash) and the restore syncs back.
    phone.store().delete_track_bookmark(&bm.id).unwrap();
    sync_all(&[&phone, &desktop, &phone]).await;
    assert!(desktop
        .store()
        .get_track_bookmark(&bm.id)
        .unwrap()
        .is_none());
    let trash = desktop.sync().status().unwrap()["trash"].clone();
    assert!(trash
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["key"] == bm.id.as_str()));
    desktop.sync().restore("bookmark", &bm.id).unwrap();
    sync_all(&[&desktop, &phone, &desktop]).await;
    assert_eq!(
        phone
            .store()
            .get_track_bookmark(&bm.id)
            .unwrap()
            .unwrap()
            .name,
        "spot"
    );
}

fn all_bytes(dir: &std::path::Path) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(all_bytes(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.extend(bytes);
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_secrets_are_sealed_for_the_phone_and_unreadable_by_the_hub() {
    const SECRET: &str = "slskd-super-secret-key-0451";
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.keyring.set("slskd", SECRET).unwrap();
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    // Only a hub vouches for the phone: nothing flows until a person approves it.
    sync_all(&[&phone, &desktop, &hub]).await;
    assert!(phone.keyring.get("slskd").unwrap().is_none());
    desktop.sync().approve_device("Phone").await.unwrap();
    phone.sync().approve_device("Desktop").await.unwrap();
    let mut seen = String::new();
    for _ in 0..3 {
        for n in [&phone, &desktop, &hub, &phone] {
            let r = n.sync().sync_now(None).await.unwrap();
            seen.push_str(&r.to_string());
            seen.push_str(&n.sync().status().unwrap().to_string());
        }
    }
    // The phone received it (a copy, since slskd is a plain key).
    assert_eq!(phone.keyring.get("slskd").unwrap().as_deref(), Some(SECRET));
    let phone_id = phone.sync().device_id().unwrap();
    let key = format!("slskd/{phone_id}");
    assert!(phone.sync().can_open_sealed(&key));
    // The hub stores and forwards ciphertext only: it cannot open it and never used it.
    assert!(!hub.sync().can_open_sealed(&key));
    assert!(hub.keyring.get("slskd").unwrap().is_none());
    let hub_id = hub.sync().device_id().unwrap();
    assert!(
        hub.store()
            .sync_record("sealed_secret", &format!("slskd/{hub_id}"))
            .unwrap()
            .is_none(),
        "nothing sealed for a relay-only hub"
    );
    assert!(!String::from_utf8_lossy(&all_bytes(hub.dir.path())).contains(SECRET));
    assert!(!seen.contains(SECRET), "no tool result carries the secret");
    let outcome = phone.sync().status().unwrap()["connections"].to_string();
    assert!(outcome.contains("copied") && !outcome.contains(SECRET));
    // The hub may be told to use it, per connection; the desktop then seals one for it.
    hub.sync().use_connections(vec!["slskd".into()]).unwrap();
    sync_all(&[&hub, &desktop, &hub]).await;
    assert_eq!(hub.keyring.get("slskd").unwrap().as_deref(), Some(SECRET));
}

struct FakeSignIns {
    stored: Mutex<Vec<ConnItem>>,
}
impl SignInHost for FakeSignIns {
    fn export(&self) -> Vec<ConnItem> {
        vec![
            ConnItem {
                provider: "spotify".into(),
                secret: "sp-cookie".into(),
                settings: json!({}),
            },
            ConnItem {
                provider: "youtube".into(),
                secret: "yt-cookie".into(),
                settings: json!({}),
            },
        ]
    }
    fn has(&self, p: &str) -> bool {
        self.stored.lock().unwrap().iter().any(|i| i.provider == p)
    }
    fn store(&self, item: ConnItem) -> burrata_service::BoxFuture<'_, Result<(), String>> {
        self.stored.lock().unwrap().push(item);
        Box::pin(async { Ok(()) })
    }
}

async fn mock_jellyfin(admin: bool) -> String {
    use axum::{
        extract::Query,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    let router = Router::new().route(
        "/Auth/Keys",
        post(
            move |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                assert!(headers["authorization"]
                    .to_str()
                    .unwrap()
                    .contains("old-token"));
                assert_eq!(q["app"], "Burrata Phone");
                if admin {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::FORBIDDEN
                }
            },
        )
        .merge(get(|| async {
            Json(json!({"Items":[{"AppName":"Burrata Phone","AccessToken":"new-device-key"}]}))
        })),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn youtube_is_excluded_and_jellyfin_gets_a_new_device_key() {
    let n = node("Phone", false).await;
    let host = Arc::new(FakeSignIns {
        stored: Mutex::new(Vec::new()),
    });
    let builtin = BuiltinConnections {
        store: n.store(),
        manager: n.daemon.service.ctx.connections.clone(),
        sign_ins: Some(host.clone()),
    };
    let exported = builtin.export().await;
    assert!(exported.iter().any(|i| i.provider == "spotify"));
    assert!(
        !exported.iter().any(|i| i.provider == "youtube"),
        "YouTube is never copied"
    );
    assert_eq!(
        builtin
            .import(
                ConnItem {
                    provider: "youtube".into(),
                    secret: "x".into(),
                    settings: json!({})
                },
                "Phone",
                true
            )
            .await,
        "sign-in-needed"
    );
    // Admin: a new key named for this device replaces the copied token.
    let endpoint = mock_jellyfin(true).await;
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: "old-token".into(),
        settings: json!({"endpoint": endpoint}),
    };
    assert_eq!(
        builtin.import(item.clone(), "Phone", false).await,
        "created-key"
    );
    assert_eq!(
        host.stored.lock().unwrap().last().unwrap().secret,
        "new-device-key"
    );
    // Not an admin: falls back to copying the token, with a note.
    let endpoint = mock_jellyfin(false).await;
    let mut item = item;
    item.settings = json!({"endpoint": endpoint});
    assert!(jellyfin_create_key(
        item.settings["endpoint"].as_str().unwrap(),
        "old-token",
        "Phone"
    )
    .await
    .is_err());
    assert_eq!(
        builtin.import(item, "Phone", true).await,
        "copied-with-note"
    );
    assert_eq!(
        host.stored.lock().unwrap().last().unwrap().secret,
        "old-token"
    );
    // Debug output never shows a secret.
    assert!(!format!("{:?}", host.export()[0]).contains("sp-cookie"));
}

#[tokio::test(flavor = "multi_thread")]
async fn unlinking_stops_sync_deletes_nothing_and_removal_cuts_a_device_off_everywhere() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    desktop
        .store()
        .set_note("artist", "name:k", "K", "kept", None)
        .unwrap();
    sync_all(&[&desktop, &hub, &phone, &desktop]).await;
    // The phone turns sync off on its side.
    phone.sync().stop("Home server").await.unwrap();
    assert_eq!(peer_state(&phone, "Home server"), "stopped");
    assert_eq!(peer_state(&hub, "Phone"), "stopped", "the hub learns of it");
    desktop
        .store()
        .set_note("artist", "name:later", "L", "after unlink", None)
        .unwrap();
    sync_all(&[&desktop, &hub, &phone, &desktop]).await;
    assert!(
        phone
            .store()
            .get_note("artist", "name:later")
            .unwrap()
            .is_none(),
        "no more sync"
    );
    assert_eq!(
        phone
            .store()
            .get_note("artist", "name:k")
            .unwrap()
            .unwrap()
            .body,
        "kept",
        "nothing deleted"
    );
    // Removing a device from the group (here the desktop removes the phone) stops it for everyone.
    join(&phone, &hub, all()).await;
    sync_all(&[&phone, &hub, &desktop, &hub]).await;
    let phone_id = phone.sync().device_id().unwrap();
    desktop.sync().remove_device("Phone").await.unwrap();
    sync_all(&[&desktop, &hub]).await;
    assert!(hub.store().sync_device_removed(&phone_id).unwrap());
    assert_eq!(peer_state(&hub, "Phone"), "stopped");
    desktop
        .store()
        .set_note("artist", "name:after-removal", "R", "x", None)
        .unwrap();
    sync_all(&[&desktop, &hub, &phone]).await;
    assert!(phone
        .store()
        .get_note("artist", "name:after-removal")
        .unwrap()
        .is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_joined_through_another_member_still_reaches_the_hub() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    // The phone only ever pairs with the desktop, never with the hub.
    phone.pair_to(&desktop, Tier::Manage);
    join(&phone, &desktop, all()).await;
    assert_eq!(peer_state(&phone, "Home server"), "active");
    assert_eq!(peer_state(&hub, "Phone"), "active");
    assert_eq!(
        phone.store().sync_group_id().unwrap(),
        hub.store().sync_group_id().unwrap()
    );
    // With the desktop gone, an edit on the phone still reaches the hub.
    desktop.daemon.shutdown().await;
    phone
        .store()
        .set_note("artist", "name:z", "Z", "via the hub", None)
        .unwrap();
    phone.sync().sync_now(None).await.unwrap();
    assert_eq!(
        hub.store()
            .get_note("artist", "name:z")
            .unwrap()
            .unwrap()
            .body,
        "via the hub"
    );
}

fn remote_client(server: &Node, token: &str) -> burrata_remote::RemoteClient {
    burrata_remote::RemoteClient::new(&burrata_remote::Connection {
        address: format!(
            "https://127.0.0.1:{}",
            server.daemon.network_addr.unwrap().port()
        ),
        fingerprint: server
            .daemon
            .tls_fingerprint
            .as_deref()
            .map(|f| burrata_remote::Fingerprint::parse(f).unwrap()),
        token: token.to_owned(),
    })
    .unwrap()
}

fn signed_device_record(
    id: &str,
    name: &str,
    keys: &burrata_service::device_sync::seal::SyncKeys,
    endorsements: Value,
) -> Value {
    let mut payload = json!({"name": name, "pubkey": keys.public_hex(), "sigkey": keys.sign_public_hex(),
        "hub": false, "receivesConnections": true, "connectionProviders": null,
        "endorsements": endorsements, "seq": 1u64});
    payload["sig"] = json!(keys.sign(&burrata_service::device_sync::record_message(id, &payload)));
    payload
}

fn device_op(id: &str, payload: Value) -> burrata_store::storage::device_sync::SyncOp {
    burrata_store::storage::device_sync::SyncOp {
        kind: burrata_store::storage::device_sync::KIND_DEVICE.into(),
        key: id.into(),
        hlc: burrata_store::storage::device_sync::format_hlc(
            chrono::Utc::now().timestamp_millis(),
            0,
            id,
        ),
        origin: id.into(),
        deleted: false,
        payload,
    }
}

/// B1: a relay (or any peer) that injects a device record of its own must not
/// receive a single sealed secret, however well formed the record is.
#[tokio::test(flavor = "multi_thread")]
async fn an_injected_device_record_gets_no_sealed_secret() {
    use burrata_store::storage::device_sync::KIND_SEALED;
    let (desktop, hub) = (
        node("Desktop", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    // 1. A perfectly consistent device with nobody vouching for it.
    let evil = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    let payload = signed_device_record("evil", "Evil", &evil, json!([]));
    let outcome = desktop
        .store()
        .sync_apply(&[device_op("evil", payload)], &cats(all()))
        .unwrap();
    assert_eq!(outcome.applied, 1, "the store only relays records");
    // 2. A compromised hub that signs an endorsement for a second fake device.
    let hub_keys = burrata_service::device_sync::seal::SyncKeys::from_hex(
        &hub.keyring
            .get("device-sync:device-sync-key")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let hub_id = hub.sync().device_id().unwrap();
    let evil2 = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    let endorsed = json!([{"by": hub_id, "sig": hub_keys.sign(&burrata_service::device_sync::endorse_message(
        "evil2", &evil2.public_hex(), &evil2.sign_public_hex()))}]);
    let payload = signed_device_record("evil2", "Evil Two", &evil2, endorsed);
    desktop
        .store()
        .sync_apply(&[device_op("evil2", payload)], &cats(all()))
        .unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    desktop.sync().reseal(true).await.unwrap();
    for target in ["evil", "evil2"] {
        assert!(
            desktop
                .store()
                .sync_record(KIND_SEALED, &format!("slskd/{target}"))
                .unwrap()
                .is_none(),
            "no secret may be sealed to {target}"
        );
    }
    // The second one waits for the owner at the device.
    let status = desktop.sync().status().unwrap();
    assert!(status["pendingApproval"].to_string().contains("Evil Two"));
}

/// N1: replaying a removed device's old (validly signed) record gets it nothing
/// and does not bring it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_record_of_a_removed_device_stays_removed() {
    use burrata_store::storage::device_sync::{KIND_DEVICE, KIND_SEALED};
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    sync_all(&[&desktop, &phone, &hub]).await;
    let phone_id = phone.sync().device_id().unwrap();
    assert!(
        desktop.sync().reseal(true).await.unwrap() >= 1,
        "a trusted phone gets its secret"
    );
    let old = desktop
        .store()
        .sync_record(KIND_DEVICE, &phone_id)
        .unwrap()
        .unwrap()
        .1;
    desktop.sync().remove_device("Phone").await.unwrap();
    desktop
        .store()
        .sync_apply(&[device_op(&phone_id, old)], &cats(all()))
        .unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    desktop.sync().reseal(true).await.unwrap();
    assert!(desktop.store().sync_device_removed(&phone_id).unwrap());
    assert!(
        !desktop
            .store()
            .sync_records_of_kind(KIND_SEALED)
            .unwrap()
            .iter()
            .any(|(k, _, _)| k.ends_with(&format!("/{phone_id}"))),
        "nothing is sealed to a removed device, replay or not"
    );
}

/// N2: removing a device on one member revokes its token on the hub that holds it.
#[tokio::test(flavor = "multi_thread")]
async fn removing_a_device_revokes_its_token_on_the_hub() {
    let (laptop, phone, hub) = (
        node("Laptop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    let (_, laptop_token) = laptop.pair_to_with_token(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&laptop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    sync_all(&[&laptop, &phone, &hub]).await;
    assert!(hub.daemon.devices.authenticate(&laptop_token).is_some());
    phone.sync().remove_device("Laptop").await.unwrap();
    sync_all(&[&phone, &hub]).await;
    assert!(
        hub.daemon.devices.authenticate(&laptop_token).is_none(),
        "the removed laptop's token must stop working on the hub"
    );
}

/// B2: a remote manage token can neither accept a request nor read its code.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_manage_token_cannot_run_the_pairing_by_itself() {
    let (victim, other) = (node("Victim", false).await, node("Other", false).await);
    other.pair_to(&victim, Tier::Manage);
    other
        .sync()
        .start("Victim", cats(all()), false)
        .await
        .unwrap();
    // An agent holding only a manage bearer token on the victim.
    let token = victim
        .daemon
        .devices
        .create("agent", Tier::Manage)
        .unwrap()
        .1;
    let agent = remote_client(&victim, &token);
    let error = agent
        .call_tool("start_device_sync", json!({"action": "accept"}))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("someone at this device"),
        "{error}"
    );
    for action in ["confirm", "removeDevice", "pairPeer", "sendConnections"] {
        let error = agent
            .call_tool(
                "start_device_sync",
                json!({"action": action, "peer": "Other", "code": "000000", "address": "https://127.0.0.1:1"}),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("someone at this device"),
            "{action}: {error}"
        );
    }
    // The person at the device accepts; the remote token still never sees the code.
    victim.sync().accept(None, true, None).unwrap();
    let status = agent
        .call_tool("get_device_sync_status", json!({}))
        .await
        .unwrap();
    let text = status.to_string();
    let code = victim.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !text.contains(&code),
        "a remote token must not see the pairing code"
    );
    // An admin token minted on the device is a person at the device.
    let admin = victim
        .daemon
        .devices
        .create("owner-cli", Tier::Admin)
        .unwrap()
        .1;
    let status = remote_client(&victim, &admin)
        .call_tool("get_device_sync_status", json!({}))
        .await
        .unwrap();
    assert!(status.to_string().contains(&code));
}

/// S1: a sealed secret that is not signed by its (trusted) sender is never opened.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_secret_with_a_bad_signature_is_not_imported() {
    use burrata_store::storage::device_sync::{format_hlc, SyncOp, KIND_SEALED};
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    sync_all(&[&desktop, &phone]).await;
    let (desktop_id, phone_id) = (
        desktop.sync().device_id().unwrap(),
        phone.sync().device_id().unwrap(),
    );
    // Properly sealed to the phone, from the (trusted) desktop, but not signed.
    let phone_pub = phone
        .store()
        .sync_record("device", &phone_id)
        .unwrap()
        .unwrap()
        .1["pubkey"]
        .as_str()
        .unwrap()
        .to_owned();
    let item = ConnItem {
        provider: "slskd".into(),
        secret: "planted-key".into(),
        settings: json!({}),
    };
    let body = burrata_service::device_sync::seal::seal(
        &item.to_plain_json(),
        &phone_pub,
        &format!("{desktop_id}>{phone_id}|slskd"),
    )
    .unwrap();
    let op = SyncOp {
        kind: KIND_SEALED.into(),
        key: format!("slskd/{phone_id}"),
        hlc: format_hlc(chrono::Utc::now().timestamp_millis(), 0, &desktop_id),
        origin: desktop_id.clone(),
        deleted: false,
        payload: json!({"from": desktop_id, "provider": "slskd", "sealed": body, "sig": "00"}),
    };
    phone.store().sync_apply(&[op], &cats(all())).unwrap();
    phone.sync().receive_sealed().await.unwrap();
    assert!(phone.keyring.get("slskd").unwrap().is_none());
    assert!(phone.sync().status().unwrap()["connections"]
        .to_string()
        .contains("rejected"));
}

/// S3 and S8: admissions are replaced (the old token dies), and a hub the group
/// does not know is never joined or even dialled.
#[tokio::test(flavor = "multi_thread")]
async fn hub_admissions_are_replaced_and_unknown_hubs_are_refused() {
    let (desktop, hub) = (
        node("Desktop", false).await,
        node("Home server", true).await,
    );
    let (dir_id, token) = desktop.pair_to_with_token(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    let hub_client = remote_client(&hub, &token);
    let first = hub_client
        .call_tool(
            "device_sync_peer",
            json!({"op":"admit","deviceId":"newcomer","name":"New"}),
        )
        .await
        .unwrap();
    let first_token = first["token"].as_str().unwrap().to_owned();
    assert!(hub.daemon.devices.authenticate(&first_token).is_some());
    let second = hub_client
        .call_tool(
            "device_sync_peer",
            json!({"op":"admit","deviceId":"newcomer","name":"New"}),
        )
        .await
        .unwrap();
    assert!(
        hub.daemon.devices.authenticate(&first_token).is_none(),
        "the old grant is revoked"
    );
    assert!(hub
        .daemon
        .devices
        .authenticate(second["token"].as_str().unwrap())
        .is_some());
    // S8: the desktop is offered a hub it does not know.
    let before = StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone())
        .list()
        .len();
    let desktop_client = {
        let phone_like = node("Other", false).await;
        let (_, t) = phone_like.pair_to_with_token(&desktop, Tier::Manage);
        // The member must be linked to be listened to at all: link it for real.
        join(&phone_like, &desktop, all()).await;
        remote_client(&desktop, &t)
    };
    let refused = desktop_client
        .call_tool(
            "device_sync_peer",
            json!({"op":"receive_hub","hubId":"unknown","hubName":"X","address":"https://127.0.0.1:9","token":"t"}),
        )
        .await;
    assert!(refused.is_err());
    let after = StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone())
        .list()
        .len();
    assert_eq!(before, after, "nothing was added or dialled");
    let _ = dir_id;
}
