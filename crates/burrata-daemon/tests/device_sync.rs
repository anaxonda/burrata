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
struct MemoryKeyring(
    Mutex<HashMap<String, String>>,
    std::sync::atomic::AtomicBool,
);
impl CredentialStore for MemoryKeyring {
    fn get(&self, p: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(p).cloned())
    }
    fn set(&self, p: &str, s: &str) -> Result<(), String> {
        if self.1.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("keyring unavailable".into());
        }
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
    daemon: RunningDaemon,
    keyring: Arc<MemoryKeyring>,
    /// Declared last so it is removed after the daemon stops, on a panic too.
    dir: tempfile::TempDir,
}

async fn node(name: &str, hub: bool) -> Node {
    node_at(
        name,
        hub,
        tempfile::tempdir().unwrap(),
        Arc::new(MemoryKeyring::default()),
    )
    .await
}

async fn node_at(
    name: &str,
    hub: bool,
    dir: tempfile::TempDir,
    keyring: Arc<MemoryKeyring>,
) -> Node {
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    config.credentials = Some(keyring.clone());
    config.sync_name = Some(name.into());
    config.sync_hub = Some(hub);
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    Node {
        name: name.into(),
        daemon,
        keyring,
        dir,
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
        self.pair_as(&self.name, server, tier)
    }
    /// A server keeps token names unique, so pairing again needs another one.
    fn pair_as(&self, token_name: &str, server: &Node, tier: Tier) -> (String, String) {
        let token = server.daemon.devices.create(token_name, tier).unwrap().1;
        let directory = StoredPeerDirectory::new(self.dir.path(), self.keyring.clone());
        (server.add_to(&directory, &token), token)
    }
    fn add_to(&self, directory: &StoredPeerDirectory, token: &str) -> String {
        let address = format!(
            "https://127.0.0.1:{}",
            self.daemon.network_addr.unwrap().port()
        );
        directory
            .add(
                &self.name,
                &address,
                self.daemon.tls_fingerprint.as_deref(),
                token,
            )
            .unwrap()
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
    json!(["library", "history", "settings", "connections", "sources"])
}

fn cats(v: Value) -> Vec<String> {
    serde_json::from_value(v).unwrap()
}

/// Full two-device confirmation: request, accept on the responder, code on the initiator.
async fn join(initiator: &Node, responder: &Node, categories: Value) {
    let _ = join_with_status(initiator, responder, categories).await;
}

async fn join_with_status(initiator: &Node, responder: &Node, categories: Value) -> Value {
    join_service(&initiator.sync(), responder, categories).await
}

async fn join_service(initiator: &DeviceSyncService, responder: &Node, categories: Value) -> Value {
    initiator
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
    initiator.confirm(&responder.name, &code).await.unwrap()
}

async fn sync_all(nodes: &[&Node]) {
    for _ in 0..2 {
        for n in nodes {
            n.sync().sync_now(None).await.unwrap();
        }
    }
}

/// A delivery receipt is scoped to the sending hop, stream and original author.
fn receipt(receiver: &Node, sender: &Node, stream: &str, origin: &Node) -> i64 {
    let sender_id = sender.sync().device_id().unwrap();
    let origin_id = origin.sync().device_id().unwrap();
    stream_receipt(&receiver.store(), &sender_id, stream, &origin_id)
}

fn stream_receipt(
    receiver: &burrata_store::storage::Store,
    sender_id: &str,
    stream: &str,
    origin_id: &str,
) -> i64 {
    receiver
        .sync_vv_for(sender_id)
        .unwrap()
        .get(&format!("@2:{sender_id}:{stream}:{origin_id}"))
        .map_or(0, |seq| seq.parse().unwrap())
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

/// Beats and tap corrections travel both ways, also through a hub, only on links
/// with the library, and a version without them is neither sent nor asked for any.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn beats_and_their_corrections_follow_the_library() {
    use burrata_core::analysis_model::{AnalysisResource, BeatGridMeasurement};
    use burrata_store::storage::beat_corrections::BeatCorrection;
    let (desktop, hub, phone, other) = (
        node("Desktop", false).await,
        node("Hub", true).await,
        node("Phone", false).await,
        node("Other", false).await,
    );
    let (_, token) = desktop.pair_to_with_token(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    other.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    join(&other, &hub, json!(["history", "settings"])).await;
    let song = |listing: &str| AnalysisResource::Stream {
        recording_id: listing.into(),
        provider: "youtube".into(),
        source_identity_sha256: "a".repeat(64),
        audio_variant_sha256: Some("b".repeat(64)),
        playback_only: false,
    };
    let grid = BeatGridMeasurement {
        method: Some(BeatGridMeasurement::MODEL.into()),
        version: 3,
        first_beat_ms: 140.,
        beats_per_bar: 4,
        downbeat_offset_ms: None,
        downbeat_confidence: 0.,
        beat_count: 3,
        sections: vec![],
        beat_deltas_ms: vec![500, 520],
        levels: None,
    };
    let tap = Some(BeatCorrection {
        reference_ms: 900.,
        period_ms: 468.75,
    });
    let found = |node: &Node| node.store().synced_beats(&song("elsewhere"), |d| d == 200.);
    // The library goes first and the beats follow in the same sync.
    let pid = desktop.store().create_collection("Mix").unwrap().id;
    desktop
        .store()
        .append_playlist_entries(&pid, &[desktop.track("one")])
        .unwrap();
    desktop
        .store()
        .offer_beats(&song("desktop"), 200., &grid)
        .unwrap();
    // Another song, analysed on the phone.
    let theirs = AnalysisResource::RegisteredAsset {
        asset_id: "a".into(),
        recording_id: "r".into(),
        file_hash: "c".repeat(64),
    };
    phone.store().offer_beats(&theirs, 200., &grid).unwrap();
    phone.store().set_beat_correction("song", tap).unwrap();
    phone.store().share_beat_correction("song").unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    assert_eq!(found(&hub), Some(grid.clone()));
    assert_eq!(hub.playlist_ids(&pid), ["fixture:one"]);
    sync_all(&[&phone, &desktop, &other]).await;
    assert_eq!(found(&phone), Some(grid));
    assert_eq!(desktop.store().beat_correction("song").unwrap(), tap);
    assert_eq!(found(&other), None);
    assert_eq!(other.store().beat_correction("song").unwrap(), None);
    // A removal too.
    desktop.store().set_beat_correction("song", None).unwrap();
    sync_all(&[&desktop, &phone]).await;
    for node in [&hub, &phone] {
        assert_eq!(node.store().beat_correction("song").unwrap(), None);
    }

    // The version before this one does not say that it takes beats, so it is never
    // asked. Its own messages are answered as before, with one more field.
    let client = remote_client(&hub, &token);
    let id = desktop.sync().device_id().unwrap();
    let call = |op: &str, library: &str| {
        let mut message = json!({"op":op,"protocol":4,"from":id,
            "vv":{"@library-enabled":library},"ops":[],"continue":true});
        if op == "beats" {
            message["beats"] = json!({"have": ""});
        }
        client.call_tool("device_sync_peer", message)
    };
    let old = call("exchange_v4", "~1").await.unwrap();
    assert_eq!(old["beats"], true);
    assert!(old["ops"].is_array() && old["vv"].is_object());
    let page = call("beats", "~1").await.unwrap();
    // Of the two songs and the removed correction the hub holds, only the phone's song:
    // nothing goes back to the device it came from.
    let items = page["beats"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0][1], json!(theirs.shared_beat_key().unwrap()));
    // Without the library on both sides there are no beats.
    let off = call("exchange_v4", "~0").await.unwrap();
    assert!(off.get("beats").is_none(), "{off}");
    let off = call("beats", "~0").await.unwrap();
    assert!(off.get("beats").is_none(), "{off}");
}

/// A first sync of many beats never holds up what the person changed: every device
/// gets its ordinary exchange before any beats go anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_beats_wait_until_every_device_has_the_other_changes() {
    use burrata_core::analysis_model::{AnalysisResource, BeatGridMeasurement};
    let (desktop, phone, tablet) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Tablet", false).await,
    );
    for other in [&phone, &tablet] {
        desktop.pair_to(other, Tier::Manage);
        join(&desktop, other, all()).await;
    }
    // Linking leaves a background sync behind. One that began before the edit below may
    // rightly bring beats first, so only the sync started here is left to run.
    let (sync, store) = (desktop.sync(), desktop.store());
    desktop.daemon.shutdown().await;
    let songs = 1_500;
    let song = |n: usize| AnalysisResource::RegisteredAsset {
        asset_id: "a".into(),
        recording_id: "r".into(),
        file_hash: format!("{n:064x}"),
    };
    let grid = BeatGridMeasurement {
        method: Some(BeatGridMeasurement::MODEL.into()),
        version: 3,
        first_beat_ms: 140.,
        beats_per_bar: 4,
        downbeat_offset_ms: None,
        downbeat_confidence: 0.,
        beat_count: 3,
        sections: vec![],
        beat_deltas_ms: vec![500, 520],
        levels: None,
    };
    for n in 0..songs {
        store.offer_beats(&song(n), 200., &grid).unwrap();
    }
    let pid = store.create_collection("Mix").unwrap().id;
    let has = |node: &Node, n| node.store().synced_beats(&song(n), |_| true).is_some();
    let running = tokio::spawn(async move { sync.sync_now(None).await.unwrap() });
    let edited = || {
        [&phone, &tablet].iter().all(|n| {
            n.store()
                .list_collections()
                .unwrap()
                .iter()
                .any(|c| c.id == pid)
        })
    };
    let started = std::time::Instant::now();
    while !edited() {
        assert!(started.elapsed().as_secs() < 60);
        // Not even the first page is there before both have the edit.
        let early = has(&phone, 0) || has(&tablet, 0);
        assert!(!early || edited());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    running.await.unwrap();
    for node in [&phone, &tablet] {
        assert!(has(node, 0) && has(node, songs - 1));
    }
}

const SOURCE_FINGERPRINT: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

fn confirm_source(node: &Node, track: &Track, proof: Value) {
    node.store().save_library_tracks(&[track.clone()]).unwrap();
    node.store()
        .save_verified_playback_source_with_proof(
            &track.id,
            SOURCE_FINGERPRINT,
            "youtube",
            "4-XSYttqtls",
            "https://www.youtube.com/watch?v=4-XSYttqtls",
            &proof,
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn confirmed_source_matches_sync_as_a_category_and_stay_advisory() {
    let (desktop, phone, other) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Other", false).await,
    );
    desktop.pair_to(&phone, Tier::Manage);
    desktop.pair_to(&other, Tier::Manage);
    join(&desktop, &phone, all()).await;
    // The second device leaves the source category off.
    join(
        &desktop,
        &other,
        json!(["library", "history", "settings", "connections"]),
    )
    .await;
    let track = desktop.track("matched");
    // The proof carries a field the cache never writes: it must not travel.
    confirm_source(
        &desktop,
        &track,
        json!({"version":1,"kind":"recording","localPath":"/home/someone/secret.flac"}),
    );
    let clean = desktop.track("clean");
    confirm_source(
        &desktop,
        &clean,
        json!({"version":2,"kind":"recording","videoId":"4-XSYttqtls",
               "channelId":"UCabcdefghijklmnopqrstuv","title":"Song","durationSeconds":200.0}),
    );
    // A third saved track exercises scanning the smaller playback-source table first.
    desktop
        .store()
        .save_library_tracks(&[desktop.track("unmatched-saved")])
        .unwrap();
    sync_all(&[&desktop, &phone, &other]).await;
    let on_phone = phone
        .store()
        .verified_playback_source(&track.id, SOURCE_FINGERPRINT, "youtube")
        .unwrap()
        .expect("the confirmed match reaches the phone");
    assert_eq!(on_phone.provider_id, "4-XSYttqtls");
    assert_eq!(
        on_phone.permanent_url,
        "https://www.youtube.com/watch?v=4-XSYttqtls"
    );
    assert!(
        on_phone.verification_proof.is_none(),
        "an unknown proof field is dropped, so the phone verifies again"
    );
    let kept = phone
        .store()
        .verified_playback_source(&clean.id, SOURCE_FINGERPRINT, "youtube")
        .unwrap()
        .unwrap();
    assert_eq!(kept.verification_proof.unwrap()["videoId"], "4-XSYttqtls");
    assert!(
        String::from_utf8_lossy(&all_bytes(phone.dir.path()))
            .find("/home/someone")
            .is_none(),
        "no local path reaches the phone"
    );
    // The saved track itself syncs on the library category; the match did not on the other device.
    assert!(other.store().get_track(&track.id).unwrap().is_some());
    assert!(other
        .store()
        .verified_playback_source(&track.id, SOURCE_FINGERPRINT, "youtube")
        .unwrap()
        .is_none());
    // A match that arrives for a track the receiver does not have is not invented.
    let alone = desktop.track("unsaved");
    desktop.store().cache_track(&alone).unwrap();
    desktop
        .store()
        .save_verified_playback_source(
            &alone.id,
            SOURCE_FINGERPRINT,
            "youtube",
            "4-XSYttqtls",
            "https://www.youtube.com/watch?v=4-XSYttqtls",
        )
        .unwrap();
    sync_all(&[&desktop, &phone]).await;
    assert!(phone
        .store()
        .verified_playback_source(&alone.id, SOURCE_FINGERPRINT, "youtube")
        .unwrap()
        .is_none());
}

/// A device that does not listen on the network at all (its "Share on network" is off).
async fn offline_node(name: &str) -> Node {
    let dir = tempfile::tempdir().unwrap();
    let keyring = Arc::new(MemoryKeyring::default());
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    config.credentials = Some(keyring.clone());
    config.sync_name = Some(name.into());
    config.sync_hub = Some(false);
    let daemon = start(config).await.unwrap();
    assert!(daemon.network_addr.is_none());
    Node {
        name: name.into(),
        dir,
        daemon,
        keyring,
    }
}

fn pairing_link(server: &Node, fingerprint: &str) -> String {
    let (code, _) = server.daemon.web.invites.issue(
        burrata_daemon::web::Role::Owner,
        std::time::Duration::from_secs(300),
        false,
    );
    let enc =
        |text: &str| url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
    format!(
        "burrata://pair?address={}&code={}&fp={}",
        enc(&format!(
            "https://127.0.0.1:{}",
            server.daemon.network_addr.unwrap().port()
        )),
        code,
        enc(fingerprint)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_sharing_off_links_a_server_and_syncs_out_to_it() {
    let server = node("Server", true).await;
    let desktop = offline_node("Desktop").await;
    let fingerprint = server.daemon.tls_fingerprint.clone().unwrap();

    // The pasted link links the server; the device id comes back.
    let linked = desktop
        .sync()
        .server_link_tool(
            "link_server",
            &json!({"kind": "device", "link": pairing_link(&server, &fingerprint)}),
        )
        .await
        .unwrap();
    let peer = linked["peer"].as_str().unwrap().to_owned();
    assert_eq!(linked["kind"], "device");
    let status = desktop
        .sync()
        .server_link_tool("get_server_link_status", &json!({"kind": "device"}))
        .await
        .unwrap();
    assert_eq!(status["devices"][0]["peer"], peer.as_str());

    // Asking the server for sync access needs nothing on this device.
    desktop.sync().request_access_from(&peer).await.unwrap();

    // The desktop dials out for the whole exchange; the server never dials back.
    desktop
        .sync()
        .start(&peer, cats(all()), false)
        .await
        .unwrap();
    server.sync().accept(None, true, None).unwrap();
    let code = server.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    desktop.sync().confirm("Server", &code).await.unwrap();
    assert_eq!(peer_state(&desktop, "Server"), "active");
    let track = desktop.track("out");
    desktop.store().save_track(&track).unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    assert!(server.store().get_track(&track.id).unwrap().is_some());

    // Unlinking forgets the connection and nothing else.
    desktop
        .sync()
        .server_link_tool("unlink_server", &json!({"kind": "device", "peer": peer}))
        .await
        .unwrap();
    let status = desktop
        .sync()
        .server_link_tool("get_server_link_status", &json!({"kind": "device"}))
        .await
        .unwrap();
    assert_eq!(status["devices"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn linking_with_a_fingerprint_that_does_not_fit_explains_the_two_certificates() {
    let server = node("Server", true).await;
    let desktop = offline_node("Desktop").await;
    let wrong = format!("SHA256:{}", vec!["AB"; 32].join(":"));
    let error = desktop
        .sync()
        .server_link_tool(
            "link_server",
            &json!({"kind": "device", "link": pairing_link(&server, &wrong)}),
        )
        .await
        .unwrap_err();
    assert!(
        error.message.contains("one certificate by IP address"),
        "{}",
        error.message
    );
    assert!(desktop.sync().linked_devices().is_empty());
    // The right pin, typed as a bare number plus an address, links.
    let (code, _) = server.daemon.web.invites.issue(
        burrata_daemon::web::Role::Owner,
        std::time::Duration::from_secs(300),
        false,
    );
    desktop
        .sync()
        .server_link_tool(
            "link_server",
            &json!({"kind": "device", "code": code,
                "addresses": [format!("https://127.0.0.1:{}", server.daemon.network_addr.unwrap().port())],
                "fingerprint": server.daemon.tls_fingerprint.clone().unwrap()}),
        )
        .await
        .unwrap();
    assert_eq!(desktop.sync().linked_devices().len(), 1);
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
    let paired = phone
        .daemon
        .devices
        .list()
        .unwrap()
        .into_iter()
        .find(|device| device.name == "Desktop")
        .unwrap();
    assert_eq!(peer_field(&phone, "Desktop", "pairedDeviceId"), paired.id);
    assert_eq!(
        desktop.sync().status().unwrap()["peers"][0].get("pairedDeviceId"),
        Some(&Value::Null)
    );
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
async fn device_sync_replays_liked_songs_on_the_first_upgraded_exchange() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    let liked = desktop.track("liked");
    let playlist = desktop.store().create_collection("Favorites").unwrap().id;
    desktop
        .store()
        .replace_playlist_entries(&playlist, &[liked.clone()])
        .unwrap();
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, json!(["library"])).await;
    let peer_id = phone.store().sync_device_id().unwrap();
    assert_eq!(phone.playlist_ids(&playlist), [liked.id.as_str()]);
    assert!(
        !phone
            .store()
            .get_track(&liked.id)
            .unwrap()
            .unwrap()
            .favorite
    );

    desktop
        .store()
        .sync_select_favorites(&json!({"favoritesPlaylistId": playlist}))
        .unwrap();
    // Preserve the phone's library progress but omit the Liked Songs receipt.
    let desktop_id = desktop.sync().device_id().unwrap();
    let mut stale = phone.store().sync_vv_for(&desktop_id).unwrap();
    stale.remove(&format!("@2:{desktop_id}:liked_songs:{desktop_id}"));
    assert!(!stale.is_empty());
    desktop
        .store()
        .sync_peer_progress(&peer_id, Some(&stale), 0, None)
        .unwrap();
    let synced = desktop.sync().sync_now(Some(&phone.name)).await.unwrap();
    assert_eq!(synced["peers"][0]["ok"], true);
    assert!(receipt(&phone, &desktop, "liked_songs", &desktop) > 0);
    assert!(
        phone
            .store()
            .get_track(&liked.id)
            .unwrap()
            .unwrap()
            .favorite
    );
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
async fn duplicate_playlist_section_assignments_and_unassignment_relay_through_the_hub() {
    use burrata_core::playlist_hierarchy::{PlaylistHierarchy, PlaylistSection};

    async fn exchange(node: &Node) {
        let service = node.sync();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            service.sync_now(Some("Home server")),
        )
        .await
        .expect("hub exchange timed out")
        .unwrap();
        let peers = result["peers"].as_array().unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0]["ok"], true, "hub exchange failed: {result}");
    }

    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, json!(["library"])).await;
    join(&phone, &hub, json!(["library"])).await;
    let hub_id = hub.sync().device_id().unwrap();
    for device in [&desktop, &phone] {
        let peers = device.store().sync_peers().unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].peer_id, hub_id);
    }

    let pid = desktop
        .store()
        .create_collection("Section relay mix")
        .unwrap()
        .id;
    let duplicate = desktop.track("duplicate");
    desktop
        .store()
        .replace_playlist_entries(&pid, &[duplicate.clone(), duplicate])
        .unwrap();
    let read_hierarchy = |device: &Node| -> PlaylistHierarchy {
        serde_json::from_value(
            device
                .store()
                .get_json_preference("playlistHierarchy.v1")
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    };
    let section_id = uuid::Uuid::new_v4().to_string();
    let mut hierarchy = read_hierarchy(&desktop);
    let playlist = hierarchy
        .playlists
        .iter_mut()
        .find(|p| p.collection_id == pid)
        .unwrap();
    playlist.sections.push(PlaylistSection {
        id: section_id.clone(),
        name: "Intro".into(),
        position: 0,
    });
    playlist.occurrences[1].section_id = Some(section_id.clone());
    desktop.store().save_playlist_hierarchy(&hierarchy).unwrap();

    // Desktop uploads to the hub. The phone only has a link to the hub.
    exchange(&desktop).await;
    exchange(&phone).await;
    assert_eq!(
        phone.playlist_ids(&pid),
        ["fixture:duplicate", "fixture:duplicate"]
    );
    let mut hierarchy = read_hierarchy(&phone);
    let playlist = hierarchy
        .playlists
        .iter_mut()
        .find(|p| p.collection_id == pid)
        .unwrap();
    assert_eq!(playlist.occurrences[0].section_id, None);
    assert_eq!(
        playlist.occurrences[1].section_id.as_deref(),
        Some(section_id.as_str())
    );
    playlist.occurrences[1].section_id = None;
    phone.store().save_playlist_hierarchy(&hierarchy).unwrap();

    // The reverse route must relay the explicit null as an edit by the phone.
    exchange(&phone).await;
    exchange(&desktop).await;
    let hierarchy = read_hierarchy(&desktop);
    let playlist = hierarchy
        .playlists
        .iter()
        .find(|p| p.collection_id == pid)
        .unwrap();
    assert_eq!(playlist.occurrences.len(), 2);
    assert!(playlist
        .occurrences
        .iter()
        .all(|entry| entry.section_id.is_none()));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawal_reaches_the_relay_before_first_delivery_and_survives_restart() {
    use burrata_daemon::sync_peers::CredentialSecrets;
    use burrata_providers::connections::{ConnectionManager, ConnectionUpdate};
    use burrata_store::{
        hooks::NoopStoreHooks,
        storage::{device_sync::KIND_SEALED, Store},
    };
    const AI: &str = "lyrics_translation";
    // No scheduler on either client. Only the calls below advance their receipts.
    let hub = node("Hub", true).await;
    let client = |name: &str| {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeyring::default());
        let peers = Arc::new(StoredPeerDirectory::new(dir.path(), keys.clone()));
        let token = hub.daemon.devices.create(name, Tier::Manage).unwrap().1;
        let id = hub.add_to(&peers, &token);
        let store = Arc::new(
            Store::open(&dir.path().join("local.sqlite"), Arc::new(NoopStoreHooks)).unwrap(),
        );
        let manager = Arc::new(ConnectionManager::with_keyring(store.clone(), keys.clone()));
        let sync = DeviceSyncService::new(
            store.clone(),
            peers.clone(),
            Arc::new(CredentialSecrets(keys.clone())),
            Arc::new(BuiltinConnections {
                store: store.clone(),
                manager: manager.clone(),
                sign_ins: None,
            }),
            name,
            false,
        );
        sync.set_ai_key_enabled(true).unwrap();
        (dir, peers, id, store, manager, sync, keys)
    };
    let (_d, dp, di, ds, source, desktop, _dk) = client("Desktop");
    let (_p, pp, pi, ps, _target, phone, keys) = client("Phone");
    join_service(&desktop, &hub, all()).await;
    join_service(&phone, &hub, all()).await;
    desktop.sync_now(None).await.unwrap();
    phone.sync_now(None).await.unwrap();
    desktop.approve_device("Phone").await.unwrap();
    phone.approve_device("Desktop").await.unwrap();
    let mut settings = source.settings().unwrap();
    settings.lyrics_translation.base_url = "https://service.example.test/v1".into();
    settings.lyrics_translation.model = "main".into();
    source
        .update(ConnectionUpdate {
            settings,
            lyrics_translation_api_key: Some("fixture-relay-ai".into()),
            ..Default::default()
        })
        .unwrap();
    desktop.reseal(false).await.unwrap();
    desktop.sync_now(None).await.unwrap();
    let slot = format!("{AI}/{}", phone.device_id().unwrap());
    let clock = |hub: &Node| {
        hub.store()
            .sync_record(KIND_SEALED, &slot)
            .unwrap()
            .unwrap()
            .0
    };
    let original = clock(&hub);
    let empty = || {
        assert!(ps.sync_record(KIND_SEALED, &slot).unwrap().is_none());
        assert!(keys.get(AI).unwrap().is_none());
    };
    empty();
    desktop.set_ai_key_enabled(false).unwrap();
    assert!(ds.sync_record(KIND_SEALED, &slot).unwrap().is_none());
    assert_eq!(clock(&hub), original);
    desktop.sync_now(None).await.unwrap();
    assert!(hub
        .store()
        .sync_record(KIND_SEALED, &slot)
        .unwrap()
        .is_none());
    phone.sync_now(None).await.unwrap();
    empty();
    hub.store().sync_compact().unwrap();
    hub.daemon.shutdown().await;
    let hub = node_at("Hub", true, hub.dir, hub.keyring).await;
    let address = format!(
        "https://127.0.0.1:{}",
        hub.daemon.network_addr.unwrap().port()
    );
    pp.set_address(&pi, &address).unwrap();
    dp.set_address(&di, &address).unwrap();
    assert!(hub
        .store()
        .sync_record(KIND_SEALED, &slot)
        .unwrap()
        .is_none());
    hub.store()
        .set_note("artist", "name:restart", "Restart", "After restart", None)
        .unwrap();
    phone.sync_now(None).await.unwrap();
    assert!(ps.get_note("artist", "name:restart").unwrap().is_some());
    empty();
    desktop.set_ai_key_enabled(true).unwrap();
    desktop.reseal(false).await.unwrap();
    desktop.sync_now(None).await.unwrap();
    let fresh = clock(&hub);
    assert_ne!(fresh, original);
    drop(desktop);
    hub.daemon.shutdown().await;
    let hub = node_at("Hub", true, hub.dir, hub.keyring).await;
    let address = format!(
        "https://127.0.0.1:{}",
        hub.daemon.network_addr.unwrap().port()
    );
    pp.set_address(&pi, &address).unwrap();
    assert_eq!(clock(&hub), fresh);
    phone.sync_now(None).await.unwrap();
    assert_eq!(
        ps.sync_record(KIND_SEALED, &slot).unwrap().unwrap().0,
        clock(&hub)
    );
    assert!(keys.get(AI).unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_setlist_key_follows_the_ai_key_switch_between_owner_devices() {
    use burrata_daemon::sync_peers::CredentialSecrets;
    use burrata_providers::connections::ConnectionManager;
    use burrata_store::{hooks::NoopStoreHooks, storage::Store};
    const KEY: &str = "fixture-setlist-key-7310";
    let hub = node("Hub", true).await;
    let client = |name: &str| {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeyring::default());
        let peers = Arc::new(StoredPeerDirectory::new(dir.path(), keys.clone()));
        let token = hub.daemon.devices.create(name, Tier::Manage).unwrap().1;
        hub.add_to(&peers, &token);
        let store = Arc::new(
            Store::open(&dir.path().join("local.sqlite"), Arc::new(NoopStoreHooks)).unwrap(),
        );
        let manager = Arc::new(ConnectionManager::with_keyring(store.clone(), keys.clone()));
        let sync = DeviceSyncService::new(
            store.clone(),
            peers,
            Arc::new(CredentialSecrets(keys.clone())),
            Arc::new(BuiltinConnections {
                store,
                manager: manager.clone(),
                sign_ins: None,
            }),
            name,
            false,
        );
        (dir, manager, sync, keys)
    };
    let (_d, source, desktop, _) = client("Desktop");
    let (_p, target, phone, _) = client("Phone");
    join_service(&desktop, &hub, all()).await;
    join_service(&phone, &hub, all()).await;
    desktop.sync_now(None).await.unwrap();
    phone.sync_now(None).await.unwrap();
    desktop.sync_now(None).await.unwrap();
    desktop.approve_device("Phone").await.unwrap();
    phone.approve_device("Desktop").await.unwrap();
    source.set_credential("setlistfm", KEY, false).unwrap();
    let round = || async {
        phone.sync_now(None).await.unwrap();
        desktop.sync_now(None).await.unwrap();
        desktop.reseal(false).await.unwrap();
        desktop.sync_now(None).await.unwrap();
        phone.sync_now(None).await.unwrap();
    };
    let received = || target.credential("setlistfm").unwrap();

    // Off, as for the AI key: it stays on this device.
    round().await;
    assert_eq!(received(), None);
    // On at the sender only: the other device has not agreed to receive keys.
    desktop.set_ai_key_enabled(true).unwrap();
    round().await;
    assert_eq!(received(), None);
    phone.set_ai_key_enabled(true).unwrap();
    round().await;
    assert_eq!(received().as_deref(), Some(KEY));
    // No status read gives it back.
    for status in [desktop.status().unwrap(), phone.status().unwrap()] {
        assert!(!status.to_string().contains(KEY), "{status}");
    }
    assert!(!format!("{:?}", source.settings().unwrap()).contains(KEY));
    hub.daemon.shutdown().await;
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
    desktop.keyring.set("lastfm", "fixture-lastfm-key").unwrap();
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
    // The hub asking for it is not enough: the person at the sealing device must allow it.
    hub.sync().use_connections(vec!["slskd".into()]).unwrap();
    sync_all(&[&hub, &desktop, &hub]).await;
    assert!(hub.keyring.get("slskd").unwrap().is_none());
    desktop
        .sync()
        .allow_hub("Home server", vec!["slskd".into()])
        .unwrap();
    desktop.sync().reseal(false).await.unwrap();
    let queued = format!("slskd/{hub_id}");
    assert!(desktop
        .store()
        .sync_record("sealed_secret", &queued)
        .unwrap()
        .is_some());
    desktop.sync().allow_hub("Home server", vec![]).unwrap();
    sync_all(&[&hub, &desktop, &hub]).await;
    assert!(hub
        .store()
        .sync_record("sealed_secret", &queued)
        .unwrap()
        .is_none());
    assert!(hub.keyring.get("slskd").unwrap().is_none());
    assert!(phone.keyring.get("slskd").unwrap().is_some());
    desktop
        .sync()
        .allow_hub("Home server", vec!["slskd".into()])
        .unwrap();
    sync_all(&[&hub, &desktop, &hub]).await;
    assert_eq!(hub.keyring.get("slskd").unwrap().as_deref(), Some(SECRET));

    let store = desktop.store();
    let envelope = |key: &str| store.sync_record("sealed_secret", key).unwrap().unwrap();
    let original = envelope(&key);
    let sibling_key = format!("lastfm/{phone_id}");
    let sibling = envelope(&sibling_key);
    let hub_key = format!("slskd/{hub_id}");
    let hub_before = envelope(&hub_key);
    let client = burrata_remote::RemoteClient::new(&burrata_remote::Connection {
        address: format!("http://{}", desktop.daemon.addr),
        token: desktop.daemon.tokens.full.clone(),
        fingerprint: None,
    })
    .unwrap();
    assert!(client
        .call_tool(
            "start_device_sync",
            json!({"action":"sendConnections","providers":["slskd"]}),
        )
        .await
        .is_err());
    let preview = client
        .call_tool(
            "start_device_sync",
            json!({"action":"sendConnections","peer":phone_id,"providers":["slskd"],"dryRun":true}),
        )
        .await
        .unwrap();
    assert_eq!(preview["dryRun"], true);
    assert_eq!(envelope(&key), original);

    let resent = client
        .call_tool(
            "start_device_sync",
            json!({"action":"sendConnections","peer":phone_id,"providers":["slskd"]}),
        )
        .await
        .unwrap();
    assert_eq!(resent["sealedFor"], 1);
    let replacement = envelope(&key);
    assert_ne!(replacement.0, original.0);
    assert_eq!(envelope(&sibling_key), sibling);
    assert_eq!(envelope(&hub_key), hub_before);
    sync_all(&[&desktop, &phone]).await;
    assert_eq!(
        phone.store().sync_record("sealed_secret", &key).unwrap(),
        Some(replacement)
    );
    assert_eq!(phone.keyring.get("slskd").unwrap().as_deref(), Some(SECRET));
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
async fn youtube_travels_like_spotify_and_jellyfin_gets_a_new_device_key() {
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
        exported.iter().any(|i| i.provider == "youtube"),
        "YouTube is offered like any other sign-in"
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
        "copied"
    );
    assert_eq!(
        host.stored.lock().unwrap().last().unwrap().provider,
        "youtube"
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
        delivery: None,
        base: None,
        ancestors: vec![],
        archived_text: None,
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

#[tokio::test(flavor = "multi_thread")]
async fn outgoing_network_choice_is_local_survives_status_reads_and_does_not_resume_sync() {
    let desktop = offline_node("Desktop").await;
    let directory = StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone());
    let id = directory
        .add(
            "Phone",
            "https://192.168.0.42:8787",
            Some(&"ab".repeat(32)),
            "fixture",
        )
        .unwrap();
    let store = desktop.store();
    store
        .sync_peer_activate("phone", "Phone", &cats(all()), "initiator")
        .unwrap();
    store.sync_peer_stop("phone").unwrap();
    store.sync_set_meta("peer_ref:phone", &id).unwrap();
    let select = |dry_run| {
        burrata_service::handlers::call(
            &desktop.daemon.service.ctx,
            "start_device_sync",
            json!({"action":"setNetwork","peer":"phone","network":"tailscale","dryRun":dry_run}),
        )
    };
    assert!(
        select(false).await.is_err(),
        "a single address cannot switch networks"
    );
    store
        .sync_set_meta(
            &format!("routes:{id}"),
            &json!({"alternate":"100.74.67.100:8787"}).to_string(),
        )
        .unwrap();
    let pref = || peer_field(&desktop, "Phone", "syncNetwork");
    assert_eq!(pref(), "auto");
    select(true).await.unwrap();
    assert_eq!(pref(), "auto");
    select(false).await.unwrap();
    assert_eq!(pref(), "tailscale");
    assert_eq!(peer_state(&desktop, "Phone"), "stopped");
    assert!(desktop.sync().status_for(false).unwrap()["peers"][0]["syncNetwork"].is_null());
    desktop.sync().unlink_device(&id).unwrap();
    assert!(pref().is_null());
    assert!(select(false).await.is_err());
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
    for action in [
        "confirm",
        "removeDevice",
        "pairPeer",
        "sendConnections",
        "setNetwork",
    ] {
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
        delivery: None,
        base: None,
        ancestors: vec![],
        archived_text: None,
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

/// A connection import that fails on a storage error is not acknowledged: the same sealed
/// record is retried on a later exchange and then succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_connection_import_is_retried_not_acknowledged() {
    const SECRET: &str = "slskd-retry-secret-7731";
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    desktop.keyring.set("slskd", SECRET).unwrap();
    phone
        .keyring
        .1
        .store(true, std::sync::atomic::Ordering::SeqCst);
    sync_all(&[&desktop, &phone, &desktop, &phone]).await;
    let phone_id = phone.sync().device_id().unwrap();
    let key = format!("slskd/{phone_id}");
    assert!(phone.keyring.get("slskd").unwrap().is_none());
    assert!(phone.sync().can_open_sealed(&key), "the secret did arrive");
    assert!(
        phone
            .store()
            .sync_meta(&format!("sealed-applied:{key}"))
            .unwrap()
            .is_none(),
        "a failed import is not acknowledged"
    );
    // The storage recovers; the backoff delay is skipped for the test.
    phone
        .keyring
        .1
        .store(false, std::sync::atomic::Ordering::SeqCst);
    phone
        .store()
        .sync_delete_meta(&format!("sealed-retry:{key}"))
        .unwrap();
    phone.sync().receive_sealed().await.unwrap();
    assert_eq!(phone.keyring.get("slskd").unwrap().as_deref(), Some(SECRET));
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

fn keys_of(node: &Node) -> burrata_service::device_sync::seal::SyncKeys {
    burrata_service::device_sync::seal::SyncKeys::from_hex(
        &node
            .keyring
            .get("device-sync:device-sync-key")
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

fn record_with(
    id: &str,
    name: &str,
    keys: &burrata_service::device_sync::seal::SyncKeys,
    hub: bool,
    receives: bool,
    providers: Value,
    seq: u64,
) -> Value {
    let mut payload = json!({"name": name, "pubkey": keys.public_hex(), "sigkey": keys.sign_public_hex(),
        "hub": hub, "receivesConnections": receives, "connectionProviders": providers, "seq": seq});
    payload["sig"] = json!(keys.sign(&burrata_service::device_sync::record_message(id, &payload)));
    payload
}

fn op_at(
    kind: &str,
    key: &str,
    origin: &str,
    ahead_ms: i64,
    deleted: bool,
    payload: Value,
) -> burrata_store::storage::device_sync::SyncOp {
    burrata_store::storage::device_sync::SyncOp {
        delivery: None,
        base: None,
        ancestors: vec![],
        archived_text: None,
        kind: kind.into(),
        key: key.into(),
        hlc: burrata_store::storage::device_sync::format_hlc(
            chrono::Utc::now().timestamp_millis() + ahead_ms,
            0,
            origin,
        ),
        origin: origin.into(),
        deleted,
        payload,
    }
}

fn sealed_for(node: &Node, provider: &str, device: &str) -> bool {
    node.store()
        .sync_record(
            burrata_store::storage::device_sync::KIND_SEALED,
            &format!("{provider}/{device}"),
        )
        .unwrap()
        .is_some()
}

/// R3-1: a hub that republishes itself as a non-hub, opts itself in as a
/// recipient, or endorses a new device gets nothing and introduces nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_cannot_flip_its_role_opt_itself_in_or_endorse_a_device() {
    let (desktop, hub) = (
        node("Desktop", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    sync_all(&[&desktop, &hub]).await;
    let hub_id = hub.sync().device_id().unwrap();
    let hub_keys = keys_of(&hub);
    // No exchange after this: a hub that saw the forged record would publish its real one again,
    // which the desktop, having seen the forged record's higher number, ignores as a replay.
    hub.daemon.shutdown().await;
    // The hub publishes a fresh record: hub:false, wants every connection.
    let flipped = record_with(
        &hub_id,
        "Home server",
        &hub_keys,
        false,
        true,
        Value::Null,
        u64::MAX / 2,
    );
    // ... and endorses a fake device (the old chain attack).
    let evil = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    let mut evil_rec = record_with("evil3", "Evil", &evil, false, true, Value::Null, 1);
    evil_rec["endorsements"] = json!([{"by": hub_id, "sig": hub_keys.sign(
        &burrata_service::device_sync::endorse_message("evil3", &evil.public_hex(), &evil.sign_public_hex()))}]);
    desktop
        .store()
        .sync_apply(
            &[
                op_at("device", &hub_id, &hub_id, 5000, false, flipped),
                op_at("device", "evil3", "evil3", 5000, false, evil_rec),
            ],
            &cats(all()),
        )
        .unwrap();
    desktop.sync().reseal(true).await.unwrap();
    assert!(
        !sealed_for(&desktop, "slskd", &hub_id),
        "a hub opts in locally, not by its own record"
    );
    assert!(!sealed_for(&desktop, "slskd", "evil3"));
    let status = desktop.sync().status().unwrap();
    assert!(status["pendingApproval"].to_string().contains("evil3"));
    let peers = status["peers"].as_array().unwrap();
    assert_eq!(
        peers[0]["hub"], true,
        "the role was fixed when it was linked"
    );
    // Only the owner here can opt a hub in, and only a hub.
    assert!(desktop
        .sync()
        .allow_hub("evil3", vec!["slskd".into()])
        .is_err());
    let granted = desktop
        .sync()
        .allow_hub(&hub_id, vec!["slskd".into(), "youtube".into()])
        .unwrap();
    assert_eq!(granted["providers"], json!(["slskd", "youtube"]));
    desktop.sync().reseal(true).await.unwrap();
    assert!(sealed_for(&desktop, "slskd", &hub_id));
}

/// R3-2: a bare tombstone, or a removal certificate from a hub or a stranger,
/// removes nobody; the owner can take a real removal back to re-pair.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_certificate_from_a_trusted_non_hub_device_removes_a_device() {
    use burrata_store::storage::device_sync::{KIND_DEVICE, KIND_REMOVAL};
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
    let hub_id = hub.sync().device_id().unwrap();
    let at = chrono::Utc::now().timestamp_millis();
    let cert = |by: &str, keys: &burrata_service::device_sync::seal::SyncKeys| {
        json!({"id": phone_id, "by": by, "at": at,
            "sig": keys.sign(&burrata_service::device_sync::removal_message(&phone_id, by, at))})
    };
    let stranger = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    let forged = [
        // an unsigned tombstone of the device record
        op_at(KIND_DEVICE, &phone_id, &hub_id, 3000, true, Value::Null),
        // a certificate signed by the (trusted) hub
        op_at(
            KIND_REMOVAL,
            &phone_id,
            &hub_id,
            3000,
            false,
            cert(&hub_id, &keys_of(&hub)),
        ),
    ];
    let outcome = desktop.store().sync_apply(&forged, &cats(all())).unwrap();
    assert_eq!(outcome.rejected, 1, "the bare tombstone is refused");
    desktop.sync().sync_now(None).await.unwrap();
    assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
    // ... a certificate from a device nobody trusts, and one with a bad signature.
    let mut bad = cert(&desktop.sync().device_id().unwrap(), &keys_of(&desktop));
    bad["sig"] = cert(&phone_id, &keys_of(&desktop))["sig"].clone();
    for forged in [cert("evil", &stranger), bad] {
        desktop
            .store()
            .sync_apply(
                &[op_at(KIND_REMOVAL, &phone_id, "evil", 9000, false, forged)],
                &cats(all()),
            )
            .unwrap();
        desktop.sync().sync_now(None).await.unwrap();
        assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
    }
    assert_eq!(peer_state(&desktop, "Phone"), "active");
    assert!(desktop.sync().reseal(true).await.unwrap() >= 1);
    assert!(sealed_for(&desktop, "slskd", &phone_id));
    // A real removal by the owner works, and can be taken back to re-pair.
    desktop.sync().remove_device("Phone").await.unwrap();
    assert!(desktop.store().sync_device_removed(&phone_id).unwrap());
    let old_cert = desktop
        .store()
        .sync_record(KIND_REMOVAL, &phone_id)
        .unwrap()
        .unwrap()
        .1;
    assert!(desktop.sync().forget_removal("nobody").is_err());
    desktop.sync().forget_removal(&phone_id).unwrap();
    assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
    join(&desktop, &phone, all()).await;
    assert_eq!(peer_state(&desktop, "Phone"), "active");
    // The cleared certificate is not applied again, and a relay replaying the
    // old one (newer clock, forged origin) cannot evict the re-paired device.
    desktop.sync().sync_now(None).await.unwrap();
    assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
    desktop
        .store()
        .sync_apply(
            &[op_at(
                KIND_REMOVAL,
                &phone_id,
                "evil",
                20_000,
                false,
                old_cert,
            )],
            &cats(all()),
        )
        .unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
    assert_eq!(peer_state(&desktop, "Phone"), "active");
}

/// R3-3 and R3-4: approval is by key fingerprint (a shared name is refused),
/// and a relay cannot flood the approval list or the sequence markers.
#[tokio::test(flavor = "multi_thread")]
async fn approval_matches_by_key_and_unconfirmed_devices_are_bounded() {
    let (desktop, hub) = (
        node("Desktop", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    let (a, b) = (
        burrata_service::device_sync::seal::SyncKeys::generate().unwrap(),
        burrata_service::device_sync::seal::SyncKeys::generate().unwrap(),
    );
    let mut ops = vec![
        op_at(
            "device",
            "twin-a",
            "twin-a",
            2000,
            false,
            record_with("twin-a", "Twin", &a, false, true, Value::Null, 1),
        ),
        op_at(
            "device",
            "twin-b",
            "twin-b",
            2000,
            false,
            record_with("twin-b", "Twin", &b, false, true, Value::Null, 1),
        ),
    ];
    for i in 0..40 {
        let k = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
        let id = format!("fake-{i}");
        ops.push(op_at(
            "device",
            &id,
            &id,
            2000,
            false,
            record_with(&id, "Fake", &k, false, true, Value::Null, 1),
        ));
    }
    desktop.store().sync_apply(&ops, &cats(all())).unwrap();
    let status = desktop.sync().status().unwrap();
    let pending = status["pendingApproval"].as_array().unwrap();
    assert!(pending.len() <= 16, "listed approvals are capped");
    assert!(
        desktop
            .store()
            .sync_meta_keys("seq:")
            .unwrap()
            .iter()
            .all(|k| !k.contains("fake-") && !k.contains("twin")),
        "nothing is remembered for devices nobody confirmed"
    );
    assert!(
        status["fingerprint"].as_str().unwrap().len() > 10,
        "this device shows its own fingerprint"
    );
    // A name two devices share is refused.
    let err = desktop.sync().approve_device("Twin").await.unwrap_err();
    assert!(err.to_string().contains("more than one"), "{err}");
    let fp_a = burrata_service::device_sync::fingerprint(&a.public_hex(), &a.sign_public_hex());
    desktop.sync().approve_device(&fp_a).await.unwrap();
    assert!(sealed_for(&desktop, "slskd", "twin-a"));
    assert!(!sealed_for(&desktop, "slskd", "twin-b"));
}

/// R3-5: an older signed record that a relay replays does not widen what is sealed.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_older_record_does_not_widen_what_is_shared() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    sync_all(&[&desktop, &phone]).await;
    let phone_id = phone.sync().device_id().unwrap();
    // Control: while the phone accepts everything, slskd is sealed for it.
    assert!(desktop.sync().reseal(true).await.unwrap() >= 1);
    assert!(sealed_for(&desktop, "slskd", &phone_id));
    let old = desktop
        .store()
        .sync_record("device", &phone_id)
        .unwrap()
        .unwrap()
        .1;
    // The phone narrows itself; the desktop learns the newer record.
    phone
        .sync()
        .use_connections(vec!["spotify".into()])
        .unwrap();
    sync_all(&[&desktop, &phone]).await;
    // Keep the control envelope until the restriction is known. Otherwise
    // a background exchange can legitimately replace it under the old grant.
    let narrow = desktop
        .store()
        .sync_record("device", &phone_id)
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(narrow["connectionProviders"], json!(["spotify"]));
    assert!(narrow["seq"].as_u64().unwrap() > old["seq"].as_u64().unwrap());
    desktop
        .store()
        .sync_delete_local("sealed_secret", &format!("slskd/{phone_id}"))
        .unwrap();
    assert!(!sealed_for(&desktop, "slskd", &phone_id));
    // A relay replays the old (wider) record with a newer clock.
    desktop
        .store()
        .sync_apply(
            &[op_at("device", &phone_id, &phone_id, 4000, false, old)],
            &cats(all()),
        )
        .unwrap();
    desktop.sync().reseal(true).await.unwrap();
    assert!(
        !sealed_for(&desktop, "slskd", &phone_id),
        "the old record's wider list is ignored"
    );
}

/// R3-6: a clock warning shows next to a working link; it does not take it offline.
#[tokio::test(flavor = "multi_thread")]
async fn a_clock_warning_does_not_mark_an_active_link_offline() {
    // A clean background exchange could clear the warning before the status read.
    let phone = node("Phone", false).await;
    let (directory, open) = manual_initiator();
    let (_, desktop) = open();
    desktop.set_device_name("Desktop").unwrap();
    let (_, token) = phone
        .daemon
        .devices
        .create("Desktop", Tier::Manage)
        .unwrap();
    phone.add_to(&directory, &token);
    let linked = join_service(&desktop, &phone, all()).await;
    assert_eq!(
        linked["syncing"], false,
        "pairing exchange must finish: {linked}"
    );
    let desktop_id = desktop.device_id().unwrap();
    let mut far = op_at(
        "device_removal",
        "x",
        &desktop_id,
        10 * 60 * 1000,
        false,
        json!({"by": "y"}),
    );
    far.delivery = Some((desktop_id.clone(), 1));
    let client = remote_client(&phone, &token);
    let reply = client
        .call_tool(
            "device_sync_peer",
            json!({"op":"exchange_v4","protocol":4,"from": desktop_id,"vv":{"@library-enabled":"~1"},"ops":[far]}),
        )
        .await;
    assert!(reply.is_ok());
    let status = phone.sync().status().unwrap();
    let peer = &status["peers"][0];
    assert_eq!(peer["state"], "active");
    assert!(peer["lastError"].is_null());
    assert!(
        peer["clockWarning"]
            .as_str()
            .is_some_and(|warning| warning.contains("5 minutes")),
        "expected a five-minute clock warning, got {}",
        peer["clockWarning"]
    );
    client
        .call_tool(
            "device_sync_peer",
            json!({"op":"exchange_v4","protocol":4,"from": desktop_id,"vv":{"@library-enabled":"~1"},"ops":[]}),
        )
        .await
        .unwrap();
    assert!(phone.sync().status().unwrap()["peers"][0]["clockWarning"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_link_says_why_and_is_resumed_by_naming_it() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    let peer_state_of = |node: &Node| node.sync().status().unwrap()["peers"][0].clone();
    let peer_id = peer_state_of(&desktop)["peerId"]
        .as_str()
        .unwrap()
        .to_owned();

    // A link stopped without a recorded reason (as older versions left it) is still explained,
    // is not revived by the background loop, and comes back when it is named.
    desktop.store().sync_peer_stop(&peer_id).unwrap();
    let stopped = peer_state_of(&desktop);
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["canResume"], true);
    assert!(stopped["blockedReason"]
        .as_str()
        .unwrap()
        .contains("Stopped"));
    assert_eq!(
        desktop.sync().sync_now(None).await.unwrap()["peers"],
        json!([])
    );
    assert_eq!(peer_state_of(&desktop)["state"], "stopped");
    let track = desktop.track("resumed");
    desktop.store().save_track(&track).unwrap();
    let report = desktop.sync().sync_now(Some("Phone")).await.unwrap();
    assert_eq!(report["peers"][0]["resumed"], true, "{report}");
    let active = peer_state_of(&desktop);
    assert_eq!(active["state"], "active");
    assert!(active["blockedReason"].is_null());
    assert!(phone.store().get_track(&track.id).unwrap().is_some());

    // Stopping here records why, on this side and on the device that was told.
    desktop.sync().stop("Phone").await.unwrap();
    let mine = peer_state_of(&desktop);
    assert_eq!(mine["state"], "stopped");
    assert!(mine["blockedReason"]
        .as_str()
        .unwrap()
        .contains("stopped here"));
    let theirs = peer_state_of(&phone);
    assert_eq!(theirs["state"], "stopped");
    assert!(theirs["blockedReason"]
        .as_str()
        .unwrap()
        .contains("Desktop stopped syncing"));
    assert_eq!(theirs["canResume"], false);

    // When the other end stopped the link itself too, it no longer holds it: resuming says so
    // and stays stopped.
    phone.sync().stop("Desktop").await.unwrap();
    let report = desktop.sync().sync_now(Some("Phone")).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], false);
    let still = peer_state_of(&desktop);
    assert_eq!(still["state"], "stopped");
    assert!(still["blockedReason"]
        .as_str()
        .unwrap()
        .contains("no longer has this link"));
    // A name that is not a link says so instead of answering nothing.
    let none = desktop.sync().sync_now(Some("Nobody")).await.unwrap();
    assert_eq!(none["peers"][0]["ok"], false);
}

struct FlakyMinter(std::sync::atomic::AtomicBool);
impl burrata_service::device_sync::TokenMinter for FlakyMinter {
    fn revoke(&self, _: &str) -> Result<(), String> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err("hub unreachable".into())
        } else {
            Ok(())
        }
    }
    fn mint_owner(&self, _: &str) -> Result<(String, String), String> {
        Err("not used".into())
    }
}

/// R3-7: a grant that could not be revoked is kept and retried.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_could_not_be_revoked_is_retried() {
    let n = node("Solo", false).await;
    let svc = DeviceSyncService::new(
        n.store(),
        Arc::new(StoredPeerDirectory::new(n.dir.path(), n.keyring.clone())),
        Arc::new(burrata_daemon::sync_peers::CredentialSecrets(
            n.keyring.clone(),
        )),
        Arc::new(burrata_service::device_sync::connections::NoConnections),
        "Solo again",
        false,
    );
    let minter = Arc::new(FlakyMinter(std::sync::atomic::AtomicBool::new(true)));
    svc.set_token_minter(minter.clone());
    let store = n.store();
    store
        .sync_put_local("device", "ghost", &json!({"name": "Ghost"}))
        .unwrap();
    store
        .sync_set_meta("admit:ghost", "tok|99999999999")
        .unwrap();
    store.sync_set_meta("link:ghost", "ghost-token").unwrap();
    svc.remove_device("ghost").await.unwrap();
    assert!(store.sync_device_removed("ghost").unwrap());
    assert!(
        store.sync_meta("admit:ghost").unwrap().is_some(),
        "kept for a retry"
    );
    assert!(store.sync_meta("link:ghost").unwrap().is_some());
    minter.0.store(false, std::sync::atomic::Ordering::SeqCst);
    svc.remove_device("ghost").await.unwrap();
    assert!(store.sync_meta("admit:ghost").unwrap().is_none());
    assert!(store.sync_meta("link:ghost").unwrap().is_none());
}

/// N4-1: junk device records neither fill the registry nor block a real removal.
#[tokio::test(flavor = "multi_thread")]
async fn a_flood_of_device_records_does_not_block_a_real_removal() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    sync_all(&[&desktop, &phone, &hub]).await;
    let phone_id = phone.sync().device_id().unwrap();
    // Unsigned junk is refused outright; signed but unconfirmed junk is evicted.
    let unsigned: Vec<_> = (0..70)
        .map(|i| {
            let id = format!("junk-{i}");
            op_at(
                "device",
                &id,
                &id,
                2000,
                false,
                json!({"name": "J", "pubkey": "00", "sigkey": "00", "sig": "00"}),
            )
        })
        .collect();
    let out = hub.store().sync_apply(&unsigned, &cats(all())).unwrap();
    assert_eq!((out.applied, out.rejected), (0, 70));
    let signed: Vec<_> = (0..100)
        .map(|i| {
            let id = format!("signed-{i}");
            let k = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
            op_at(
                "device",
                &id,
                &id,
                2000,
                false,
                record_with(&id, "S", &k, false, true, Value::Null, 1),
            )
        })
        .collect();
    hub.store().sync_apply(&signed, &cats(all())).unwrap();
    desktop.sync().remove_device("Phone").await.unwrap();
    sync_all(&[&desktop, &hub]).await;
    assert!(
        hub.store().sync_device_removed(&phone_id).unwrap(),
        "the certificate still got in and applied"
    );
}

/// N4-3: an approved device that says it is a hub is treated as one.
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_device_that_claims_to_be_a_hub_stays_restricted() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    let phone_id = phone.sync().device_id().unwrap();
    let k = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    desktop
        .store()
        .sync_apply(
            &[op_at(
                "device",
                "srv",
                "srv",
                2000,
                false,
                record_with("srv", "Srv", &k, true, true, Value::Null, 1),
            )],
            &cats(all()),
        )
        .unwrap();
    let status = desktop.sync().status().unwrap();
    assert_eq!(status["pendingApproval"][0]["claimsHub"], true);
    desktop.sync().approve_device("srv").await.unwrap();
    desktop.sync().reseal(true).await.unwrap();
    assert!(
        !sealed_for(&desktop, "slskd", "srv"),
        "a hub gets nothing without allowHub"
    );
    // Its removal certificates do not count either.
    let at = chrono::Utc::now().timestamp_millis();
    let cert = json!({"id": phone_id, "by": "srv", "at": at,
        "sig": k.sign(&burrata_service::device_sync::removal_message(&phone_id, "srv", at))});
    desktop
        .store()
        .sync_apply(
            &[op_at("device_removal", &phone_id, "srv", 3000, false, cert)],
            &cats(all()),
        )
        .unwrap();
    desktop.sync().sync_now(None).await.unwrap();
    assert!(!desktop.store().sync_device_removed(&phone_id).unwrap());
}

/// The single-hop hub introduction: who may introduce, and what the hub must prove.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_introduction_needs_a_confirmed_non_hub_introducer_and_a_hub_that_proves_itself() {
    let (desktop, phone, hub, other) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
        node("Other", false).await,
    );
    let (_, hub_tok) = desktop.pair_to_with_token(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    let (_, phone_tok) = desktop.pair_to_with_token(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    let hub_id = hub.sync().device_id().unwrap();
    let phone_id = phone.sync().device_id().unwrap();
    let hub_keys = keys_of(&hub);
    let grant_for = |token: &str, id: &str, server: &Node, pubkey: &str, sigkey: &str| {
        json!({"op":"receive_hub","hubId": id,"hubName": server.name,
            "address": format!("https://127.0.0.1:{}", server.daemon.network_addr.unwrap().port()),
            "fingerprint": server.daemon.tls_fingerprint,
            "token": token, "hubPubkey": pubkey, "hubSigkey": sigkey})
    };
    let phone_client = remote_client(&phone, &phone_tok);
    // Linking the desktop to the phone already introduced the hub to the phone.
    assert_eq!(peer_state(&phone, "Home server"), "active");
    let _ = (hub_tok, phone_id);
    let token = "t".to_owned();
    let stranger = burrata_service::device_sync::seal::SyncKeys::generate().unwrap();
    // The hub's keys must be the ones the introducer pinned.
    let wrong = grant_for(
        &token,
        &hub_id,
        &hub,
        &stranger.public_hex(),
        &stranger.sign_public_hex(),
    );
    assert!(phone_client
        .call_tool("device_sync_peer", wrong)
        .await
        .is_err());
    // A device that is not a hub cannot be introduced as one.
    let _ = other.sync().status(); // creates its keys
    let not_hub = grant_for(
        "t",
        &other.sync().device_id().unwrap(),
        &other,
        &keys_of(&other).public_hex(),
        &keys_of(&other).sign_public_hex(),
    );
    assert!(phone_client
        .call_tool("device_sync_peer", not_hub)
        .await
        .is_err());
    let status = phone.sync().status().unwrap();
    let row = status["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Home server")
        .unwrap();
    assert_eq!(row["introducedBy"], "Desktop");
    assert_eq!(row["hub"], true);
    // A hub never introduces: the hub, linked to the phone, is refused.
    let (_, hub_to_phone) = hub.pair_to_with_token(&phone, Tier::Manage);
    join(&hub, &phone, all()).await;
    let again = grant_for(
        "t",
        &hub_id,
        &hub,
        &hub_keys.public_hex(),
        &hub_keys.sign_public_hex(),
    );
    assert!(remote_client(&phone, &hub_to_phone)
        .call_tool("device_sync_peer", again)
        .await
        .is_err());
}

/// GitHub's Windows machines need about 14 s per sync round in a debug build (steady, not growing: run
/// 51416537856), so half the library keeps the test inside the limit there. Everywhere else it is 12,000 entries.
const LARGE_SYNC_PLAYLISTS: usize = if cfg!(all(windows, debug_assertions)) {
    50
} else {
    100
};
/// A hosted Windows runner needs about 9 s for each batch of a debug build, the same for the first batch and
/// the 24th, so the whole library takes it nearly ten minutes. Elsewhere it takes two to four.
const LARGE_SYNC_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(windows) { 900 } else { 300 });

/// A phone pairs with a desktop that already holds a large library; the first sync, a second sync
/// started at the same moment, the desktop's own loop and ordinary local writes on both devices all
/// run at once. None may fail with a locked database, and the phone ends up with everything.
#[test]
fn first_sync_of_a_large_library_survives_concurrent_syncs_and_local_writes() {
    // Tokio deadlines cannot interrupt an active spawn_blocking call, and its
    // runtime waits for started blocking work on drop. Bound this fixture from
    // a parent process too so a stuck lock cannot consume the entire CI job.
    const CHILD: &str = "BURRATA_LARGE_SYNC_FIXTURE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        // Only this one-test child owns the process panic hook. Tokio can
        // catch a worker panic even during runtime drop, after block_on returns.
        use std::sync::atomic::{AtomicBool, Ordering};
        static PANICKED: AtomicBool = AtomicBool::new(false);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICKED.store(true, Ordering::SeqCst);
            previous(info);
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(run_large_library_sync_fixture());
        drop(runtime);
        assert!(
            !PANICKED.load(Ordering::SeqCst),
            "large-sync worker panicked"
        );
        return;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    #[cfg(all(windows, debug_assertions))]
    command.env("BURRATA_SYNC_FIXTURE_TRACE", "1");
    let mut child = command
        .env(CHILD, "1")
        .args([
            "--exact",
            "first_sync_of_a_large_library_survives_concurrent_syncs_and_local_writes",
            "--nocapture",
        ])
        .spawn()
        .expect("start isolated large-sync fixture");
    let deadline =
        std::time::Instant::now() + LARGE_SYNC_LIMIT + std::time::Duration::from_secs(180);
    loop {
        if let Some(status) = child.try_wait().expect("poll large-sync fixture child") {
            assert!(
                status.success(),
                "large-sync fixture child exited with {status}"
            );
            return;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().expect("stop timed-out fixture child");
            child.wait().expect("reap fixture child");
            panic!("large-sync fixture exceeded 480s including setup and runtime shutdown; see last phase");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

async fn run_large_library_sync_fixture() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct StopWriters(Arc<AtomicBool>);
    impl Drop for StopWriters {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    // Long lock waits and holds (with the operation that caused them) go to stderr.
    std::env::set_var("BURRATA_DB_METRICS", "1");
    // Measured (12,000 entries, three concurrent syncs, local writes): about 85 s per phone sync and
    // 135 s for the whole sync phase at opt-level 1; 230 to 315 s for the whole test in a plain debug
    // build while other builds run. Store work runs on the blocking pool, so four runtime workers keep
    // accepting connections (see `a_two_worker_daemon_accepts_new_connections_during_a_large_sync`).
    eprintln!("large-sync fixture: start private daemons");
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    phone.pair_to(&desktop, Tier::Manage);
    // Playlists of 120 distinct tracks each: 12,000 tracks (6,000 on Windows) and as many entries.
    let mut playlists = Vec::new();
    for p in 0..LARGE_SYNC_PLAYLISTS {
        let pid = desktop
            .store()
            .create_collection(&format!("List {p}"))
            .unwrap()
            .id;
        let tracks: Vec<Track> = (0..120)
            .map(|i| desktop.track(&format!("{p}-{i}")))
            .collect();
        desktop
            .store()
            .replace_playlist_entries(&pid, &tracks)
            .unwrap();
        playlists.push(pid);
        if (p + 1) % 20 == 0 {
            eprintln!(
                "large-sync fixture: seeded {} of {} entries",
                (p + 1) * 120,
                LARGE_SYNC_PLAYLISTS * 120
            );
        }
    }
    eprintln!("large-sync fixture: pair and start first exchange");
    let pairing = join_with_status(&phone, &desktop, all()).await;
    let diagnostics =
        cfg!(debug_assertions) && std::env::var("BURRATA_SYNC_FIXTURE_TRACE").as_deref() == Ok("1");
    if diagnostics {
        eprintln!(
            "[sync-fixture] confirm syncing={:?}",
            pairing["syncing"].as_bool()
        );
    }

    let commits = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let writers_done = Arc::new(AtomicBool::new(false));
    let stop_writers = StopWriters(writers_done.clone());
    let write_on = |node: &Node, label: &'static str, index: usize| {
        let store = node.store();
        let done = writers_done.clone();
        let commits = commits.clone();
        tokio::task::spawn_blocking(move || {
            let mut n = 0;
            // Keep real commits at both endpoints without making every
            // first-round snapshot larger as the concurrent exchange slows.
            while !done.load(Ordering::Relaxed) {
                store
                    .set_note(
                        "artist",
                        &format!("name:{label}{}", n % 128),
                        label,
                        &format!("local write {n}"),
                        None,
                    )
                    .expect("a local write is never refused while syncing");
                n += 1;
                if diagnostics {
                    commits[index].store(n, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            n
        })
    };
    let writers = [write_on(&phone, "p", 0), write_on(&desktop, "d", 1)];

    eprintln!("large-sync fixture: concurrent sync calls and local writers");
    let started = Instant::now();
    let (phone_sync, desktop_sync) = (phone.sync(), desktop.sync());
    let timed = |label: &'static str, sync: Arc<DeviceSyncService>| async move {
        let result = sync.sync_now(None).await;
        eprintln!(
            "{label} finished at {:?}: call_ok={}",
            started.elapsed(),
            result.is_ok()
        );
        result
    };
    let print_commits = move |commits: &[AtomicUsize; 2]| {
        eprintln!(
            "[sync-fixture] elapsed_ms={} phone_commits={} desktop_commits={}",
            started.elapsed().as_millis(),
            commits[0].load(Ordering::Relaxed),
            commits[1].load(Ordering::Relaxed),
        );
    };
    let reporter = diagnostics.then(|| {
        let commits = commits.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                print_commits(&commits);
            }
        })
    });
    let deadline = tokio::time::Instant::from_std(started + LARGE_SYNC_LIMIT);
    let results = tokio::time::timeout_at(deadline, async {
        tokio::join!(
            timed("phone sync 1", phone_sync.clone()),
            timed("phone sync 2", phone_sync.clone()),
            timed("desktop sync", desktop_sync.clone()),
        )
    })
    .await;
    // Signal the writers before any timeout assertion can unwind the test.
    drop(stop_writers);
    if let Some(reporter) = reporter {
        reporter.abort();
        print_commits(&commits);
    }
    let (a, b, c) = results.expect("concurrent large sync calls exceeded the deadline");
    for writer in writers {
        let writes = tokio::time::timeout_at(deadline, writer)
            .await
            .expect("local writer did not finish before the deadline")
            .expect("local writer panicked");
        assert!(
            writes >= 16,
            "expected sustained local commits, got {writes}"
        );
    }
    for result in [a, b, c] {
        let report = result.unwrap().to_string();
        assert!(
            !report.contains("locked") && !report.contains("\"ok\":false"),
            "sync failed: {report}"
        );
    }
    eprintln!("large-sync fixture: final convergence");
    tokio::time::timeout_at(deadline, sync_all(&[&phone, &desktop]))
        .await
        .expect("final large sync convergence exceeded the deadline");
    let elapsed = started.elapsed();
    eprintln!(
        "{} entry first sync (three concurrent syncs, local writes, debug build): {elapsed:?}",
        LARGE_SYNC_PLAYLISTS * 120
    );
    // Measured on CI at about 110 s in a debug build with three syncs competing and 135 s at opt-level 1 on a
    // busy workstation; the bound catches a return to the per-batch full collect (which made this scale with
    // library size times batches), not machine speed.
    assert!(
        elapsed < LARGE_SYNC_LIMIT,
        "a {} entry first sync took {elapsed:?}",
        LARGE_SYNC_PLAYLISTS * 120
    );
    for pid in &playlists {
        assert_eq!(
            phone.playlist_ids(pid).len(),
            120,
            "the phone has playlist {pid}"
        );
    }
    // Drain the listeners and sync workers while the child's runtime is still
    // active. The parent watchdog also covers this phase.
    eprintln!("large-sync fixture: shut down private daemons");
    tokio::join!(phone.daemon.shutdown(), desktop.daemon.shutdown());
}

/// A phone-sized daemon (two runtime workers) keeps accepting connections while a large first sync runs
/// against it: the store work of a sync batch runs on the blocking pool, never on the workers that accept
/// and answer requests. A fresh TLS connection and a cheap call, made from a separate thread and runtime
/// every 200 ms for as long as the sync runs, each finish well inside the clients' 8 s connect timeout.
/// Two more clients meanwhile list the whole library, search it and estimate a backup in a loop: those
/// handlers read SQLite and the filesystem inline, so they run on the blocking pool as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_two_worker_daemon_accepts_new_connections_during_a_large_sync() {
    // Long lock waits and holds (with the operation that caused them) go to stderr.
    std::env::set_var("BURRATA_DB_METRICS", "1");
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    let token = phone.pair_to_with_token(&desktop, Tier::Manage).1;
    for p in 0..40 {
        let pid = desktop
            .store()
            .create_collection(&format!("List {p}"))
            .unwrap()
            .id;
        let tracks: Vec<Track> = (0..120)
            .map(|i| desktop.track(&format!("{p}-{i}")))
            .collect();
        desktop
            .store()
            .replace_playlist_entries(&pid, &tracks)
            .unwrap();
    }
    let library: Vec<Track> = (0..5000)
        .map(|i| desktop.track(&format!("lib-{i}")))
        .collect();
    desktop.store().save_library_tracks(&library).unwrap();
    join(&phone, &desktop, all()).await;

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Release the load callers and observers together when the exchange starts.
    let exchange_start = Arc::new(std::sync::Barrier::new(5));
    let heavy: Vec<_> = (0..2)
        .map(|n| {
            let done = done.clone();
            let exchange_start = exchange_start.clone();
            let (port, fingerprint, token) = (
                desktop.daemon.network_addr.unwrap().port(),
                desktop.daemon.tls_fingerprint.clone(),
                token.clone(),
            );
            std::thread::spawn(move || {
                exchange_start.wait();
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let client = burrata_remote::RemoteClient::new(&burrata_remote::Connection {
                    address: format!("https://127.0.0.1:{port}"),
                    fingerprint: fingerprint
                        .as_deref()
                        .map(|f| burrata_remote::Fingerprint::parse(f).unwrap()),
                    token,
                })
                .unwrap();
                let mut calls = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ =
                        runtime.block_on(client.call_tool("list_tracks", json!({"view": "all"})));
                    let _ = runtime.block_on(
                        client.call_tool("search_library", json!({"query": "a", "limit": 100})),
                    );
                    let _ = runtime.block_on(client.call_tool("estimate_backup", json!({})));
                    calls += 3;
                    std::thread::sleep(std::time::Duration::from_millis(700 * (n + 1)));
                }
                calls
            })
        })
        .collect();
    let probe = {
        let done = done.clone();
        let exchange_start = exchange_start.clone();
        let (port, fingerprint) = (
            desktop.daemon.network_addr.unwrap().port(),
            desktop.daemon.tls_fingerprint.clone(),
        );
        std::thread::spawn(move || {
            exchange_start.wait();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let mut slowest = std::time::Duration::ZERO;
            let mut all = Vec::new();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let started = std::time::Instant::now();
                let client = burrata_remote::RemoteClient::new(&burrata_remote::Connection {
                    address: format!("https://127.0.0.1:{port}"),
                    fingerprint: fingerprint
                        .as_deref()
                        .map(|f| burrata_remote::Fingerprint::parse(f).unwrap()),
                    token: token.clone(),
                })
                .unwrap();
                runtime
                    .block_on(client.call_tool("playback_state", json!({})))
                    .expect("a new connection is answered while a sync runs");
                let first = started.elapsed();
                let again = std::time::Instant::now();
                runtime
                    .block_on(client.call_tool("playback_state", json!({})))
                    .expect("a second call on the same connection is answered");
                let second = again.elapsed();
                if first > slowest {
                    eprintln!("slow probe: first call {first:?}, second call {second:?}");
                }
                slowest = slowest.max(first);
                all.push(first);
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            (slowest, all)
        })
    };
    let progress = {
        let done = done.clone();
        let exchange_start = exchange_start.clone();
        let responder = desktop.sync();
        std::thread::spawn(move || {
            exchange_start.wait();
            // Keep status reads off the connection probe's schedule. They can wait on the store.
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let status = responder.status().unwrap();
                if status["peers"]
                    .as_array()
                    .is_some_and(|peers| peers.iter().any(|p| p["syncing"]["received"].is_u64()))
                {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            false
        })
    };
    exchange_start.wait();
    let started = std::time::Instant::now();
    let report = phone.sync().sync_now(None).await.unwrap().to_string();
    let elapsed = started.elapsed();
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let (slowest, mut samples) = probe.join().unwrap();
    let probes = samples.len();
    assert!(
        progress.join().unwrap(),
        "the status never showed the sync's progress: report {report}; desktop {}; phone {}",
        desktop.sync().status().unwrap()["peers"],
        phone.sync().status().unwrap()["peers"]
    );
    let heavy_calls: u32 = heavy.into_iter().map(|h| h.join().unwrap()).sum();
    eprintln!("{heavy_calls} list, search and estimate calls ran alongside");
    assert!(
        heavy_calls >= 6,
        "the heavy callers barely ran ({heavy_calls})"
    );
    assert!(
        !report.contains("\"ok\":false"),
        "the sync itself failed: {report}"
    );
    assert!(probes >= 3, "the sync was too short to probe ({probes})");
    samples.sort();
    let p90 = samples[probes * 9 / 10];
    eprintln!(
        "{probes} new connections during the sync; p90 {p90:?}, slowest {slowest:?}; 4,800 entries in {elapsed:?} ({:.0}/s)",
        4800.0 / elapsed.as_secs_f64()
    );
    // Starved accept workers make most new connections wait (the old code: every one for seconds); a busy
    // shared host only adds the odd outlier, so the check is on the 90th percentile, with a hard cap well under the 4.9 s stall of the old code.
    assert!(
        p90 < std::time::Duration::from_secs(1),
        "new connections were slow while a sync ran: p90 {p90:?}, slowest {slowest:?}"
    );
    // The p90 above is the regression detector (starved workers delay most connections, not one). The cap
    // only bounds the odd outlier of a host running other heavy builds: well under the clients' 8 s
    // connect timeout, so a connection that took longer would have failed a real client.
    assert!(
        slowest < std::time::Duration::from_secs(6),
        "a new connection took {slowest:?} while a sync ran"
    );
}

/// Confirming a link waits only so long for its first sync; the rest carries on in the background loop
/// from the progress saved after every batch, and the phone ends up with everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_first_sync_that_outlasts_the_wait_continues_in_the_background() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    phone.pair_to(&desktop, Tier::Manage);
    let mut playlists = Vec::new();
    for p in 0..30 {
        let pid = desktop
            .store()
            .create_collection(&format!("List {p}"))
            .unwrap()
            .id;
        let tracks: Vec<Track> = (0..120)
            .map(|i| desktop.track(&format!("{p}-{i}")))
            .collect();
        desktop
            .store()
            .replace_playlist_entries(&pid, &tracks)
            .unwrap();
        playlists.push(pid);
    }
    phone
        .sync()
        .set_first_sync_wait(std::time::Duration::from_millis(1));
    phone
        .sync()
        .start(&desktop.name, cats(all()), false)
        .await
        .unwrap();
    desktop.sync().accept(None, true, None).unwrap();
    let code = desktop.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let confirmed = phone.sync().confirm(&desktop.name, &code).await.unwrap();
    assert_eq!(confirmed["state"], "active");
    assert_eq!(
        confirmed["syncing"], true,
        "the wait ran out, so the link says its first sync is still going: {confirmed}"
    );
    // Nothing else triggers a sync: the background loop was woken by the hand-off.
    let started = std::time::Instant::now();
    loop {
        if playlists
            .iter()
            .all(|pid| phone.playlist_ids(pid).len() == 120)
        {
            break;
        }
        // Slow Windows machines in CI: see LARGE_SYNC_PLAYLISTS.
        let limit = if cfg!(windows) { 900 } else { 240 };
        assert!(
            started.elapsed() < std::time::Duration::from_secs(limit),
            "the background loop never finished the first sync"
        );
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    eprintln!(
        "the first sync finished in the background after {:?}",
        started.elapsed()
    );
}

/// Connections are a default-on category: a device that joins gets the owner's connections
/// without any send or use call, and the relay hub cannot read them.
#[tokio::test(flavor = "multi_thread")]
async fn a_joining_device_gets_connections_without_any_send_or_use_call() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    // The phone joins later; nobody calls reseal, sendConnections or useConnections.
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    sync_all(&[&desktop, &phone, &hub]).await;
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("slskd-secret-key"),
        "the phone received the connection on its own"
    );
    // The hub relays ciphertext only: it never received a copy for itself and cannot open one.
    assert!(hub.keyring.get("slskd").unwrap().is_none());
    let hub_files = std::fs::read_dir(hub.dir.path())
        .unwrap()
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .any(|bytes| bytes.windows(16).any(|w| w == b"slskd-secret-key"));
    assert!(!hub_files, "the secret is not in any hub file");
}

#[tokio::test(flavor = "multi_thread")]
async fn unrelated_save_and_stale_ai_edit_cannot_reactivate_imported_key() {
    use burrata_providers::connections::{AiTask, ArtistTexts};
    use burrata_service::handlers::call;
    let phone = node("Phone", false).await;
    let ctx = &phone.daemon.service.ctx;
    let loaded = call(
        ctx,
        "save_connections",
        json!({"update":{"settings":{"lyricsTranslation":{"artistTexts":"on"}}}}),
    )
    .await
    .unwrap();
    let service = json!({"provider":"auto","baseUrl":"https://openrouter.ai/api/v1","model":"openai/gpt-6-luna","taskModels":{}});
    assert_eq!(
        ctx.connections
            .import_ai_key("fixture-ai", &service)
            .unwrap(),
        "copied"
    );
    // An older tab submits its whole pre-import form for a Discogs edit.
    let mut legacy = loaded["settings"].clone();
    legacy["discogsEnabled"] = json!(false);
    assert!(call(
        ctx,
        "save_connections",
        json!({"update":{"settings":legacy,"sessionOnly":false}})
    )
    .await
    .is_err());
    assert!(ctx.connections.settings().unwrap().discogs_enabled);
    let saved = call(
        ctx,
        "save_connections",
        json!({"update":{"settings":{"discogsEnabled":false}}}),
    )
    .await
    .unwrap();
    assert_eq!(saved["settings"]["discogsEnabled"], false);
    assert!(loaded["aiRevision"].is_string());
    assert_ne!(saved["aiRevision"], loaded["aiRevision"]);
    let language = call(
        ctx,
        "save_connections",
        json!({"settings":{"lyricsTranslation":{"targetLanguage":"fr"}}}),
    )
    .await
    .unwrap();
    assert_eq!(
        language["settings"]["lyricsTranslation"]["targetLanguage"],
        "fr"
    );
    let stale = json!({"update":{"aiRevision":loaded["aiRevision"],"settings":{"lyricsTranslation":{"enabled":true,"artistTexts":"on"}}}});
    assert!(call(ctx, "save_connections", stale).await.is_err());
    let ai = ctx.connections.settings().unwrap().lyrics_translation;
    assert!(!ai.enabled);
    assert_eq!(ai.artist_texts, ArtistTexts::Off);
    // Neither the paid fallback nor the missing-artist path can obtain a request.
    assert!(ctx.connections.song_translation(true).unwrap().is_none());
    assert!(ctx.connections.ai_connection(AiTask::Information).is_err());
    let enabled = call(ctx, "save_connections", json!({"update":{"aiRevision":language["aiRevision"],"settings":{"lyricsTranslation":{"artistTexts":"on"}}}})).await.unwrap();
    assert_eq!(
        enabled["settings"]["lyricsTranslation"]["artistTexts"],
        "on"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn session_ai_key_is_never_sealed_even_on_resend() {
    use burrata_providers::connections::ConnectionManager;
    use burrata_service::handlers::call;
    use burrata_store::storage::device_sync::KIND_SEALED;
    const AI: &str = "lyrics_translation";
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    let ctx = &desktop.daemon.service.ctx;
    desktop.sync().set_ai_key_enabled(true).unwrap();
    phone.sync().set_ai_key_enabled(true).unwrap();
    call(ctx, "save_connections", json!({"update":{"settings":{},"lyricsTranslationApiKey":"fixture-session","sessionOnly":true}})).await.unwrap();
    assert!(ctx.connections.credential(AI).unwrap().is_some());
    phone.pair_to(&desktop, Tier::Manage);
    join(&phone, &desktop, all()).await;
    sync_all(&[&desktop, &phone]).await;
    let peer = phone.sync().device_id().unwrap();
    let slot = format!("{AI}/{peer}");
    assert!(desktop
        .store()
        .sync_record(KIND_SEALED, &slot)
        .unwrap()
        .is_none());
    let result = call(
        ctx,
        "start_device_sync",
        json!({"action":"sendConnections","peer":peer,"providers":[AI]}),
    )
    .await
    .unwrap();
    assert_eq!(result["sealedFor"], 0);
    sync_all(&[&desktop, &phone]).await;
    for device in [&desktop, &phone] {
        assert!(device
            .store()
            .sync_record(KIND_SEALED, &slot)
            .unwrap()
            .is_none());
        assert!(device.keyring.get(AI).unwrap().is_none());
        let restarted = ConnectionManager::with_keyring(device.store(), device.keyring.clone());
        assert!(restarted.credential(AI).unwrap().is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ai_key_requires_both_devices_and_never_enables_paid_work() {
    use burrata_providers::connections::{
        AiTask, ArtistTexts, ConnectionUpdate, LyricsTranslationProvider,
    };
    use burrata_store::storage::device_sync::KIND_SEALED;
    const AI: &str = "lyrics_translation";
    const SECRET: &str = "fixture-private-ai-key";
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Hub", true).await,
    );
    let source = &desktop.daemon.service.ctx.connections;
    let target = &phone.daemon.service.ctx.connections;
    let mut local = target.settings().unwrap();
    local.lyrics_translation.artist_texts = ArtistTexts::On;
    local.lyrics_translation.ai_first = true;
    target
        .update(ConnectionUpdate {
            settings: local,
            ..Default::default()
        })
        .unwrap();
    let mut policy = phone.store().settings().unwrap();
    policy.ai_matching.enabled = true;
    phone.store().save_settings(&policy).unwrap();
    let mut settings = source.settings().unwrap();
    let ai = &mut settings.lyrics_translation;
    ai.provider = LyricsTranslationProvider::GoogleFree;
    ai.base_url = "https://service.example.test/v1".into();
    ai.model = "main".into();
    ai.task_models.song_matching = "match".into();
    ai.task_models.information = "info".into();
    ai.task_models.lyrics_translation = "songs".into();
    ai.task_models.word_explanations = "words".into();
    ai.target_language = "de".into();
    ai.ai_first = true;
    ai.artist_texts = ArtistTexts::On;
    source
        .update(ConnectionUpdate {
            settings: settings.clone(),
            lyrics_translation_api_key: Some(SECRET.into()),
            ..Default::default()
        })
        .unwrap();
    let host = BuiltinConnections {
        store: desktop.store(),
        manager: source.clone(),
        sign_ins: None,
    };
    assert_eq!(desktop.sync().status().unwrap()["syncAiKey"], false);
    assert!(!host.export().await.iter().any(|item| item.provider == AI));
    phone.pair_to(&desktop, Tier::Manage);
    desktop.pair_to(&hub, Tier::Manage);
    join(&phone, &desktop, all()).await;
    join(&desktop, &hub, all()).await;
    let nodes = [&desktop, &phone, &hub];
    let slot = format!("{AI}/{}", phone.sync().device_id().unwrap());
    let empty = || {
        assert!(desktop
            .store()
            .sync_record(KIND_SEALED, &slot)
            .unwrap()
            .is_none())
    };
    desktop.sync().set_ai_key_enabled(true).unwrap();
    sync_all(&nodes).await;
    empty();
    desktop.sync().set_ai_key_enabled(false).unwrap();
    phone.sync().set_ai_key_enabled(true).unwrap();
    sync_all(&nodes).await;
    empty();
    set_peer_connections(&desktop, "Phone", false);
    desktop.sync().set_ai_key_enabled(true).unwrap();
    sync_all(&nodes).await;
    empty();
    desktop.sync().set_connections_enabled(false).unwrap();
    set_peer_connections(&desktop, "Phone", true);
    sync_all(&nodes).await;
    empty();
    let mut events = phone.daemon.bus.subscribe(
        Some(phone.daemon.bus.last_seq()),
        burrata_service::events::NameFilter::parse(None),
    );
    desktop.sync().set_connections_enabled(true).unwrap();
    // The phone has not yet received either offline save. Try both the
    // phone's pull and the desktop's upload to the hub after withdrawal.
    for ai_only in [true, false] {
        desktop.sync().reseal(false).await.unwrap();
        assert!(desktop
            .store()
            .sync_record(KIND_SEALED, &slot)
            .unwrap()
            .is_some());
        if ai_only {
            desktop.sync().set_ai_key_enabled(false).unwrap();
        } else {
            desktop.sync().set_connections_enabled(false).unwrap();
        }
        empty();
        sync_all(&nodes).await;
        for peer in [&phone, &hub] {
            assert!(peer
                .store()
                .sync_record(KIND_SEALED, &slot)
                .unwrap()
                .is_none());
            assert!(peer.keyring.get(AI).unwrap().is_none());
        }
        desktop.sync().set_ai_key_enabled(true).unwrap();
        desktop.sync().set_connections_enabled(true).unwrap();
    }
    sync_all(&nodes).await;
    assert_eq!(phone.keyring.get(AI).unwrap().as_deref(), Some(SECRET));
    let received = target.settings().unwrap().lyrics_translation;
    assert_eq!(received.provider, settings.lyrics_translation.provider);
    assert_eq!(received.base_url, settings.lyrics_translation.base_url);
    assert_eq!(received.model, "main");
    assert_eq!(
        received.task_models,
        settings.lyrics_translation.task_models
    );
    assert_eq!(received.target_language, "en");
    assert!(!received.enabled && !received.ai_first);
    assert_eq!(received.artist_texts, ArtistTexts::Off);
    assert!(!phone.store().settings().unwrap().ai_matching.enabled);
    for task in [
        AiTask::SongMatching,
        AiTask::Information,
        AiTask::WordExplanations,
        AiTask::LyricsTranslation,
    ] {
        assert!(target.ai_connection(task).is_err());
    }
    assert!(target
        .update(ConnectionUpdate {
            settings: Default::default(),
            ..Default::default()
        })
        .is_err());
    assert!(target.song_translation(true).unwrap().is_none());
    assert!(target.lyrics_translation().unwrap().is_none());
    assert!(phone.sync().can_open_sealed(&slot));
    assert!(hub
        .store()
        .sync_record(KIND_SEALED, &slot)
        .unwrap()
        .is_some());
    assert!(!hub.sync().can_open_sealed(&slot));
    assert!(hub.keyring.get(AI).unwrap().is_none());
    for n in nodes {
        assert!(!n.sync().status().unwrap().to_string().contains(SECRET));
        assert!(
            !format!("{:?}", n.store().sync_records_of_kind(KIND_SEALED).unwrap()).contains(SECRET)
        );
    }
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(20), events.next()).await
    {
        assert!(!event.to_json().to_string().contains(SECRET));
    }
    let exported = host.export().await;
    assert!(!format!("{exported:?}").contains(SECRET));
    let item = exported.iter().find(|item| item.provider == AI).unwrap();
    assert_eq!(item.settings.as_object().unwrap().len(), 4);
    desktop.sync().set_ai_key_enabled(false).unwrap();
    sync_all(&nodes).await;
    assert!(phone.keyring.get(AI).unwrap().is_some());
    phone.sync().set_ai_key_enabled(false).unwrap();
    assert_eq!(phone.keyring.get(AI).unwrap().as_deref(), Some(SECRET));
}

#[tokio::test(flavor = "multi_thread")]
async fn ai_import_is_atomic_validated_and_never_replaces_local_choices() {
    use burrata_providers::connections::ConnectionUpdate;
    let n = node("Phone", false).await;
    let host = BuiltinConnections {
        store: n.store(),
        manager: n.daemon.service.ctx.connections.clone(),
        sign_ins: None,
    };
    let item = ConnItem {
        provider: "lyrics_translation".into(),
        secret: "fixture-ai".into(),
        settings: json!({"provider":"googleFree","baseUrl":"https://service.example.test","model":"main","taskModels":{}}),
    };
    let import = |value| host.import(value, "Phone", true);
    assert_eq!(import(item.clone()).await, "skipped");
    n.sync().set_ai_key_enabled(true).unwrap();
    let original = host.manager.settings().unwrap();
    for (key, value) in [
        ("provider", "future"),
        ("baseUrl", "http://insecure.example.test"),
        ("baseUrl", "https://example.test/?key=bad"),
    ] {
        let mut bad = item.clone();
        bad.settings[key] = json!(value);
        assert!(matches!(
            import(bad).await.as_str(),
            "unsupported" | "rejected"
        ));
    }
    n.store().lock_connection().unwrap().execute_batch(
        "CREATE TEMP TRIGGER fail_ai BEFORE INSERT ON settings WHEN new.key='connections' BEGIN SELECT RAISE(ABORT,'busy'); END;"
    ).unwrap();
    assert_eq!(import(item.clone()).await, "failed");
    assert!(n.keyring.get(&item.provider).unwrap().is_none());
    assert_eq!(host.manager.settings().unwrap(), original);
    n.store()
        .lock_connection()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_ai")
        .unwrap();
    let mut custom = original.clone();
    custom.lyrics_translation.model = "mine".into();
    host.manager
        .update(ConnectionUpdate {
            settings: custom.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(import(item.clone()).await, "kept-existing");
    assert_eq!(host.manager.settings().unwrap(), custom);
    host.manager
        .update(ConnectionUpdate {
            settings: original.clone(),
            lyrics_translation_api_key: Some("local".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(import(item.clone()).await, "kept-existing");
    assert_eq!(
        n.keyring.get(&item.provider).unwrap().as_deref(),
        Some("local")
    );
    assert_eq!(host.manager.settings().unwrap(), original);
}

/// A connection added after the devices are linked reaches them without any send call, and a
/// device with connections switched off neither receives nor sends.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_flows_and_the_per_device_switch_turns_it_off() {
    let (desktop, phone, tablet) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Tablet", false).await,
    );
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    desktop.pair_to(&tablet, Tier::Manage);
    join(&desktop, &tablet, all()).await;
    tablet.sync().set_connections_enabled(false).unwrap();
    sync_all(&[&desktop, &phone, &tablet]).await;
    // The connection appears after the links exist.
    desktop.keyring.set("slskd", "slskd-secret-key").unwrap();
    sync_all(&[&desktop, &phone, &tablet]).await;
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("slskd-secret-key")
    );
    assert!(
        tablet.keyring.get("slskd").unwrap().is_none(),
        "switched off: nothing received"
    );
    assert_eq!(tablet.sync().status().unwrap()["connectionsEnabled"], false);
    // Switched back on, it receives (sealed again on the next exchange).
    tablet.sync().set_connections_enabled(true).unwrap();
    sync_all(&[&desktop, &phone, &tablet]).await;
    assert_eq!(
        tablet.keyring.get("slskd").unwrap().as_deref(),
        Some("slskd-secret-key")
    );
    // A receiving device never overwrites what it already has: the status says so.
    phone.keyring.set("lastfm", "phone-own-key").unwrap();
    desktop.keyring.set("lastfm", "desktop-key").unwrap();
    sync_all(&[&desktop, &phone, &tablet]).await;
    assert_eq!(
        phone.keyring.get("lastfm").unwrap().as_deref(),
        Some("phone-own-key")
    );
    let outcomes = phone.sync().status().unwrap()["connections"].to_string();
    assert!(outcomes.contains("kept-existing"), "{outcomes}");
}

/// Saving a connection wakes device sync: another device has it well before the 30 s tick.
#[tokio::test(flavor = "multi_thread")]
async fn saving_a_connection_reaches_the_group_immediately() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    sync_all(&[&desktop, &phone]).await;
    desktop
        .daemon
        .service
        .ctx
        .connections
        .set_credential("slskd", "slskd-saved-key", false)
        .unwrap();
    let started = std::time::Instant::now();
    loop {
        if phone.keyring.get("slskd").unwrap().as_deref() == Some("slskd-saved-key") {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(12),
            "not shared before the 30 s tick"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The whole media-server sign-in travels (address, user and secret), not just the address.
#[tokio::test(flavor = "multi_thread")]
async fn a_media_server_sign_in_travels_whole() {
    let n = node("Phone", false).await;
    let host = Arc::new(FakeSignIns {
        stored: Mutex::new(Vec::new()),
    });
    let builtin = BuiltinConnections {
        store: n.store(),
        manager: n.daemon.service.ctx.connections.clone(),
        sign_ins: Some(host.clone()),
    };
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: "owner-password".into(),
        settings: json!({"endpoint": "http://192.168.1.5:8096", "username": "owner", "secretKind": "password"}),
    };
    assert_eq!(builtin.import(item, "Phone", false).await, "copied");
    let stored = host.stored.lock().unwrap().last().cloned().unwrap();
    assert_eq!(stored.secret, "owner-password");
    assert_eq!(stored.settings["endpoint"], "http://192.168.1.5:8096");
    assert_eq!(stored.settings["username"], "owner");
}

fn peer_field(node: &Node, name: &str, field: &str) -> Value {
    node.sync().status().unwrap()["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .map(|p| p[field].clone())
        .unwrap_or(Value::Null)
}

/// A stop the other side never heard is delivered later, the reason names who stopped, and the
/// side that stopped it resumes by naming it (the other side accepts the call).
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_recorded_on_both_sides_and_the_stopper_resumes_it() {
    let (phone, hub) = (node("Phone", false).await, node("Home server", true).await);
    phone.pair_to(&hub, Tier::Manage);
    join(&phone, &hub, all()).await;
    sync_all(&[&phone, &hub, &phone]).await;
    phone.sync().stop("Home server").await.unwrap();
    assert_eq!(peer_field(&hub, "Phone", "stoppedBy"), json!("them"));
    assert_eq!(peer_field(&phone, "Home server", "stoppedBy"), json!("us"));
    assert_eq!(peer_field(&hub, "Phone", "canLinkAgain"), json!(true));
    phone.sync().sync_now(Some("Home server")).await.unwrap();
    assert_eq!(peer_state(&hub, "Phone"), "active");
    assert_eq!(peer_state(&phone, "Home server"), "active");
    assert!(
        peer_field(&phone, "Home server", "stoppedBy").is_null()
            || peer_state(&phone, "Home server") == "active"
    );
}

/// A removal is final for the removed device (it needs a fresh pairing), is visible as such on
/// the removed side, and resume is refused for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_shows_removed_and_resume_is_refused_until_linked_again() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    sync_all(&[&desktop, &hub, &phone, &hub]).await;
    desktop.sync().remove_device("Phone").await.unwrap();
    sync_all(&[&desktop, &hub, &phone, &hub]).await;
    assert_eq!(peer_state(&hub, "Phone"), "stopped");
    assert_eq!(peer_field(&hub, "Phone", "stoppedBy"), json!("removed"));
    assert_eq!(peer_field(&hub, "Phone", "canResume"), json!(false));
    assert_eq!(peer_field(&hub, "Phone", "canLinkAgain"), json!(true));
    // The phone learns at its next contact and shows why.
    sync_all(&[&phone, &hub]).await;
    assert_eq!(peer_state(&phone, "Home server"), "stopped");
    assert_eq!(
        peer_field(&phone, "Home server", "stoppedBy"),
        json!("removed")
    );
    // Link again: forget the removal, pair afresh.
    hub.sync().forget_removal("Phone").unwrap();
    assert_eq!(peer_field(&hub, "Phone", "canLinkAgain"), json!(true));
}

/// The owner's device name replaces the host default for peers and the party,
/// and an empty name restores the default.
#[tokio::test(flavor = "multi_thread")]
async fn the_device_name_can_be_chosen_and_reset() {
    let n = node("Solo", false).await;
    let svc = DeviceSyncService::new(
        n.store(),
        Arc::new(StoredPeerDirectory::new(n.dir.path(), n.keyring.clone())),
        Arc::new(burrata_daemon::sync_peers::CredentialSecrets(
            n.keyring.clone(),
        )),
        Arc::new(burrata_service::device_sync::connections::NoConnections),
        "host-default",
        false,
    );
    assert_eq!(svc.device_name(), "host-default");
    let view = svc.set_device_name("  Lena's laptop ").unwrap();
    assert_eq!(view["name"], "Lena's laptop");
    assert_eq!(view["custom"], true);
    assert_eq!(svc.device_name_view()["default"], "host-default");
    assert!(svc.set_device_name(&"x".repeat(65)).is_err());
    assert_eq!(svc.set_device_name("").unwrap()["name"], "host-default");
}

/// The group has one Liked Songs playlist: a device that only has its own empty default adopts
/// the group's (and sets its own empty duplicate aside); a device whose own favorites holds
/// tracks keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn the_favorites_playlist_is_one_identity_for_the_group() {
    use burrata_providers::playlist_preferences::load;
    let (desktop, junco) = (node("Desktop", false).await, node("Junco", false).await);
    desktop.pair_to(&junco, Tier::Manage);
    // Each side creates its own default "Liked Songs".
    let theirs = load(&junco.store()).unwrap().favorites_playlist_id;
    let mine = load(&desktop.store()).unwrap().favorites_playlist_id;
    assert_ne!(mine, theirs);
    let track = desktop.track("liked one");
    desktop.store().save_track(&track).unwrap();
    desktop
        .store()
        .add_to_collection(&mine, std::slice::from_ref(&track))
        .unwrap();
    join(&desktop, &junco, all()).await;
    sync_all(&[&desktop, &junco, &desktop, &junco]).await;
    assert_eq!(load(&junco.store()).unwrap().favorites_playlist_id, mine);
    assert_eq!(
        junco
            .store()
            .list_tracks("collection", Some(&mine))
            .unwrap()
            .len(),
        1
    );
    assert!(
        !junco
            .store()
            .list_collections()
            .unwrap()
            .iter()
            .any(|c| c.id == theirs),
        "the empty duplicate is set aside"
    );
}

/// Both devices end with the same playlists and the same occurrences (duplicate tracks, a
/// playlist deleted on one side, edits made on both sides while linked), whatever the order of
/// the exchanges and however often they repeat.
#[tokio::test(flavor = "multi_thread")]
async fn playlist_placements_converge_after_edits_deletes_and_repeated_exchanges() {
    let (desktop, junco) = (node("Desktop", false).await, node("Junco", false).await);
    desktop.pair_to(&junco, Tier::Manage);
    join(&desktop, &junco, all()).await;
    let tracks: Vec<_> = (0..6).map(|n| desktop.track(&format!("pl{n}"))).collect();
    for t in &tracks {
        desktop.store().save_track(t).unwrap();
    }
    let a = desktop.store().create_collection("Mix A").unwrap();
    let b = desktop.store().create_collection("Mix B").unwrap();
    let gone = desktop.store().create_collection("Gone").unwrap();
    // Duplicate occurrences of the same track are real placements.
    let with_dupes: Vec<_> = tracks.iter().chain(tracks[..3].iter()).cloned().collect();
    desktop
        .store()
        .add_to_collection(&a.id, &with_dupes)
        .unwrap();
    desktop
        .store()
        .add_to_collection(&b.id, &tracks[2..])
        .unwrap();
    desktop
        .store()
        .add_to_collection(&gone.id, &tracks[..2])
        .unwrap();
    sync_all(&[&desktop, &junco, &desktop, &junco]).await;
    // Edits on both sides, one deletion, then many exchanges.
    desktop.store().delete_collection(&gone.id).unwrap();
    junco
        .store()
        .add_to_collection(&b.id, &tracks[..2])
        .unwrap();
    desktop
        .store()
        .add_to_collection(&a.id, &tracks[4..])
        .unwrap();
    for _ in 0..3 {
        sync_all(&[&desktop, &junco, &desktop, &junco]).await;
    }
    let shape = |n: &Node| -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = n
            .store()
            .list_collections()
            .unwrap()
            .into_iter()
            .map(|c| {
                let occ = n
                    .store()
                    .list_playlist_occurrences(&c.id)
                    .unwrap()
                    .into_iter()
                    .map(|o| o.listing_id)
                    .collect();
                (c.id, occ)
            })
            .collect();
        out.sort();
        out
    };
    assert_eq!(shape(&desktop), shape(&junco));
    let total: usize = shape(&desktop).iter().map(|(_, o)| o.len()).sum();
    assert_eq!(
        total,
        shape(&junco).iter().map(|(_, o)| o.len()).sum::<usize>()
    );
}

/// Own devices join the sync group in one step once the owner has paired them: no request,
/// accept or code round; the first sync runs and the link is active on both sides.
#[tokio::test(flavor = "multi_thread")]
async fn a_freshly_paired_own_device_joins_the_group_in_one_step() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    desktop
        .store()
        .set_note("artist", "name:one", "One", "from the desktop", None)
        .unwrap();
    let joined = desktop.sync().join_group(&phone.name).await.unwrap();
    assert_eq!(joined["state"], "active", "{joined}");
    assert_eq!(peer_state(&desktop, "Phone"), "active");
    assert_eq!(peer_state(&phone, "Desktop"), "active");
    sync_all(&[&desktop, &phone]).await;
    assert_eq!(
        phone
            .store()
            .get_note("artist", "name:one")
            .unwrap()
            .unwrap()
            .body,
        "from the desktop"
    );
}

/// An old stopped direct link to a device that is now a group member reachable through the hub
/// is not shown as a dead peer.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_direct_link_is_superseded_by_membership_through_the_hub() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Home server", true).await,
    );
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    phone.sync().stop("Desktop").await.unwrap();
    assert_eq!(peer_state(&phone, "Desktop"), "stopped");
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    sync_all(&[&desktop, &hub, &phone, &hub, &desktop]).await;
    assert_eq!(peer_state(&phone, "Desktop"), "via-hub");
    assert!(peer_field(&phone, "Desktop", "viaHubs")
        .as_array()
        .is_some_and(|h| h.iter().any(|n| n == "Home server")));
    assert!(peer_field(&phone, "Desktop", "blockedReason").is_null());
}

/// While an exchange runs the status shows its progress, and the `syncNow` answer is "already
/// syncing" rather than an error; the service call itself waits for the running one.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_sync_request_during_a_running_sync_is_not_an_error() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    for n in 0..1500 {
        desktop
            .store()
            .set_note("artist", &format!("name:bulk{n}"), "B", "x", None)
            .unwrap();
    }
    let service = desktop.sync();
    // One running turn and one queued turn must still admit a third caller.
    let (a, b, c) = tokio::join!(
        service.sync_now(Some("Phone")),
        service.sync_now(Some("Phone")),
        service.sync_now(Some("Phone"))
    );
    for report in [a.unwrap(), b.unwrap(), c.unwrap()] {
        assert_eq!(report["peers"][0]["ok"], true, "{report}");
    }
    assert!(service.already_syncing(Some("Phone")).is_empty());
    let status = service.status().unwrap();
    assert!(status["peers"][0].get("syncing").is_some());
}

/// A member that already holds the group's favorites record (it joined before the identity was
/// synced) adopts it at its next exchange, without a new record arriving.
#[tokio::test(flavor = "multi_thread")]
async fn an_existing_member_adopts_the_groups_favorites_at_its_next_exchange() {
    use burrata_providers::playlist_preferences::load;
    let (desktop, junco) = (node("Desktop", false).await, node("Junco", false).await);
    desktop.pair_to(&junco, Tier::Manage);
    let mine = load(&desktop.store()).unwrap().favorites_playlist_id;
    let track = desktop.track("liked two");
    desktop.store().save_track(&track).unwrap();
    desktop
        .store()
        .add_to_collection(&mine, std::slice::from_ref(&track))
        .unwrap();
    join(&desktop, &junco, all()).await;
    sync_all(&[&desktop, &junco, &desktop, &junco]).await;
    assert_eq!(load(&junco.store()).unwrap().favorites_playlist_id, mine);
    // Junco as an older build left it: pointing at its own empty Liked Songs.
    let stale = junco.store().create_collection("Liked Songs").unwrap().id;
    let mut prefs = junco
        .store()
        .get_json_preference("playlistPreferences.v1")
        .unwrap()
        .unwrap();
    prefs["favoritesPlaylistId"] = serde_json::json!(stale);
    junco
        .store()
        .set_json_preference("playlistPreferences.v1", &prefs)
        .unwrap();
    junco.sync().sync_now(None).await.unwrap();
    assert_eq!(load(&junco.store()).unwrap().favorites_playlist_id, mine);
}

fn set_peer_connections(host: &Node, peer_name: &str, enabled: bool) {
    set_peer_sync_permissions(host, peer_name, true, enabled);
}

fn set_peer_sync_permissions(host: &Node, peer_name: &str, library: bool, connections: bool) {
    let token = host
        .daemon
        .devices
        .list()
        .unwrap()
        .into_iter()
        .find(|t| t.name == peer_name)
        .unwrap();
    let mut permissions = token.permissions;
    permissions.sync_library = library;
    permissions.sync_connections = connections;
    host.daemon
        .devices
        .set_permissions(&token.id, permissions)
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_jellyfin_sign_in_waits_for_connection_permission() {
    use axum::{
        http::HeaderMap,
        routing::{get, post},
        Json, Router,
    };
    use std::collections::HashSet;

    const USER: &str = "fixture-user";
    const PASSWORD: &str = "fake-fixture-jellyfin-password";
    let signed_in_devices = Arc::new(Mutex::new(HashSet::new()));
    let sign_ins = signed_in_devices.clone();
    let mock = Router::new()
        .route(
            "/Users/AuthenticateByName",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let sign_ins = sign_ins.clone();
                async move {
                    assert_eq!(body, json!({"Username": USER, "Pw": PASSWORD}));
                    let authorization = headers["authorization"].to_str().unwrap();
                    let device = authorization
                        .split_once("DeviceId=\"")
                        .unwrap()
                        .1
                        .split('"')
                        .next()
                        .unwrap();
                    assert!(!device.is_empty());
                    sign_ins.lock().unwrap().insert(device.to_owned());
                    Json(json!({
                        "User": {"Id": "11111111111111111111111111111111"},
                        "ServerId": "22222222222222222222222222222222",
                        "AccessToken": "fake-fixture-jellyfin-access-token"
                    }))
                }
            }),
        )
        .route(
            "/Items",
            get(|| async { Json(json!({"Items":[],"TotalRecordCount":0})) }),
        );
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", upstream.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });

    let (sender, receiver) = (node("Sender", false).await, node("Receiver", false).await);
    receiver.pair_to(&sender, Tier::Manage);
    join(&receiver, &sender, all()).await;
    assert_eq!(sender.store().sync_peers().unwrap().len(), 1);
    assert_eq!(receiver.store().sync_peers().unwrap().len(), 1);
    set_peer_connections(&sender, "Receiver", false);

    let jellyfin = |device: &Node| {
        burrata_service::media_server::media_server_service(
            &device.daemon.service.ctx.acquisition,
            "jellyfin",
        )
        .unwrap()
    };
    let sender_jellyfin = jellyfin(&sender);
    let receiver_jellyfin = jellyfin(&receiver);
    sender_jellyfin
        .connect(&endpoint, USER, PASSWORD.into())
        .await
        .unwrap();
    assert!(sender_jellyfin.sync_has());
    assert!(sender_jellyfin.sync_export().unwrap().is_password());

    async fn exchange_direct(sender: &Node, receiver: &Node) {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            // The responder's post-exchange work seals newly allowed sign-ins.
            sender.sync().sync_now(None).await.unwrap();
            let result = receiver.sync().sync_now(Some("Sender")).await.unwrap();
            let peers = result["peers"].as_array().unwrap();
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0]["ok"], true, "direct exchange did not succeed");
        })
        .await
        .expect("direct exchange timed out");
    }

    for (device, key) in [
        (&sender, "name:sender-note"),
        (&receiver, "name:receiver-note"),
    ] {
        device
            .store()
            .set_note("artist", key, "Fixture", "library sync while denied", None)
            .unwrap();
    }
    exchange_direct(&sender, &receiver).await;
    assert!(receiver
        .store()
        .get_note("artist", "name:sender-note")
        .unwrap()
        .is_some());
    assert!(sender
        .store()
        .get_note("artist", "name:receiver-note")
        .unwrap()
        .is_some());
    assert!(!receiver_jellyfin.sync_has());
    assert_eq!(signed_in_devices.lock().unwrap().len(), 1);

    set_peer_connections(&sender, "Receiver", true);
    // The sender has made no new sign-in or credential write since denial.
    exchange_direct(&sender, &receiver).await;
    let received = receiver_jellyfin
        .sync_export()
        .expect("Jellyfin sign-in arrived after the grant");
    assert!(received.is_password());
    assert!(
        received.secret == PASSWORD,
        "recipient did not store the test sign-in"
    );
    assert_eq!(received.settings["endpoint"], endpoint);
    assert_eq!(received.settings["username"], USER);
    assert_eq!(signed_in_devices.lock().unwrap().len(), 2);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_connections_switch_preserves_library_and_resumes_both_directions() {
    let (desktop, phone, tablet) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Tablet", false).await,
    );
    phone.pair_to(&desktop, Tier::Manage);
    tablet.pair_to(&desktop, Tier::Manage);
    join(&phone, &desktop, all()).await;
    join(&tablet, &desktop, all()).await;
    set_peer_connections(&desktop, "Phone", false);
    desktop.keyring.set("slskd", "fixture-desktop-key").unwrap();
    phone.keyring.set("lastfm", "fixture-phone-key").unwrap();
    sync_all(&[&phone, &tablet, &desktop]).await;
    desktop
        .store()
        .set_note(
            "artist",
            "name:permission",
            "Permission",
            "library still flows",
            None,
        )
        .unwrap();
    phone
        .store()
        .set_note("artist", "name:phone", "Phone", "phone library flows", None)
        .unwrap();
    sync_all(&[&phone, &tablet, &desktop]).await;
    assert!(phone.keyring.get("slskd").unwrap().is_none());
    assert!(desktop.keyring.get("lastfm").unwrap().is_none());
    assert_eq!(
        tablet.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-desktop-key")
    );
    assert!(phone
        .store()
        .get_note("artist", "name:permission")
        .unwrap()
        .is_some());
    assert!(desktop
        .store()
        .get_note("artist", "name:phone")
        .unwrap()
        .is_some());
    // No connection is edited again: restoration must replay what the library cursor passed.
    set_peer_connections(&desktop, "Phone", true);
    sync_all(&[&phone, &tablet, &desktop]).await;
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-desktop-key")
    );
    assert_eq!(
        desktop.keyring.get("lastfm").unwrap().as_deref(),
        Some("fixture-phone-key")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hub_connection_permission_withholds_envelopes_and_replays_after_library_progress() {
    let (desktop, phone, hub) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Hub", true).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    phone.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    join(&phone, &hub, all()).await;
    sync_all(&[&desktop, &phone, &hub]).await;
    // Hub membership alone does not authorize sealing or opening connections.
    desktop.sync().approve_device("Phone").await.unwrap();
    phone.sync().approve_device("Desktop").await.unwrap();
    let phone_id = phone.sync().device_id().unwrap();
    let envelope = format!("slskd/{phone_id}");
    let sealed_before = receipt(&phone, &hub, "sealed_secret", &desktop);
    let notes_before = receipt(&phone, &hub, "note", &desktop);
    set_peer_connections(&hub, "Phone", false);
    desktop
        .keyring
        .set("slskd", "fixture-hub-relay-key")
        .unwrap();
    sync_all(&[&desktop, &phone, &hub]).await;
    let envelope_clock = hub
        .store()
        .sync_record("sealed_secret", &envelope)
        .unwrap()
        .expect("the hub received the relay envelope")
        .0;
    desktop
        .store()
        .set_note(
            "artist",
            "name:hub-permission",
            "Hub",
            "newer than the envelope",
            None,
        )
        .unwrap();
    sync_all(&[&desktop, &phone, &hub]).await;
    assert!(phone.keyring.get("slskd").unwrap().is_none());
    assert!(hub.keyring.get("slskd").unwrap().is_none());
    assert!(phone
        .store()
        .get_note("artist", "name:hub-permission")
        .unwrap()
        .is_some());
    assert!(!sealed_for(&phone, "slskd", &phone_id));
    assert!(
        phone
            .store()
            .sync_record("note", "artist|name:hub-permission")
            .unwrap()
            .unwrap()
            .0
            > envelope_clock
    );
    assert!(receipt(&phone, &hub, "note", &desktop) > notes_before);
    assert_eq!(
        receipt(&phone, &hub, "sealed_secret", &desktop),
        sealed_before
    );
    set_peer_connections(&hub, "Phone", true);
    // Only the recipient exchanges, so the fixture exercises relay replay.
    sync_all(&[&phone]).await;
    assert!(receipt(&phone, &hub, "sealed_secret", &desktop) > sealed_before);
    assert_eq!(
        phone
            .store()
            .sync_record("sealed_secret", &envelope)
            .unwrap()
            .unwrap()
            .0,
        envelope_clock
    );
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-hub-relay-key")
    );
    assert!(hub.keyring.get("slskd").unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_only_token_can_pair_and_exchange_without_unrelated_access() {
    use burrata_daemon::device_access::DevicePermissions;

    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    let (directory_id, token) = phone.pair_to_with_token(&desktop, Tier::Manage);
    let device = desktop.daemon.devices.authenticate(&token).unwrap();
    let restricted = desktop
        .daemon
        .devices
        .set_permissions(
            &device.id,
            DevicePermissions {
                sync_connections: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(restricted.tier, Tier::Read);
    assert!(restricted.sync_allowed);

    assert!(phone
        .sync()
        .start(&directory_id, cats(all()), false)
        .await
        .is_err());
    assert_eq!(desktop.sync().status().unwrap()["incoming"], json!([]));

    desktop
        .store()
        .set_note("artist", "name:desktop", "Desktop", "private", None)
        .unwrap();
    desktop
        .keyring
        .set("slskd", "fixture-connection-key")
        .unwrap();
    let joined = join_with_status(&phone, &desktop, json!(["connections"])).await;
    assert_eq!(joined["categories"], json!(["connections"]));
    // Confirmation pins the phone's keys. Its signed receive advertisement
    // is published after an exchange and carried by the next exchange.
    let phone_id = phone.sync().device_id().unwrap();
    let exchange = async || {
        let result = phone.sync().sync_now(Some(&desktop.name)).await.unwrap();
        assert_eq!(result["peers"][0]["ok"], true, "restricted exchange failed");
    };
    exchange().await;
    exchange().await;
    let (_, announcement) = desktop
        .store()
        .sync_record(burrata_store::storage::device_sync::KIND_DEVICE, &phone_id)
        .unwrap()
        .expect("the responder received the phone's signed device announcement");
    assert_eq!(announcement["receivesConnections"], true);

    // The fixture writes the keyring directly. Seal it on the responder, then
    // let the restricted initiator pull it over the same authenticated link.
    desktop.sync().reseal(false).await.unwrap();
    assert!(sealed_for(&desktop, "slskd", &phone_id));
    exchange().await;
    assert!(sealed_for(&phone, "slskd", &phone_id));
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-connection-key")
    );
    assert!(phone
        .store()
        .get_note("artist", "name:desktop")
        .unwrap()
        .is_none());

    let client = remote_client(&desktop, &token);
    assert!(client
        .call_tool("get_device_sync_status", json!({}))
        .await
        .is_err());
    assert!(client
        .call_tool("device_sync_peer", json!({"op":"hubs", "have":[]}))
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embedded_desktop_resends_only_while_the_phone_token_allows_connections() {
    use burrata_daemon::{
        device_access::DevicePermissions,
        embedded::{start_embedded, EmbeddedConfig},
        sync_peers::CredentialSecrets,
    };

    let (source, phone) = (
        node("Source services", false).await,
        node("Phone", false).await,
    );
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        burrata_engine::storage_open::open_store(&dir.path().join("desktop.sqlite")).unwrap(),
    );
    let keys = Arc::new(MemoryKeyring::default());
    let mut ctx = source.daemon.service.ctx.clone();
    let desktop = DeviceSyncService::new(
        store.clone(),
        Arc::new(StoredPeerDirectory::new(dir.path(), keys.clone())),
        Arc::new(CredentialSecrets(keys)),
        Arc::new(BuiltinConnections {
            store: store.clone(),
            manager: ctx.connections.clone(),
            sign_ins: None,
        }),
        "Desktop",
        false,
    );
    ctx.store = store.clone();
    ctx.device_sync = Some(desktop.clone());
    let mut config = EmbeddedConfig::new(dir.path().to_owned(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.chain.disable_tailscale = true;
    config.remote_manage = true;
    let host = start_embedded(ctx.clone(), source.daemon.bus.clone(), config)
        .await
        .unwrap();
    let (device, token) = host.devices().create("Phone", Tier::Manage).unwrap();
    host.devices()
        .set_permissions(
            &device.id,
            DevicePermissions {
                sync_connections: true,
                ..Default::default()
            },
        )
        .unwrap();
    let peer = StoredPeerDirectory::new(phone.dir.path(), phone.keyring.clone())
        .add(
            "Desktop",
            &format!("https://127.0.0.1:{}", host.addr().port()),
            Some(host.fingerprint()),
            &token,
        )
        .unwrap();
    use burrata_store::storage::device_sync::KIND_NOTE;
    store
        .set_note("artist", "name:desktop", "Desktop", "private", None)
        .unwrap();
    let client = phone.sync();
    client
        .start(&peer, vec!["connections".into()], false)
        .await
        .unwrap();
    desktop.accept(None, true, None).unwrap();
    let status = desktop.status().unwrap();
    let code = status["incoming"][0]["code"].as_str().unwrap();
    client.confirm(&peer, code).await.unwrap();
    let desktop_id = desktop.device_id().unwrap();
    let exchange = async || {
        let result = client.sync_now(Some(&desktop_id)).await.unwrap();
        assert_eq!(result["peers"][0]["ok"], true);
    };
    exchange().await;
    exchange().await;

    source.keyring.set("slskd", "fixture-desktop-key").unwrap();
    let resend = async || {
        burrata_service::handlers::call(
            &ctx,
            "start_device_sync",
            json!({"action":"sendConnections","peer":client.device_id().unwrap(),"providers":["slskd"]}),
        )
        .await
        .unwrap()["sealedFor"]
            .clone()
    };
    assert_eq!(resend().await, 1);
    exchange().await;
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-desktop-key")
    );
    assert!(store.sync_records_of_kind(KIND_NOTE).unwrap().is_empty());
    store.sync_collect().unwrap();
    assert_eq!(store.sync_records_of_kind(KIND_NOTE).unwrap().len(), 1);

    host.devices()
        .set_permissions(&device.id, DevicePermissions::default())
        .unwrap();
    assert_eq!(resend().await, 0);
    host.stop().await;
    assert_eq!(resend().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_library_switch_preserves_connections_and_resumes_both_directions() {
    let (desktop, phone, tablet) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Tablet", false).await,
    );
    phone.pair_to(&desktop, Tier::Manage);
    tablet.pair_to(&desktop, Tier::Manage);
    // Settings are agreed on the tablet link only.
    join(&phone, &desktop, json!(["library", "connections"])).await;
    join(&tablet, &desktop, all()).await;
    desktop
        .store()
        .set_note("artist", "name:deleted", "Deleted", "original", None)
        .unwrap();
    sync_all(&[&phone, &tablet]).await;
    assert!(phone
        .store()
        .get_note("artist", "name:deleted")
        .unwrap()
        .is_some());

    set_peer_sync_permissions(&desktop, "Phone", false, true);
    desktop
        .store()
        .delete_note("artist", "name:deleted")
        .unwrap();
    for (node, key) in [(&desktop, "name:desktop"), (&phone, "name:phone")] {
        node.store()
            .set_note("artist", key, "Private", key, None)
            .unwrap();
        node.store().sync_collect().unwrap();
    }
    let mut settings = desktop.store().settings().unwrap();
    let original = phone.store().settings().unwrap().auto_preview;
    settings.auto_preview = !original;
    desktop.store().save_settings(&settings).unwrap();
    desktop.keyring.set("slskd", "fixture-desktop-key").unwrap();
    phone.keyring.set("lastfm", "fixture-phone-key").unwrap();
    sync_all(&[&phone, &tablet]).await;

    assert!(phone
        .store()
        .get_note("artist", "name:desktop")
        .unwrap()
        .is_none());
    assert!(desktop
        .store()
        .get_note("artist", "name:phone")
        .unwrap()
        .is_none());
    assert!(phone
        .store()
        .get_note("artist", "name:deleted")
        .unwrap()
        .is_some());
    assert!(tablet
        .store()
        .get_note("artist", "name:desktop")
        .unwrap()
        .is_some());
    assert_eq!(tablet.store().settings().unwrap().auto_preview, !original);
    assert_eq!(
        phone.keyring.get("slskd").unwrap().as_deref(),
        Some("fixture-desktop-key")
    );
    assert_eq!(
        desktop.keyring.get("lastfm").unwrap().as_deref(),
        Some("fixture-phone-key")
    );

    set_peer_sync_permissions(&desktop, "Phone", true, true);
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], true, "{report}");
    assert!(phone
        .store()
        .get_note("artist", "name:desktop")
        .unwrap()
        .is_some());
    assert!(desktop
        .store()
        .get_note("artist", "name:phone")
        .unwrap()
        .is_some());
    assert!(phone
        .store()
        .get_note("artist", "name:deleted")
        .unwrap()
        .is_none());
    assert_eq!(phone.store().settings().unwrap().auto_preview, original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_peer_cannot_send_or_receive_withheld_library_and_can_upgrade_in_place() {
    // Only the initiator can dial this link. Give it no scheduler, including
    // while the switch is back on for the second and third legacy calls.
    let desktop = node("Desktop", false).await;
    let (directory, open) = manual_initiator();
    let (phone, sync) = open();
    let (_, token) = desktop
        .daemon
        .devices
        .create("Phone", Tier::Manage)
        .unwrap();
    desktop.add_to(&directory, &token);
    join_service(&sync, &desktop, all()).await;
    set_peer_sync_permissions(&desktop, "Phone", false, true);
    desktop
        .store()
        .set_note("artist", "name:desktop", "Desktop", "private", None)
        .unwrap();
    phone
        .set_note("artist", "name:phone", "Phone", "private", None)
        .unwrap();
    phone.sync_collect().unwrap();
    let phone_id = sync.device_id().unwrap();
    let client = remote_client(&desktop, &token);
    let (ops, _) = phone
        .sync_ops_for(&Default::default(), &cats(all()), 10)
        .unwrap();
    assert!(ops
        .iter()
        .any(|op| op.kind == "note" && op.origin == phone_id));
    let exchange = json!({"op":"exchange","from":phone_id,"vv":{},"ops":ops});
    let desktop_id = desktop.sync().device_id().unwrap();
    let received = || stream_receipt(&desktop.store(), &phone_id, "note", &phone_id);
    let returned = || stream_receipt(&phone, &desktop_id, "note", &desktop_id);
    let before = received();
    let back = returned();
    assert_eq!((before, back), (0, 0));
    for (enabled, op) in [
        (false, "exchange"),
        (true, "exchange"),
        (true, "exchange_v3"),
    ] {
        let mut exchange = exchange.clone();
        exchange["op"] = json!(op);
        set_peer_sync_permissions(&desktop, "Phone", enabled, true);
        let error = client
            .call_tool("device_sync_peer", exchange)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("incompatible sync version"));
        assert_eq!(received(), before);
        assert_eq!(returned(), back);
        assert!(phone.get_note("artist", "name:desktop").unwrap().is_none());
        assert!(desktop
            .store()
            .get_note("artist", "name:phone")
            .unwrap()
            .is_none());
    }

    sync.sync_now(None).await.unwrap();
    assert!(received() > before);
    assert!(returned() > back);
    assert!(phone.get_note("artist", "name:desktop").unwrap().is_some());
    assert!(desktop
        .store()
        .get_note("artist", "name:phone")
        .unwrap()
        .is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawing_library_during_hub_apply_rolls_back_the_page_and_receipt() {
    let hub = node("Hub", true).await;
    let (directory, open) = manual_initiator();
    let (store, sync) = open();
    let (info, token) = hub.daemon.devices.create("Phone", Tier::Manage).unwrap();
    hub.add_to(&directory, &token);
    join_service(&sync, &hub, all()).await;
    let id = sync.device_id().unwrap();
    store
        .set_note("artist", "name:phone", "Phone", "private", None)
        .unwrap();
    store.sync_collect().unwrap();
    let (mut ops, more) = store
        .sync_ops_for(&Default::default(), &cats(all()), 100)
        .unwrap();
    assert!(!more);
    ops.retain(|op| op.kind == "note" || (op.kind == "device" && op.key == id));
    assert_eq!(ops.len(), 2);
    // The hub has a note from another origin to relay on this same link.
    // No scheduler can race the explicit sync after the pairing wait expires.
    let (writers, open_writer) = manual_initiator();
    let (writer_store, writer) = open_writer();
    let (_, writer_token) = hub.daemon.devices.create("Writer", Tier::Manage).unwrap();
    hub.add_to(&writers, &writer_token);
    writer.set_device_name("Writer").unwrap();
    writer_store
        .set_note("artist", "name:writer", "Writer", "private", None)
        .unwrap();
    writer.set_first_sync_wait(std::time::Duration::ZERO);
    join_service(&writer, &hub, json!(["library"])).await;
    writer.sync_now(None).await.unwrap();
    assert!(hub
        .store()
        .get_note("artist", "name:writer")
        .unwrap()
        .is_some());
    // Device verification runs inside the same merge transaction as the note.
    // Withdraw after the page was authorized, before either receipt commits.
    let devices = hub.daemon.devices.clone();
    let phone_id = id.clone();
    hub.store().set_sync_verifier(Arc::new(move |_, key, _| {
        if key != phone_id.as_str() {
            return true;
        }
        let mut permissions = info.permissions.clone();
        permissions.sync_library = false;
        devices.set_permissions(&info.id, permissions).unwrap();
        true
    }));
    let client = remote_client(&hub, &token);
    let mut page = json!({"op":"exchange_v4","protocol":4,"from":id,"continue":false,"more":true,
        "vv":{"@library-enabled":"~1","@connections-enabled":"~1"},"ops":ops});
    let before = stream_receipt(&hub.store(), &id, "note", &id);
    let error = client
        .call_tool("device_sync_peer", page.clone())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Sync permissions changed"),
        "{error}"
    );
    assert_eq!(stream_receipt(&hub.store(), &id, "note", &id), before);
    assert!(hub
        .store()
        .sync_record("note", "artist|name:phone")
        .unwrap()
        .is_none());
    // Stale advertised rights on a continuation cannot upload or pull a relayed note.
    page["continue"] = json!(true);
    let reply = client.call_tool("device_sync_peer", page).await.unwrap();
    assert_eq!(reply["vv"]["@library-enabled"], "~0");
    assert!(reply["ops"]
        .as_array()
        .unwrap()
        .iter()
        .all(|op| op["kind"] != "note"));
    assert_eq!(stream_receipt(&hub.store(), &id, "note", &id), before);
    assert!(hub
        .store()
        .get_note("artist", "name:phone")
        .unwrap()
        .is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn library_withdrawal_discards_a_beat_reply_in_flight() {
    use burrata_daemon::sync_peers::OwnerMinter;
    use burrata_store::storage::beat_corrections::BeatCorrection;
    within(40, async {
        let hub = node("Hub", true).await;
        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let (_, token) = hub.daemon.devices.create("Phone", Tier::Manage).unwrap();
        let mut proxy = relay_version(&hub, &token, false, "beats").await;
        directory
            .add(&hub.name, &proxy.address, None, &token)
            .unwrap();
        join_service(&sync, &hub, json!(["library"])).await;
        // Give the initiator its own switch, independent of the dialing token.
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(burrata_daemon::tokens::TokenStore::open(dir.path()).unwrap());
        let (local, _) = tokens.create("Hub", Tier::Manage).unwrap();
        sync.set_token_minter(Arc::new(OwnerMinter(tokens.clone())));
        let id = hub.sync().device_id().unwrap();
        store
            .sync_set_meta(&format!("link:{id}"), &local.id)
            .unwrap();
        let tap = Some(BeatCorrection {
            reference_ms: 900.,
            period_ms: 468.75,
        });
        hub.store().set_beat_correction("song", tap).unwrap();
        hub.store().share_beat_correction("song").unwrap();
        let before = store.beat_sync_position(&id).unwrap();
        proxy.hold.send_replace(true);
        let run = tokio::spawn({
            let sync = sync.clone();
            async move { sync.sync_now(None).await }
        });
        proxy.holding.wait_for(|n| *n > 0).await.unwrap();
        let mut off = local.permissions.clone();
        off.sync_library = false;
        tokens.set_permissions(&local.id, off).unwrap();
        proxy.hold.send_replace(false);
        run.await.unwrap().unwrap();
        assert_eq!(store.beat_sync_position(&id).unwrap(), before);
        assert_eq!(store.beat_correction("song").unwrap(), None);
        tokens
            .set_permissions(&local.id, local.permissions)
            .unwrap();
        sync.sync_now(None).await.unwrap();
        assert_eq!(store.beat_correction("song").unwrap(), tap);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rr6_recreated_note_and_edited_overflow_reach_late_peer() {
    let desktop = node("Desktop", false).await;
    let hub = node("Hub", true).await;
    let phone = node("Phone", false).await;
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    let store = desktop.store();
    let save = |text: &str| store.set_note("artist", "name:x", "X", text, None).unwrap();
    save("old");
    sync_all(&[&desktop]).await;
    store.delete_note("artist", "name:x").unwrap();
    sync_all(&[&desktop]).await;
    save("recreated");
    assert!(store.sync_restore("note", "artist|name:x").is_err());
    sync_all(&[&desktop]).await;
    assert_eq!(
        hub.store()
            .get_note("artist", "name:x")
            .unwrap()
            .unwrap()
            .body,
        "recreated"
    );
    save(&"a".repeat(8000));
    hub.store()
        .set_note("artist", "name:x", "X", &"b".repeat(8000), None)
        .unwrap();
    sync_all(&[&desktop]).await;
    save("edited");
    sync_all(&[&desktop]).await;
    phone.pair_to(&hub, Tier::Manage);
    join(&phone, &hub, all()).await;
    sync_all(&[&phone]).await;
    let note = phone.store().get_note("artist", "name:x").unwrap().unwrap();
    assert_eq!(note.body, "edited");
    assert_eq!(note.conflict_count, 2);
    for (i, ch) in [(0, "a"), (1, "b")] {
        assert_eq!(
            phone.store().conflict_version("note", &note.id, i).unwrap(),
            Some(ch.repeat(8000))
        );
    }
}

/// A port nothing listens on: the address a paired device left behind.
fn vacated_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("https://{}", listener.local_addr().unwrap())
}

/// Answers locate probes for `certificate`, saying it listens where `at` does.
fn announcer(certificate: &Node, at: &Node) -> burrata_remote::discover::Responder {
    let fingerprint =
        burrata_remote::Fingerprint::parse(certificate.daemon.tls_fingerprint.as_deref().unwrap())
            .unwrap();
    let port = at.daemon.network_addr.unwrap().port();
    burrata_remote::discover::Responder::spawn("127.0.0.1:0".parse().unwrap(), move || {
        Some(burrata_remote::discover::Offer {
            codes: vec![],
            port,
            fingerprint,
        })
    })
    .unwrap()
}

/// A linked pair whose initiator now holds a stale address for the other device.
async fn moved() -> (Node, Node, String, String) {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    let dir = desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    let stale = vacated_address();
    StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone())
        .set_address(&dir, &stale)
        .unwrap();
    (desktop, phone, dir, stale)
}

fn saved_address(node: &Node, dir: &str) -> String {
    StoredPeerDirectory::new(node.dir.path(), node.keyring.clone())
        .connection(dir)
        .unwrap()
        .address
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_that_changed_address_is_found_again() {
    let (desktop, phone, dir, _) = moved().await;
    let found = announcer(&phone, &phone);
    desktop
        .sync()
        .set_discovery_targets(vec![found.local_addr()]);
    let report = desktop.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], true, "{report}");
    assert_eq!(
        saved_address(&desktop, &dir),
        format!(
            "https://127.0.0.1:{}",
            phone.daemon.network_addr.unwrap().port()
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_at_the_found_address_is_never_used() {
    let (desktop, phone, dir, stale) = moved().await;
    let stranger = node("Stranger", false).await;
    // Someone who has seen the phone's certificate points the search at their own server.
    let impostor = announcer(&phone, &stranger);
    desktop
        .sync()
        .set_discovery_targets(vec![impostor.local_addr()]);
    let report = desktop.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], false, "{report}");
    assert_eq!(saved_address(&desktop, &dir), stale);

    // The old address now belongs to someone else: the pin fails there and the search
    // still finds the phone.
    StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone())
        .set_address(
            &dir,
            &format!(
                "https://127.0.0.1:{}",
                stranger.daemon.network_addr.unwrap().port()
            ),
        )
        .unwrap();
    let found = announcer(&phone, &phone);
    desktop
        .sync()
        .set_discovery_targets(vec![found.local_addr()]);
    let report = desktop.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], true, "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_that_finds_nothing_keeps_the_address_and_backs_off() {
    let (desktop, _phone, dir, stale) = moved().await;
    // Pairing can leave an automatic exchange queued. A manual search
    // bypasses its backoff, so count only the search started below.
    let sync = desktop.sync();
    desktop.daemon.shutdown().await;
    let directory = StoredPeerDirectory::new(desktop.dir.path(), desktop.keyring.clone());
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    silent.set_nonblocking(true).unwrap();
    sync.set_discovery_targets(vec![silent.local_addr().unwrap()]);
    let report = sync.sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], false, "{report}");
    assert_eq!(directory.connection(&dir).unwrap().address, stale);
    let mut buffer = [0u8; 128];
    let mut probes = 0;
    while silent.recv(&mut buffer).is_ok() {
        probes += 1;
    }
    assert_eq!(probes, 2, "one probe and one repeat");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tailscale_only_link_never_searches_the_local_network() {
    let (desktop, phone, dir, stale) = moved().await;
    desktop
        .store()
        .sync_set_meta(&format!("sync-network:{dir}"), "\"tailscale\"")
        .unwrap();
    let watch = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    watch.set_nonblocking(true).unwrap();
    desktop
        .sync()
        .set_discovery_targets(vec![watch.local_addr().unwrap()]);
    let report = desktop.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], false, "{report}");
    assert_eq!(saved_address(&desktop, &dir), stale);
    assert!(watch.recv(&mut [0u8; 128]).is_err());
    drop(phone);
}

/// The device lost its sync key (a cleared key store) but kept its database, so it
/// comes back under the same id with other keys.
fn lose_sync_key(node: &Node) {
    node.keyring
        .set(
            "device-sync:device-sync-key",
            &burrata_service::device_sync::seal::SyncKeys::generate()
                .unwrap()
                .secret_hex(),
        )
        .unwrap();
}

fn meta(node: &Node, key: &str) -> Option<String> {
    node.store().sync_meta(key).unwrap()
}

/// Audit 4: pairing alone never replaces the keys pinned for a known device.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_pairing_does_not_replace_a_pinned_identity() {
    let (server, phone) = (node("Home server", true).await, node("Phone", false).await);
    let (dir, token) = phone.pair_to_with_token(&server, Tier::Manage);
    phone.sync().join_group(&server.name).await.unwrap();
    let id = phone.sync().device_id().unwrap();
    let pinned = meta(&server, &format!("member:{id}")).unwrap();
    // Leave an exchange on the old connection waiting for a reply as the
    // replacement is confirmed. It must end without using the revoked token again.
    let mut old = relay(&server, &token).await;
    dial_through(&phone, &dir, &old.address);
    old.hold.send_replace(true);
    let sync = phone.sync();
    let exchange = tokio::spawn(async move { sync.sync_now(None).await.unwrap() });
    within(30, old.holding.wait_for(|n| *n > 0)).await.unwrap();
    lose_sync_key(&phone);
    let (again, _) = phone.pair_as("Phone (2)", &server, Tier::Manage);
    let joined = phone.sync().join_group(&again).await.unwrap();
    assert_ne!(joined["state"], "active", "{joined}");
    assert_eq!(meta(&server, &format!("member:{id}")).unwrap(), pinned);
    assert_eq!(joined["state"], "awaiting-code");

    // The server's owner sees why and has to say so; a plain accept is refused.
    let request = server.sync().status().unwrap()["incoming"][0].clone();
    assert_eq!(request["identityChanged"], true, "{request}");
    let refused = server.sync().accept(None, true, None).unwrap_err();
    assert!(
        refused.message.contains("different identity"),
        "{}",
        refused.message
    );
    assert!(server.sync().status().unwrap()["incoming"][0]["code"].is_null());
    assert_eq!(meta(&server, &format!("member:{id}")).unwrap(), pinned);

    // Replacing drops what the old identity had, and the devices sync again.
    let old_token = meta(&server, &format!("link:{id}")).unwrap();
    let grant = format!("hubgrant:{id}");
    server
        .store()
        .sync_set_meta(&grant, "[\"spotify\"]")
        .unwrap();
    server.sync().accept_with(None, true, None, true).unwrap();
    let code = server.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    within(60, phone.sync().confirm(&again, &code))
        .await
        .unwrap();
    within(10, exchange).await.unwrap();
    old.hold.send_replace(false);
    let keys = keys_of(&phone);
    let now = meta(&server, &format!("member:{id}")).unwrap();
    assert!(now.starts_with(&format!(
        "{}|{}|0|",
        keys.public_hex(),
        keys.sign_public_hex()
    )));
    assert!(meta(&server, &grant).is_none());
    assert_ne!(meta(&server, &format!("link:{id}")).unwrap(), old_token);
    assert!(!server
        .daemon
        .devices
        .list()
        .unwrap()
        .iter()
        .any(|token| token.id == old_token));
    phone
        .store()
        .set_note("artist", "name:after", "After", "still syncs", None)
        .unwrap();
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], true, "{report}");
    assert_eq!(report["peers"][0]["complete"], true, "{report}");
    assert!(server
        .store()
        .get_note("artist", "name:after")
        .unwrap()
        .is_some());
    // The earlier pairing with the same server is not kept beside the new one.
    assert_eq!(phone.sync().linked_devices().len(), 1);
}

/// Audit 4, asking side: the server's keys changed.
#[tokio::test(flavor = "multi_thread")]
async fn the_asking_device_confirms_a_changed_server_identity() {
    let (server, phone) = (node("Home server", true).await, node("Phone", false).await);
    phone.pair_to(&server, Tier::Manage);
    phone.sync().join_group(&server.name).await.unwrap();
    let id = server.sync().device_id().unwrap();
    let pinned = meta(&phone, &format!("member:{id}")).unwrap();
    lose_sync_key(&server);
    let (again, _) = phone.pair_as("Phone (2)", &server, Tier::Manage);
    let joined = phone.sync().join_group(&again).await.unwrap();
    assert_eq!(joined["state"], "awaiting-code", "{joined}");
    assert_eq!(joined["identityChanged"], true);
    server.sync().accept(None, true, None).unwrap();
    let code = server.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let refused = phone.sync().confirm(&again, &code).await.unwrap_err();
    assert!(refused.message.contains("different identity"));
    assert_eq!(meta(&phone, &format!("member:{id}")).unwrap(), pinned);
    phone
        .sync()
        .confirm_with(&again, &code, true)
        .await
        .unwrap();
    assert_ne!(meta(&phone, &format!("member:{id}")).unwrap(), pinned);
    assert_eq!(peer_state(&phone, "Home server"), "active");
}

/// A reinstalled device has a new id: it joins in one step, as before, and the entry
/// of the old installation stays until the owner removes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_reinstalled_device_with_a_new_id_joins_as_a_new_device() {
    let (server, phone) = (node("Home server", true).await, node("Phone", false).await);
    phone.pair_to(&server, Tier::Manage);
    phone.sync().join_group(&server.name).await.unwrap();
    let old = phone.sync().device_id().unwrap();
    let pinned = meta(&server, &format!("member:{old}"));
    let reinstalled = node("Phone", false).await;
    reinstalled.pair_as("Phone (2)", &server, Tier::Manage);
    let joined = reinstalled.sync().join_group(&server.name).await.unwrap();
    assert_eq!(joined["state"], "active", "{joined}");
    assert_eq!(meta(&server, &format!("member:{old}")), pinned);
    assert!(server
        .sync()
        .stop("Phone")
        .await
        .unwrap_err()
        .message
        .contains("more than one"));
    server.sync().stop(&old).await.unwrap();
}

/// Audit 18: a name two devices share never picks one of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_two_devices_share_is_refused_and_ids_work() {
    let (desktop, one, two) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Phone", false).await,
    );
    let first = desktop.pair_to(&one, Tier::Manage);
    let second = desktop.pair_to(&two, Tier::Manage);
    let error = desktop
        .sync()
        .start("Phone", cats(all()), false)
        .await
        .unwrap_err();
    assert!(error.message.contains("more than one"), "{}", error.message);
    assert!(desktop.sync().unlink_device("Phone").is_err());
    desktop
        .sync()
        .start(&second, cats(all()), false)
        .await
        .unwrap();
    let request = two.sync().status().unwrap()["incoming"][0].clone();
    assert_eq!(request["name"], "Desktop");
    desktop.sync().unlink_device(&first).unwrap();
    assert_eq!(desktop.sync().linked_devices().len(), 1);
}

/// Syncing by a shared name contacts nobody and resumes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn sync_by_a_shared_name_never_resumes_a_stopped_link() {
    let (desktop, one, two) = (
        node("Desktop", false).await,
        node("Phone", false).await,
        node("Phone", false).await,
    );
    for (server, phone) in [
        (desktop.pair_to(&one, Tier::Manage), &one),
        (desktop.pair_to(&two, Tier::Manage), &two),
    ] {
        desktop
            .sync()
            .start(&server, cats(all()), false)
            .await
            .unwrap();
        phone.sync().accept(None, true, None).unwrap();
        let code = phone.sync().status().unwrap()["incoming"][0]["code"]
            .as_str()
            .unwrap()
            .to_owned();
        desktop.sync().confirm(&server, &code).await.unwrap();
    }
    let links = desktop.store().sync_peers().unwrap();
    assert_eq!(links.len(), 2);
    let (stopped, active) = (links[0].peer_id.clone(), links[1].peer_id.clone());
    desktop.sync().stop(&stopped).await.unwrap();
    let before = desktop.store().sync_peers().unwrap();

    let error = desktop.sync().sync_now(Some("Phone")).await.unwrap_err();
    assert!(error.message.contains("more than one"), "{}", error.message);
    // The active link may still finish its own first exchange here; the stopped one may not move.
    let now = desktop.store().sync_peers().unwrap();
    assert_eq!(now.len(), before.len());
    assert_eq!(
        now.iter().find(|p| p.peer_id == stopped),
        before.iter().find(|p| p.peer_id == stopped)
    );

    let report = desktop.sync().sync_now(Some(&active)).await.unwrap();
    assert_eq!(report["peers"].as_array().unwrap().len(), 1, "{report}");
    let after = desktop.store().sync_peers().unwrap();
    let left = after.iter().find(|p| p.peer_id == stopped).unwrap();
    assert_eq!(
        Some(left),
        before.iter().find(|p| p.peer_id == stopped),
        "the stopped link was touched"
    );
}

/// Stopping a link while it exchanges: whatever moment the stop comes at, the running
/// exchange leaves no trace on the link after `stop` has returned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_exchange_does_not_touch_a_link_that_was_stopped() {
    within(
        300,
        a_running_exchange_does_not_touch_a_link_that_was_stopped_(),
    )
    .await;
}
async fn a_running_exchange_does_not_touch_a_link_that_was_stopped_() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    join(&desktop, &phone, all()).await;
    let id = desktop.store().sync_peers().unwrap()[0].peer_id.clone();
    for ms in [0, 1, 2, 4, 7, 10, 15, 20, 30, 45, 70, 100] {
        for node in [&desktop, &phone] {
            node.store()
                .create_collection(&format!("After {ms}"))
                .unwrap();
        }
        let sync = desktop.sync();
        let running = tokio::spawn(async move { sync.sync_now(None).await });
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        desktop.sync().stop(&id).await.unwrap();
        let before = desktop.store().sync_peers().unwrap();
        assert_eq!(before[0].state, "stopped");
        assert!(before[0].last_error.is_some());
        running.await.unwrap().unwrap();
        assert_eq!(desktop.store().sync_peers().unwrap(), before, "{ms} ms");
        // Naming it takes it up again.
        let report = desktop.sync().sync_now(Some(&id)).await.unwrap();
        let resumed = &report["peers"][0];
        let reason: String = resumed["error"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(240)
            .collect();
        assert_eq!(resumed["ok"], true, "resume after {ms} ms: {reason}");
        assert_eq!(resumed["resumed"], true, "resume after {ms} ms: {reason}");
        assert_eq!(peer_state(&desktop, "Phone"), "active", "{ms} ms: {reason}");
    }
}

struct StopNoticeRelay {
    address: String,
    task: tokio::task::JoinHandle<()>,
    count: Arc<std::sync::atomic::AtomicUsize>,
    notices: tokio::sync::watch::Receiver<usize>,
    acknowledge: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Sender<bool>,
}

async fn stop_notice_relay(phone: &Node, token: &str) -> StopNoticeRelay {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::watch;

    let client = Arc::new(remote_client(phone, token));
    let count = Arc::new(AtomicUsize::new(0));
    let (observed, notices) = watch::channel(0usize);
    let (acknowledge, first) = watch::channel(false);
    let (release, duplicate) = watch::channel(false);
    let router = axum::Router::new().fallback({
        let count = count.clone();
        move |body: axum::body::Bytes| {
            let (client, count, observed) = (client.clone(), count.clone(), observed.clone());
            let (mut first, mut duplicate) = (first.clone(), duplicate.clone());
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap();
                let unlink = request["arguments"]["op"] == "unlink";
                let number = unlink.then(|| count.fetch_add(1, Ordering::AcqRel) + 1);
                if let Some(number) = number.filter(|n| *n > 1) {
                    // An older sender already captured the pending notice. Let its
                    // request reach the phone only after the explicit resume.
                    observed.send_replace(number);
                    let _ = duplicate.wait_for(|released| *released).await;
                }
                let reply = client
                    .fetch("POST", "/v1/call", Some(body.to_vec()))
                    .await
                    .unwrap();
                if number == Some(1) {
                    // The phone stopped, but the pending notice is still durable
                    // until the initiator sees this acknowledgement.
                    observed.send_replace(1);
                    let _ = first.wait_for(|released| *released).await;
                }
                let body: Value = serde_json::from_slice(&reply.body).unwrap();
                (
                    axum::http::StatusCode::from_u16(reply.status).unwrap(),
                    axum::Json(body),
                )
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let relay = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    StopNoticeRelay {
        address,
        task: relay,
        count,
        notices,
        acknowledge,
        release,
    }
}

/// A second cleanup must not deliver an old stop after an explicit resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_stop_notice_cannot_overtake_named_resume() {
    within(60, async {
        use std::sync::atomic::Ordering;

        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let phone = node("Phone", false).await;
        let (_, token) = phone.daemon.devices.create("Local", Tier::Manage).unwrap();
        let mut relay = stop_notice_relay(&phone, &token).await;
        directory
            .add(&phone.name, &relay.address, None, &token)
            .unwrap();
        join_service(&sync, &phone, json!(["library"])).await;
        let id = phone.sync().device_id().unwrap();

        let stopped = tokio::spawn({
            let sync = sync.clone();
            let id = id.clone();
            async move { sync.stop(&id).await.unwrap() }
        });
        relay.notices.wait_for(|n| *n >= 1).await.unwrap();
        let mut cleanup = tokio::spawn({
            let sync = sync.clone();
            async move { sync.sync_now(None).await.unwrap() }
        });
        let duplicate_held = tokio::select! {
            result = &mut cleanup => { result.unwrap(); false }
            result = relay.notices.wait_for(|n| *n >= 2) => { result.unwrap(); true }
        };
        relay.acknowledge.send_replace(true);
        stopped.await.unwrap();
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");
        assert_eq!(peer_state(&phone, "Local"), "stopped");

        let report = sync.sync_now(Some(&id)).await.unwrap();
        assert_eq!(report["peers"][0]["ok"], true, "{report}");
        assert_eq!(report["peers"][0]["resumed"], true, "{report}");
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "active");
        assert_eq!(peer_state(&phone, "Local"), "active");

        relay.release.send_replace(true);
        if duplicate_held {
            cleanup.await.unwrap();
        }
        assert_eq!(
            peer_state(&phone, "Local"),
            "active",
            "a stale unlink undid the resume"
        );
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "active");
        assert_eq!(relay.count.load(Ordering::Acquire), 1);
        relay.task.abort();
        let _ = relay.task.await;
        phone.daemon.shutdown().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_stop_acknowledgement_preserves_a_new_stop_and_other_links_progress() {
    within(60, async {
        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let phone = node("Phone", false).await;
        let other = node("Other", false).await;
        let (_, token) = phone.daemon.devices.create("Local", Tier::Manage).unwrap();
        let (_, other_token) = other.daemon.devices.create("Local", Tier::Manage).unwrap();
        let mut relay = stop_notice_relay(&phone, &token).await;
        directory
            .add(&phone.name, &relay.address, None, &token)
            .unwrap();
        other.add_to(&directory, &other_token);
        join_service(&sync, &phone, json!(["library"])).await;
        join_service(&sync, &other, json!(["library"])).await;
        let id = phone.sync().device_id().unwrap();
        let key = format!("stop-notice:{id}");

        let first = tokio::spawn({
            let sync = sync.clone();
            let id = id.clone();
            async move { sync.stop(&id).await.unwrap() }
        });
        relay.notices.wait_for(|n| *n >= 1).await.unwrap();
        let original = store.sync_meta(&key).unwrap().unwrap();
        let resume = sync.sync_now(Some(&id));
        tokio::pin!(resume);
        assert!(futures_util::poll!(&mut resume).is_pending());

        // This Stop cancels the waiting resume and completes locally while
        // the earlier network call is held.
        sync.stop(&id).await.unwrap();
        let cancelled = resume.await.unwrap();
        assert_eq!(cancelled["peers"][0]["ok"], false, "{cancelled}");
        assert_eq!(
            cancelled["peers"][0]["error"],
            "Sync with this device was stopped."
        );
        let current = store.sync_meta(&key).unwrap().unwrap();
        assert_ne!(current, original);
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");

        let report = sync.sync_now(Some("Other")).await.unwrap();
        assert_eq!(report["peers"][0]["ok"], true, "{report}");
        assert_eq!(peer_state(&other, "Local"), "active");

        relay.acknowledge.send_replace(true);
        first.await.unwrap();
        assert_eq!(
            store.sync_meta(&key).unwrap().as_deref(),
            Some(current.as_str())
        );
        let retry = tokio::spawn({
            let sync = sync.clone();
            async move { sync.sync_now(None).await.unwrap() }
        });
        relay.notices.wait_for(|n| *n >= 2).await.unwrap();
        relay.release.send_replace(true);
        retry.await.unwrap();
        assert!(store.sync_meta(&key).unwrap().is_none());
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");
        assert_eq!(peer_state(&phone, "Local"), "stopped");
        relay.task.abort();
        let _ = relay.task.await;
        tokio::join!(phone.daemon.shutdown(), other.daemon.shutdown());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_legacy_pending_stop_is_delivered_after_the_peer_reconnects() {
    within(60, async {
        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let phone = node("Phone", false).await;
        let (_, token) = phone.daemon.devices.create("Local", Tier::Manage).unwrap();
        let dir = phone.add_to(&directory, &token);
        let address = directory.connection(&dir).unwrap().address;
        join_service(&sync, &phone, json!(["library"])).await;
        let id = phone.sync().device_id().unwrap();
        let key = format!("stop-notice:{id}");

        directory.set_address(&dir, &vacated_address()).unwrap();
        sync.stop(&id).await.unwrap();
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");
        assert_eq!(peer_state(&phone, "Local"), "active");
        assert!(store.sync_meta(&key).unwrap().is_some());
        store.sync_set_meta(&key, "1").unwrap(); // an outstanding notice from the previous version

        directory.set_address(&dir, &address).unwrap();
        sync.sync_now(None).await.unwrap();
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");
        assert_eq!(peer_state(&phone, "Local"), "stopped");
        assert!(store.sync_meta(&key).unwrap().is_none());

        let report = sync.sync_now(Some(&id)).await.unwrap();
        assert_eq!(report["peers"][0]["ok"], true, "{report}");
        assert_eq!(report["peers"][0]["resumed"], true, "{report}");
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "active");
        assert_eq!(peer_state(&phone, "Local"), "active");
        phone.daemon.shutdown().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crossed_stops_preserve_an_independent_local_stop_after_restart() {
    within(60, async {
        for (phone_first, restart) in [(true, false), (false, false), (true, true)] {
            let (directory, open) = manual_initiator();
            let (store, desktop) = open();
            let phone = node("Phone", false).await;
            let (_, token) = phone.daemon.devices.create("Local", Tier::Manage).unwrap();
            let desktop_dir = phone.add_to(&directory, &token);
            join_service(&desktop, &phone, json!(["library"])).await;
            let desktop_id = desktop.device_id().unwrap();
            let phone_id = phone.sync().device_id().unwrap();

            // The passive local initiator has no listener. Give the phone an
            // unreachable return route while Local -> Phone stays online.
            let phone_directory = StoredPeerDirectory::new(phone.dir.path(), phone.keyring.clone());
            let address = vacated_address().replacen("https:", "http:", 1);
            let phone_dir = phone_directory
                .add("Local", &address, None, &token)
                .unwrap();
            phone
                .store()
                .sync_set_meta(&format!("peer_ref:{desktop_id}"), &phone_dir)
                .unwrap();
            let owner_key = format!("stopped-by:{desktop_id}");
            let notice_key = format!("stop-notice:{desktop_id}");

            if !phone_first {
                desktop.stop(&phone_id).await.unwrap();
                assert_eq!(peer_field(&phone, "Local", "stoppedBy"), json!("them"));
            }
            phone.sync().stop(&desktop_id).await.unwrap();
            assert_eq!(peer_field(&phone, "Local", "stoppedBy"), json!("us"));
            let phone_before = phone.store().sync_peer(&desktop_id).unwrap().unwrap();
            assert_eq!(
                phone_before.last_error.as_deref(),
                Some("Sync with this device was stopped here")
            );
            assert!(phone.store().sync_meta(&notice_key).unwrap().is_some());

            let phone = if restart {
                // An acknowledged or lost outbox item does not erase ownership.
                phone.store().sync_delete_meta(&notice_key).unwrap();
                let Node {
                    daemon,
                    keyring,
                    dir,
                    ..
                } = phone;
                daemon.shutdown().await;
                let reopened = node_at("Phone", false, dir, keyring).await;
                let address = format!(
                    "https://127.0.0.1:{}",
                    reopened.daemon.network_addr.unwrap().port()
                );
                directory.set_address(&desktop_dir, &address).unwrap();
                reopened
            } else {
                phone
            };
            let notice_before = phone.store().sync_meta(&notice_key).unwrap();
            if phone_first {
                assert_eq!(store.sync_peer(&phone_id).unwrap().unwrap().state, "active");
                desktop.stop(&phone_id).await.unwrap();
            } else {
                // A repeated delivery of the earlier authenticated unlink can
                // arrive after the phone recorded its own Stop.
                let ack = remote_client(&phone, &token)
                    .call_tool(
                        "device_sync_peer",
                        json!({"op":"unlink","deviceId":desktop_id}),
                    )
                    .await
                    .unwrap();
                assert_eq!(ack["ok"], true, "{ack}");
            }
            assert_eq!(
                phone.store().sync_meta(&owner_key).unwrap().as_deref(),
                Some("us")
            );
            assert_eq!(phone.store().sync_meta(&notice_key).unwrap(), notice_before);
            assert_eq!(
                phone.store().sync_peer(&desktop_id).unwrap().unwrap(),
                phone_before
            );
            assert_eq!(
                store
                    .sync_meta(&format!("stopped-by:{phone_id}"))
                    .unwrap()
                    .as_deref(),
                Some("us")
            );

            let report = desktop.sync_now(Some(&phone_id)).await.unwrap();
            assert_eq!(report["peers"][0]["ok"], false, "{report}");
            assert_eq!(report["peers"][0]["resumed"], false, "{report}");
            assert_eq!(
                store.sync_peer(&phone_id).unwrap().unwrap().state,
                "stopped"
            );
            assert_eq!(peer_field(&phone, "Local", "stoppedBy"), json!("us"));
            assert_eq!(
                phone.store().sync_peer(&desktop_id).unwrap().unwrap(),
                phone_before
            );
            phone.daemon.shutdown().await;
        }
    })
    .await;
}

/// A damaged pairing list is reported, not shown as nothing paired.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_pairing_list_shows_in_status_and_linked_devices() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    desktop.pair_to(&phone, Tier::Manage);
    let file = desktop.dir.path().join("sync-peers.json");
    std::fs::write(&file, b"[{").unwrap();

    let status = desktop.sync().status().unwrap();
    assert!(
        status["pairingError"].as_str().unwrap().contains("damaged"),
        "{status}"
    );
    let error = desktop
        .sync()
        .server_link_tool("get_server_link_status", &json!({"kind": "device"}))
        .await
        .unwrap_err();
    assert!(error.message.contains("damaged"), "{}", error.message);
    assert_eq!(std::fs::read(&file).unwrap(), b"[{");
}

/// A device removed while nothing was listening stays revoked through a
/// Replace restore; another device keeps its sign-in.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_with_sharing_off_survives_a_replace_restore() {
    use burrata_daemon::sync_peers::{CredentialSecrets, OwnerMinter, StoredPeerDirectory};
    use burrata_daemon::tokens::TokenStore;
    use burrata_service::device_sync::TokenMinter;
    let dir = tempfile::tempdir().unwrap();
    let keyring = Arc::new(MemoryKeyring::default());
    let service = |library: &str| {
        let store = burrata_store::storage::Store::open(
            &dir.path().join(library),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let store = Arc::new(store);
        let sync = DeviceSyncService::new(
            store.clone(),
            Arc::new(StoredPeerDirectory::new(dir.path(), keyring.clone())),
            Arc::new(CredentialSecrets(keyring.clone())),
            Arc::new(burrata_service::device_sync::connections::NoConnections),
            "Desktop",
            false,
        );
        (store, sync)
    };
    let tokens = TokenStore::open(dir.path()).unwrap();
    let (removed, removed_secret) = tokens.create("Lost phone", Tier::Manage).unwrap();
    let (_, other_secret) = tokens.create("Kept phone", Tier::Manage).unwrap();
    drop(tokens);

    let (store, sync) = service("library.db");
    store
        .sync_put_local("device", "ghost", &json!({"name": "Ghost"}))
        .unwrap();
    store.sync_set_meta("link:ghost", &removed.id).unwrap();
    let reply = sync.remove_device("ghost").await.unwrap();
    assert_eq!(reply["tokensRevoked"], 0, "{reply}");
    assert_eq!(reply["tokensPending"], 1, "{reply}");
    drop((store, sync));

    // As after a Replace restore: another library, the same device files.
    for restart in 0..2 {
        let (_store, sync) = service("restored.db");
        let tokens = Arc::new(TokenStore::open(dir.path()).unwrap());
        let listener: Arc<dyn TokenMinter> = Arc::new(OwnerMinter(tokens.clone()));
        sync.set_embedded_permissions(&listener);
        assert!(
            tokens.authenticate(&removed_secret).is_none(),
            "restart {restart}"
        );
        assert!(
            tokens.authenticate(&other_secret).is_some(),
            "restart {restart}"
        );
    }
}

/// A damaged list of sign-ins to revoke is kept and shown.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_revocation_list_is_kept_and_reported() {
    let desktop = node("Desktop", false).await;
    let file = desktop.dir.path().join("pending-revocations.json");
    std::fs::write(&file, b"[").unwrap();
    let status = desktop.sync().status().unwrap();
    assert!(
        status["revocationError"]
            .as_str()
            .unwrap()
            .contains("damaged"),
        "{status}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"[");
}

/// Measurement, not a check: how long one edit takes to reach the other devices when nothing but the
/// background loops moves it, and how many exchange calls idle links make. Prints its numbers.
/// `BURRATA_SYNC_FIXTURE_TRACE=1` makes every exchange round a line on stderr, to be counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement, takes minutes"]
async fn measure_edit_delay_and_idle_calls() {
    use std::time::{Duration, Instant};
    let samples: usize = std::env::var("BURRATA_SYNC_SAMPLES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20)
        .max(1);
    let (desktop, hub, phone) = (
        node("Desktop", false).await,
        node("Hub", true).await,
        node("Phone", false).await,
    );
    desktop.pair_to(&hub, Tier::Manage);
    join(&desktop, &hub, all()).await;
    // The two loops of real devices do not start together.
    tokio::time::sleep(Duration::from_millis(11_300)).await;
    phone.pair_to(&hub, Tier::Manage);
    join(&phone, &hub, all()).await;
    sync_all(&[&desktop, &phone]).await;
    let has = |node: &Node, pid: &str| {
        node.store()
            .list_collections()
            .unwrap()
            .iter()
            .any(|c| c.id == pid)
    };
    let (mut direct, mut relayed) = (Vec::new(), Vec::new());
    for n in 0..samples {
        tokio::time::sleep(Duration::from_millis(1_000 + 7_919 * n as u64 % 29_000)).await;
        let started = Instant::now();
        let pid = desktop
            .store()
            .create_collection(&format!("E{n}"))
            .unwrap()
            .id;
        while !has(&hub, &pid) {
            assert!(started.elapsed().as_secs() < 120);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        direct.push(started.elapsed().as_secs_f64());
        while !has(&phone, &pid) {
            assert!(started.elapsed().as_secs() < 180);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        relayed.push(started.elapsed().as_secs_f64());
        eprintln!(
            "[measure] edit {n}: hub {:.2}s, phone {:.2}s",
            direct[n], relayed[n]
        );
    }
    for (label, mut all) in [("desktop to hub", direct), ("desktop to phone", relayed)] {
        all.sort_by(f64::total_cmp);
        eprintln!(
            "[measure] {label}: mean {:.2}s, median {:.2}s, p95 {:.2}s, max {:.2}s",
            all.iter().sum::<f64>() / all.len() as f64,
            all[all.len() / 2],
            all[(95 * all.len()).div_ceil(100) - 1],
            all[all.len() - 1]
        );
    }
    eprintln!("[measure] idle start");
    tokio::time::sleep(Duration::from_secs(180)).await;
    eprintln!("[measure] idle end");
}

/// Measurement, not a check: the first sync of about 19,000 records, 10,000 of them one playlist.
/// `BURRATA_DB_METRICS=1` adds the long waits for and holds of the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement, takes minutes"]
async fn measure_first_sync_of_a_large_playlist() {
    use std::time::Instant;
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    phone.pair_to(&desktop, Tier::Manage);
    let songs = |prefix: &str, count: usize| -> Vec<Track> {
        (0..count)
            .map(|i| desktop.track(&format!("{prefix}-{i}")))
            .collect()
    };
    let list = |name: &str, tracks: &[Track]| {
        let pid = desktop.store().create_collection(name).unwrap().id;
        desktop
            .store()
            .replace_playlist_entries(&pid, tracks)
            .unwrap();
        pid
    };
    let big = list("Big", &songs("big", 10_000));
    let mut small = Vec::new();
    for n in 0..76 {
        small.push(list(&format!("Small {n}"), &songs(&format!("s{n}"), 60)));
    }
    desktop
        .store()
        .save_library_tracks(&songs("lib", 4_300))
        .unwrap();
    phone
        .sync()
        .set_first_sync_wait(std::time::Duration::from_secs(1_800));
    let started = Instant::now();
    join(&phone, &desktop, all()).await;
    eprintln!("[measure] first sync: {:?}", started.elapsed());
    assert_eq!(phone.playlist_ids(&big), desktop.playlist_ids(&big));
    for pid in &small {
        assert_eq!(phone.playlist_ids(pid).len(), 60);
    }
    // One song more in one of 77 playlists.
    desktop
        .store()
        .append_playlist_entries(&small[0], &[desktop.track("extra")])
        .unwrap();
    let started = Instant::now();
    let collected = desktop.store().sync_collect().unwrap();
    eprintln!(
        "[measure] collect after one added song: {:?}, {collected} records",
        started.elapsed()
    );
    let started = Instant::now();
    desktop.store().sync_collect().unwrap();
    eprintln!("[measure] second collect: {:?}", started.elapsed());
    let started = Instant::now();
    desktop.store().sync_collect().unwrap();
    eprintln!("[measure] idle collect: {:?}", started.elapsed());
}

/// An exchange that reaches its page limit says so, goes on without waiting for the
/// timer, and tells the open pages about it only a few times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exchange_over_the_page_limit_goes_on_by_itself() {
    within(300, an_exchange_over_the_page_limit_goes_on_by_itself_()).await;
}
async fn an_exchange_over_the_page_limit_goes_on_by_itself_() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    phone.pair_to(&desktop, Tier::Manage);
    let store = desktop.store();
    let lists: Vec<String> = (0..20)
        .map(|p| {
            let pid = store.create_collection(&format!("List {p}")).unwrap().id;
            let tracks: Vec<Track> = (0..120)
                .map(|i| desktop.track(&format!("{p}-{i}")))
                .collect();
            store.replace_playlist_entries(&pid, &tracks).unwrap();
            pid
        })
        .collect();
    let mut told = phone.daemon.bus.subscribe(
        Some(phone.daemon.bus.last_seq()),
        burrata_service::events::NameFilter::parse(Some("automation-library-changed")),
    );
    // The first request uploads nothing, but both replies can carry a page.
    phone.sync().set_max_rounds(2);
    phone
        .sync()
        .set_first_sync_wait(std::time::Duration::from_millis(1));
    phone
        .sync()
        .start(&desktop.name, cats(all()), false)
        .await
        .unwrap();
    desktop.sync().accept(None, true, None).unwrap();
    let code = desktop.sync().status().unwrap()["incoming"][0]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    phone.sync().confirm(&desktop.name, &code).await.unwrap();
    // Nothing but the exchange itself starts the next one.
    let started = std::time::Instant::now();
    let mut said_incomplete = false;
    loop {
        let incomplete = peer_field(&phone, "Desktop", "incomplete") == true;
        said_incomplete |= incomplete;
        if !incomplete && lists.iter().all(|pid| phone.playlist_ids(pid).len() == 120) {
            break;
        }
        // Bound convergence independently of the relay test for immediate continuation.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(120),
            "the exchange did not go on by itself"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        said_incomplete,
        "the status never said that it was incomplete"
    );
    assert_eq!(phone.sync().status().unwrap()["unappliedChanges"], 0);
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["ok"], true, "{report}");
    // Announcements go on with a growing gap while changes keep coming, so a slow
    // machine may rightly see more of them.
    let allowed = 10 + started.elapsed().as_secs() / 8;

    // One more song in one list: no folder or section changed, the open page still hears of it.
    phone.sync().set_max_rounds(200);
    let count = |sub: burrata_service::events::Subscription| async move {
        let (mut sub, mut seen) = (sub, 0);
        // Library and history share a coalescer with a maximum 16-second gap.
        // Observe the whole window, including late duplicates and quiet syncs.
        let until = tokio::time::Instant::now() + std::time::Duration::from_secs(18);
        while let Ok(Some(message)) = tokio::time::timeout_at(until, sub.next()).await {
            let message = message.to_json();
            assert_eq!(message["payload"]["source"], "sync", "{message}");
            assert!(
                message["payload"].as_object().unwrap().len() == 2,
                "{message}"
            );
            seen += 1;
        }
        (sub, seen)
    };
    let (sub, seen) = count(told).await;
    assert!(
        (1..=allowed).contains(&seen),
        "{seen} reloads for one first sync, {allowed} allowed"
    );
    told = sub;
    phone.sync().sync_now(None).await.unwrap();
    let (sub, seen) = count(told).await;
    assert_eq!(seen, 0, "a sync without changes reloads nothing");
    // An interrupted entry rebuild is retried in the initiator's preparation,
    // before the first reply. With no new records that is the only notification.
    let marker = format!("unmat:entries|{}", lists[0]);
    phone.store().sync_set_meta(&marker, "1").unwrap();
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["complete"], true, "{report}");
    assert!(meta(&phone, &marker).is_none());
    let (sub, seen) = count(sub).await;
    assert_eq!(seen, 1, "the successful retry refreshes the open playlist");
    store
        .add_to_collection(&lists[0], &[desktop.track("late")])
        .unwrap();
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["complete"], true, "{report}");
    assert_eq!(phone.playlist_ids(&lists[0]).len(), 121);
    assert_eq!(count(sub).await.1, 1);

    // A play recorded on one device reaches the other's open history page.
    let sub = phone.daemon.bus.subscribe(
        Some(phone.daemon.bus.last_seq()),
        burrata_service::events::NameFilter::parse(Some("play-history-changed")),
    );
    assert!(desktop
        .daemon
        .service
        .ctx
        .history
        .record_enriched(&store, "play-1", "fixture", &desktop.track("late"), None)
        .unwrap());
    let report = phone.sync().sync_now(None).await.unwrap();
    assert_eq!(report["peers"][0]["complete"], true, "{report}");
    assert!(phone
        .daemon
        .service
        .ctx
        .history
        .sync_export()
        .unwrap()
        .iter()
        .any(|(id, _)| id == "play-1"));
    assert_eq!(count(sub).await.1, 1);
}

/// Stopping a link in the middle of a long exchange that goes on by itself: nothing more
/// arrives, the link stays as the stop left it, and naming it finishes the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_ends_an_exchange_that_goes_on_by_itself() {
    within(300, a_stop_ends_an_exchange_that_goes_on_by_itself_()).await;
}
async fn a_stop_ends_an_exchange_that_goes_on_by_itself_() {
    let (desktop, phone) = (node("Desktop", false).await, node("Phone", false).await);
    phone.pair_to(&desktop, Tier::Manage);
    join(&phone, &desktop, all()).await;
    let id = phone.store().sync_peers().unwrap()[0].peer_id.clone();
    phone.sync().stop(&id).await.unwrap();
    let store = desktop.store();
    let lists: Vec<String> = (0..30)
        .map(|p| {
            let pid = store.create_collection(&format!("List {p}")).unwrap().id;
            let tracks: Vec<Track> = (0..120)
                .map(|i| desktop.track(&format!("{p}-{i}")))
                .collect();
            store.replace_playlist_entries(&pid, &tracks).unwrap();
            pid
        })
        .collect();
    let arrived = || -> usize { lists.iter().map(|pid| phone.playlist_ids(pid).len()).sum() };
    phone.sync().set_max_rounds(2);
    let report = phone.sync().sync_now(Some(&id)).await.unwrap();
    assert_eq!(report["peers"][0]["complete"], false, "{report}");
    assert_eq!(peer_field(&phone, "Desktop", "incomplete"), true);
    // The next exchanges run in the background, one page each.
    let started = std::time::Instant::now();
    while arrived() == 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(60));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    phone.sync().stop(&id).await.unwrap();
    let state = || {
        let store = phone.store();
        (
            store.sync_peers().unwrap(),
            store.sync_meta(&format!("incomplete:{id}")).unwrap(),
            store.sync_vv_for(&id).unwrap(),
            arrived(),
        )
    };
    let before = state();
    assert!(before.3 < 3_600, "the stop came too late to test anything");
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert_eq!(state(), before);
    assert_eq!(peer_field(&phone, "Desktop", "incomplete"), false);
    phone.sync().set_max_rounds(200);
    let report = phone.sync().sync_now(Some(&id)).await.unwrap();
    assert_eq!(report["peers"][0]["complete"], true, "{report}");
    assert_eq!(arrived(), 3_600);
}

/// A sync that waits for itself must fail a test, not hang it.
async fn within<T>(seconds: u64, work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(seconds), work)
        .await
        .expect("this never ended")
}

/// Stands between a device and the one it dials. It can hold the replies of exchanges
/// back, and claim after a real reply that there is more to come.
struct Relay {
    address: String,
    hold: tokio::sync::watch::Sender<bool>,
    hold_continuations_only: Arc<std::sync::atomic::AtomicBool>,
    holding: tokio::sync::watch::Receiver<usize>,
    more: Arc<std::sync::atomic::AtomicUsize>,
    asked: Arc<Mutex<Vec<String>>>,
}

async fn relay(server: &Node, token: &str) -> Relay {
    relay_version(server, token, false, "exchange_v4").await
}

async fn relay_version(server: &Node, token: &str, old: bool, hold_op: &'static str) -> Relay {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let client = Arc::new(remote_client(server, token));
    let (hold, held) = tokio::sync::watch::channel(false);
    let hold_continuations_only = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let continuations = hold_continuations_only.clone();
    let (holding_tx, holding) = tokio::sync::watch::channel(0);
    let holding_tx = Arc::new(holding_tx);
    let more = Arc::new(AtomicUsize::new(0));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (pages, seen) = (more.clone(), asked.clone());
    let router = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        let (client, mut held) = (client.clone(), held.clone());
        let continuations = continuations.clone();
        let (holding, pages, seen) = (holding_tx.clone(), pages.clone(), seen.clone());
        async move {
            let mut request: Value = serde_json::from_slice(&body).unwrap();
            let op = request["arguments"]["op"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            seen.lock().unwrap().push(op.clone());
            // 72201631 ignores unknown fields. Only pass what its handler understood.
            let body = if old && op == "exchange_v4" {
                request["arguments"]
                    .as_object_mut()
                    .unwrap()
                    .retain(|key, _| {
                        matches!(
                            key.as_str(),
                            "op" | "protocol" | "from" | "vv" | "ops" | "continue"
                        )
                    });
                serde_json::to_vec(&request).unwrap()
            } else {
                body.to_vec()
            };
            let reply = client.fetch("POST", "/v1/call", Some(body)).await.unwrap();
            let mut value: Value = serde_json::from_slice(&reply.body).unwrap();
            if op == hold_op
                && *held.borrow()
                && (!continuations.load(Ordering::SeqCst)
                    || request["arguments"]["continue"] == true)
            {
                holding.send_modify(|n| *n += 1);
                let _ = held.wait_for(|hold| !*hold).await;
            }
            if op == "exchange_v4" {
                if old {
                    let result = value["structuredContent"]["result"]
                        .as_object_mut()
                        .unwrap();
                    result.retain(|key, _| {
                        matches!(key.as_str(), "protocol" | "vv" | "ops" | "more")
                    });
                }
                let left = pages
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .unwrap_or(0);
                if left > 0 {
                    let result = &mut value["structuredContent"]["result"];
                    result["more"] = json!(true);
                    result["vv"]["page"] = json!(left.to_string());
                }
            }
            (
                axum::http::StatusCode::from_u16(reply.status).unwrap(),
                axum::Json(value),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Relay {
        address,
        hold,
        hold_continuations_only,
        holding,
        more,
        asked,
    }
}

fn dial_through(node: &Node, dir: &str, address: &str) {
    StoredPeerDirectory::new(node.dir.path(), node.keyring.clone())
        .set_address(dir, address)
        .unwrap();
}

/// `count` lists of 400 songs each.
fn fill(node: &Node, count: usize) -> Vec<String> {
    (0..count)
        .map(|p| {
            let name = format!("{} {p}", node.name);
            let pid = node.store().create_collection(&name).unwrap().id;
            let tracks: Vec<Track> = (0..400)
                .map(|i| node.track(&format!("{name}-{i}")))
                .collect();
            node.store()
                .replace_playlist_entries(&pid, &tracks)
                .unwrap();
            pid
        })
        .collect()
}

/// Several pages each way with the normal page limit: everything arrives, the store is
/// free again and another device gets its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_pages_each_way_do_not_block_the_store() {
    within(300, async {
        let (phone, desktop, tablet) = (
            node("Phone", false).await,
            node("Desktop", false).await,
            node("Tablet", false).await,
        );
        for other in [&desktop, &tablet] {
            phone.pair_to(other, Tier::Manage);
            join(&phone, other, all()).await;
        }
        let (mine, theirs) = (fill(&phone, 2), fill(&desktop, 3));
        let report = within(240, phone.sync().sync_now(None)).await.unwrap();
        for peer in report["peers"].as_array().unwrap() {
            assert_eq!(peer["ok"], true, "{report}");
            assert_eq!(peer["complete"], true, "{report}");
        }
        within(10, phone.sync().wait_for_store_idle()).await;
        let has = |node: &Node, lists: &[String]| {
            lists.iter().all(|pid| node.playlist_ids(pid).len() == 400)
        };
        assert!(has(&phone, &theirs) && has(&desktop, &mine) && has(&tablet, &mine));
        assert_eq!(peer_field(&phone, "Desktop", "incomplete"), false);
        // A second sync has nothing left to move.
        within(60, phone.sync().sync_now(None)).await.unwrap();
        assert_eq!(peer_field(&phone, "Desktop", "pendingLocal"), 0);
    })
    .await;
}

/// More pages than one exchange moves: it says so, and the background loop goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_than_two_hundred_pages_go_on_in_the_next_exchange() {
    within(300, async {
        use std::sync::atomic::Ordering;
        let (phone, desktop) = (node("Phone", false).await, node("Desktop", false).await);
        let (dir, token) = phone.pair_to_with_token(&desktop, Tier::Manage);
        join(&phone, &desktop, all()).await;
        // Only the named resume can start consuming the 210 pages. Once it
        // reaches the limit, the normal background loop must finish them.
        let id = phone.store().sync_peers().unwrap()[0].peer_id.clone();
        phone.sync().stop(&id).await.unwrap();
        let relay = relay(&desktop, &token).await;
        dial_through(&phone, &dir, &relay.address);
        relay.more.store(210, Ordering::SeqCst);
        let report = within(150, phone.sync().sync_now(Some(&id))).await.unwrap();
        assert_eq!(report["peers"][0]["ok"], true, "{report}");
        assert_eq!(report["peers"][0]["resumed"], true, "{report}");
        assert_eq!(report["peers"][0]["complete"], false, "{report}");
        let started = std::time::Instant::now();
        while relay.more.load(Ordering::SeqCst) > 0
            || peer_field(&phone, "Desktop", "incomplete") == true
        {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(25),
                "it waited for the timer"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        within(10, phone.sync().wait_for_store_idle()).await;
    })
    .await;
}

/// Stopping again while a stopped link is being resumed: the reply that was on its way
/// changes nothing, and nothing more is asked of the other device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_during_a_resume_is_final() {
    async fn step<T>(
        resume: bool,
        page: usize,
        stage: &str,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(60), work)
            .await
            .unwrap_or_else(|_| panic!("timed out at {stage}, resume {resume}, page {page}"))
    }

    within(300, async {
        let (phone, desktop) = (node("Phone", false).await, node("Desktop", false).await);
        let (dir, token) = phone.pair_to_with_token(&desktop, Tier::Manage);
        join(&phone, &desktop, all()).await;
        let relay = relay(&desktop, &token).await;
        dial_through(&phone, &dir, &relay.address);
        let id = phone.store().sync_peers().unwrap()[0].peer_id.clone();
        let phone_id = phone.sync().device_id().unwrap();
        let lists = fill(&desktop, 3);
        // On an active link and on one that is being resumed, at the first and a later page.
        for (resume, skip) in [(false, 0), (true, 0), (true, 1)] {
            if resume {
                phone.sync().stop(&id).await.unwrap();
            }
            let mut holding = relay.holding.clone();
            let already = *holding.borrow_and_update();
            // Arm before dispatch. Seeing a request arrive does not mean
            // the first reply has already made it through the relay.
            relay
                .hold_continuations_only
                .store(skip > 0, std::sync::atomic::Ordering::SeqCst);
            relay.hold.send_replace(true);
            let sync = phone.sync();
            let named = id.clone();
            let running = tokio::spawn(async move { sync.sync_now(Some(&named)).await.unwrap() });
            step(
                resume,
                skip,
                "held reply",
                holding.wait_for(|n| *n > already),
            )
            .await
            .unwrap();
            // Poll a named request into the queue before stopping. Even a
            // request capable of resuming the link must keep its original count.
            let service = phone.sync();
            let queued = service.sync_now(Some(&id));
            tokio::pin!(queued);
            assert!(futures_util::poll!(&mut queued).is_pending());
            step(resume, skip, "stop", phone.sync().stop(&id))
                .await
                .unwrap();
            let cancelled = step(resume, skip, "queued request", queued).await.unwrap();
            assert_eq!(cancelled["peers"][0]["peerId"], id);
            assert_eq!(cancelled["peers"][0]["ok"], false, "{cancelled}");
            assert_eq!(
                cancelled["peers"][0]["error"],
                "Sync with this device was stopped."
            );
            let state = || {
                let of = |node: &Node, peer: &str| {
                    let store = node.store();
                    let row = store.sync_peer(peer).unwrap().unwrap();
                    let marker = store.sync_meta(&format!("incomplete:{peer}")).unwrap();
                    (row, marker, store.sync_vv_for(peer).unwrap())
                };
                let arrived: usize = lists.iter().map(|l| phone.playlist_ids(l).len()).sum();
                let asked = relay.asked.lock().unwrap().len();
                (of(&phone, &id), of(&desktop, &phone_id), arrived, asked)
            };
            let before = state();
            assert_eq!(before.0 .0.state, "stopped");
            assert_eq!(before.1 .0.state, "stopped");
            relay.hold.send_replace(false);
            let report = step(resume, skip, "running exchange", running)
                .await
                .unwrap();
            assert_eq!(report["peers"][0]["ok"], false, "{report}");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            assert_eq!(state(), before, "resume {resume}, page {skip}");
        }
        // Naming it takes it up again, also when the other device never heard of the stop.
        dial_through(&phone, &dir, &vacated_address());
        phone.sync().stop(&id).await.unwrap();
        dial_through(&phone, &dir, &relay.address);
        for _ in 0..2 {
            let report = within(120, phone.sync().sync_now(Some(&id))).await.unwrap();
            assert_eq!(report["peers"][0]["complete"], true, "{report}");
        }
        assert_eq!(peer_state(&phone, "Desktop"), "active");
        assert_eq!(peer_state(&desktop, "Phone"), "active");
        assert!(lists.iter().all(|l| phone.playlist_ids(l).len() == 400));
    })
    .await;
}

/// The other side of the same: once it has confirmed an unlink, an exchange that was
/// already with it leaves nothing behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unlink_ends_an_exchange_on_the_other_device_too() {
    within(300, async {
        let (phone, desktop) = (node("Phone", false).await, node("Desktop", false).await);
        phone.pair_to(&desktop, Tier::Manage);
        join(&phone, &desktop, all()).await;
        let id = phone.store().sync_peers().unwrap()[0].peer_id.clone();
        let phone_id = phone.sync().device_id().unwrap();
        for ms in [0, 2, 5, 10, 20, 40, 80] {
            phone
                .store()
                .create_collection(&format!("After {ms}"))
                .unwrap();
            let (sync, named) = (phone.sync(), id.clone());
            let running = tokio::spawn(async move { sync.sync_now(Some(&named)).await });
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            phone.sync().stop(&id).await.unwrap();
            let state = || {
                let store = desktop.store();
                (
                    store.sync_peer(&phone_id).unwrap(),
                    store.sync_vv_for(&phone_id).unwrap(),
                )
            };
            let before = state();
            assert_eq!(before.0.as_ref().unwrap().state, "stopped", "{ms} ms");
            running.await.unwrap().unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            assert_eq!(state(), before, "{ms} ms");
            phone.sync().sync_now(Some(&id)).await.unwrap();
            assert_eq!(peer_state(&desktop, "Phone"), "active", "{ms} ms");
        }
    })
    .await;
}

// One end speaks the wire protocol directly so the normal client cannot
// race the fixture for the server's single wait slot.
async fn wait_fixture() -> (Node, burrata_remote::RemoteClient, Value) {
    let server = node("Server", true).await;
    let (client, args) = wait_link(&server, "fixture-reader", "Reader").await;
    (server, client, args)
}

async fn wait_link(server: &Node, id: &str, name: &str) -> (burrata_remote::RemoteClient, Value) {
    let (info, token) = server.daemon.devices.create(name, Tier::Manage).unwrap();
    let store = server.store();
    store
        .sync_peer_activate(id, name, &cats(all()), "responder")
        .unwrap();
    store
        .sync_set_meta(&format!("link:{id}"), &info.id)
        .unwrap();
    let client = remote_client(&server, &token);
    let reply = client
        .call_tool(
            "device_sync_peer",
            json!({
                "op":"exchange_v4","protocol":4,"from":id,"continue":true,
                "vv":{"@library-enabled":"~1"},"ops":[]
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply["wait"], true, "{reply}");
    let args = json!({"op":"wait","from":id,"seen":reply["at"]});
    (client, args)
}

async fn dispatch_wait_request(
    server: &Node,
    args: Value,
) -> Result<Value, burrata_service::CommandError> {
    let service = &server.daemon.service;
    burrata_service::catalog::registry()
        .dispatch(
            service.as_ref(),
            &service.idempotency,
            burrata_service::Request {
                name: "device_sync_peer".into(),
                arguments: args,
                principal: burrata_service::Principal::Full,
                dry_run: false,
                idempotency_key: None,
            },
        )
        .await
}

#[test]
fn sync_wait_permission_check_yields_and_enforces_control_on_one_thread() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(within(20, async {
        let server = node("Server", true).await;
        let store = server.store();
        // Occupy the sole worker after disabling control. Inline preflight
        // would return the denial immediately instead of yielding here.
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            store
                .set_json_preference(
                    burrata_daemon::service::PERMISSIONS_KEY,
                    &json!({"read":true,"control":false,"manage":true}),
                )
                .unwrap();
            entered.send(()).unwrap();
            held.recv().unwrap();
        });
        started.await.unwrap();
        let args = json!({"op":"wait","from":"fixture-reader","seen":"previous-process"});
        let mut request = Box::pin(dispatch_wait_request(&server, args));
        assert!(futures_util::poll!(&mut request).is_pending());
        release.send(()).unwrap();
        worker.await.unwrap();
        let denied = request.await.unwrap_err();
        assert_eq!(denied.code, burrata_service::ErrorCode::PermissionDenied);
        assert_eq!(denied.message, "control permission is disabled");
        server.daemon.shutdown().await;
    }));
}

// Exercise the same handler under the fixture's authenticated caller even
// after the listener has shut down, or when dropping its future directly.
async fn dispatch_wait(server: &Node, args: Value) -> Result<Value, burrata_service::CommandError> {
    use burrata_service::device_sync::{Caller, CALLER};
    let store = server.store();
    let caller = Caller {
        device_id: tokio::task::spawn_blocking(move || store.sync_meta("link:fixture-reader"))
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        name: "Reader".into(),
        owner: true,
        connections_only: false,
        local: false,
    };
    CALLER
        .scope(caller, dispatch_wait_request(server, args))
        .await
}

#[tokio::test]
async fn dropping_a_dispatched_wait_immediately_releases_its_link() {
    within(20, async {
        let (server, client, mut args) = wait_fixture().await;
        // A busy reply proves the other future owns the link. Leaving select!
        // drops that future without relying on network disconnect timing.
        let busy = tokio::select! {
            result = dispatch_wait(&server, args.clone()) => result,
            result = dispatch_wait(&server, args.clone()) => result,
        }
        .unwrap_err();
        assert!(busy.message.contains("busy"), "{busy:?}");
        args["seen"] = json!("previous-process");
        let reply = within(2, client.call_tool("device_sync_peer", args))
            .await
            .unwrap();
        assert_eq!(reply["changed"], true);
        server.daemon.shutdown().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_wait_refuses_a_second_waiter_and_rechecks_rights_stop_unlink_and_shutdown() {
    use std::time::Duration;
    for action in [
        "permissions",
        "removed",
        "rebound",
        "revoke",
        "narrow",
        "stop",
        "unlink",
        "shutdown",
        "change",
    ] {
        within(20, async {
            let (server, client, args) = wait_fixture().await;
            let call = client.call_tool("device_sync_peer", args.clone());
            tokio::pin!(call);
            assert!(tokio::time::timeout(Duration::from_millis(200), &mut call)
                .await
                .is_err());
            let busy = within(3, client.call_tool("device_sync_peer", args.clone()))
                .await
                .unwrap_err();
            assert!(busy.to_string().contains("busy"), "{busy}");
            match action {
                "permissions" => set_peer_sync_permissions(&server, "Reader", false, true),
                "removed" => server
                    .store()
                    .sync_set_meta("removed:fixture-reader", "1")
                    .unwrap(),
                "rebound" => server
                    .store()
                    .sync_set_meta("link:fixture-reader", "another")
                    .unwrap(),
                "revoke" => {
                    server.daemon.devices.revoke("Reader").unwrap();
                }
                "narrow" => server
                    .store()
                    .sync_peer_activate(
                        "fixture-reader",
                        "Reader",
                        &cats(json!(["history"])),
                        "responder",
                    )
                    .unwrap(),
                "stop" => {
                    server.sync().stop("fixture-reader").await.unwrap();
                }
                "unlink" => {
                    client
                        .call_tool(
                            "device_sync_peer",
                            json!({"op":"unlink","deviceId":"fixture-reader"}),
                        )
                        .await
                        .unwrap();
                }
                "shutdown" => server.daemon.request_shutdown(),
                _ => {
                    server.store().create_collection("New").unwrap();
                }
            }
            let result = within(4, &mut call).await;
            if action == "change" {
                let reply = result.unwrap();
                assert_eq!(reply.as_object().unwrap().len(), 2);
                assert_eq!(reply["changed"], true);
                assert_ne!(reply["at"], args["seen"]);
                // A change before the next subscription must not be lost.
                let again = within(2, client.call_tool("device_sync_peer", args))
                    .await
                    .unwrap();
                assert_eq!(again, reply);
            } else {
                assert!(result.is_err(), "{action}: {result:?}");
                if action == "shutdown" {
                    // A closed connection alone cannot prove the shutdown
                    // branch cancelled dispatch before its listener timed out.
                    assert!(
                        matches!(
                            &result,
                            Err(burrata_remote::RemoteError::Daemon { status: 200, code, message })
                                if code == "REMOTE_FORBIDDEN" && message == "Sync server stopped."
                        ),
                        "{result:?}"
                    );
                    let mut probe = args;
                    probe["seen"] = json!("previous-process");
                    let reply = within(2, dispatch_wait(&server, probe)).await.unwrap();
                    assert_eq!(reply["changed"], true);
                }
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wait_rejects_extra_fields_foreign_links_and_unbounded_cursors() {
    within(15, async {
        let (_server, client, mut args) = wait_fixture().await;
        for (key, value) in [
            ("from", "foreign".to_owned()),
            ("seen", "x".repeat(129)),
            ("ops", "".to_owned()),
        ] {
            let mut invalid = args.clone();
            invalid[key] = json!(value);
            assert!(client.call_tool("device_sync_peer", invalid).await.is_err());
        }
        args["seen"] = json!("previous-process");
        let reply = client.call_tool("device_sync_peer", args).await.unwrap();
        assert_eq!(reply["changed"], true);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_awake_hub_relays_an_edit_without_manual_sync_or_a_timer() {
    within(60, async {
        let (a, hub, b) = (
            node("Writer", false).await,
            node("Hub", true).await,
            node("Reader", false).await,
        );
        for peer in [&a, &b] {
            peer.pair_to(&hub, Tier::Manage);
            join(peer, &hub, all()).await;
        }
        sync_all(&[&a, &b]).await;
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        within(2, async {
            let id = a.store().create_collection("Relayed").unwrap().id;
            for peer in [&hub, &b] {
                while !peer
                    .store()
                    .list_collections()
                    .unwrap()
                    .iter()
                    .any(|c| c.id == id)
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        })
        .await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_batch_does_not_hold_the_other_exchange() {
    within(60, async {
        let (a, slow, quick) = (
            node("Writer", false).await,
            node("A slow", false).await,
            node("Z quick", false).await,
        );
        let (dir, token) = a.pair_to_with_token(&slow, Tier::Manage);
        join(&a, &slow, all()).await;
        a.pair_to(&quick, Tier::Manage);
        join(&a, &quick, all()).await;
        let mut proxy = relay(&slow, &token).await;
        dial_through(&a, &dir, &proxy.address);
        proxy.hold.send_replace(true);
        let id = a.store().create_collection("Independent").unwrap().id;
        let sync = a.sync();
        let run = tokio::spawn(async move { sync.sync_now(None).await });
        within(8, proxy.holding.wait_for(|n| *n > 0)).await.unwrap();
        within(8, async {
            while !quick
                .store()
                .list_collections()
                .unwrap()
                .iter()
                .any(|c| c.id == id)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(!run.is_finished());
        proxy.hold.send_replace(false);
        run.await.unwrap().unwrap();
    })
    .await;
}

// A restartable initiator without a background collector or scheduler.
fn manual_initiator() -> (
    Arc<StoredPeerDirectory>,
    impl Fn() -> (Arc<burrata_store::storage::Store>, Arc<DeviceSyncService>),
) {
    use burrata_daemon::sync_peers::CredentialSecrets;
    use burrata_service::device_sync::connections::NoConnections;
    use burrata_store::{hooks::NoopStoreHooks, storage::Store};

    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeyring::default());
    let directory = Arc::new(StoredPeerDirectory::new(dir.path(), keys.clone()));
    let peers = directory.clone();
    let open = move || {
        let store = Arc::new(
            Store::open(&dir.path().join("local.sqlite"), Arc::new(NoopStoreHooks)).unwrap(),
        );
        let sync = DeviceSyncService::new(
            store.clone(),
            peers.clone(),
            Arc::new(CredentialSecrets(keys.clone())),
            Arc::new(NoConnections),
            "Local",
            false,
        );
        (store, sync)
    };
    (directory, open)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn received_removal_stops_a_concurrent_upload_and_its_queued_resume() {
    within(60, async {
        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let phone = node("Phone", false).await;
        let owner = node("Owner", false).await;
        let mut proxies = Vec::new();
        for peer in [&phone, &owner] {
            let (_, token) = peer.daemon.devices.create("Local", Tier::Manage).unwrap();
            let proxy = relay(peer, &token).await;
            directory
                .add(&peer.name, &proxy.address, None, &token)
                .unwrap();
            join_service(&sync, peer, json!(["library"])).await;
            proxies.push(proxy);
        }
        sync.sync_now(None).await.unwrap();
        let id = phone.sync().device_id().unwrap();
        let local = sync.device_id().unwrap();
        owner.sync().remove_device(&id).await.unwrap();
        assert!(!store.sync_device_removed(&id).unwrap());
        let private = store.create_collection("Private").unwrap().id;
        let before = store.sync_peer(&id).unwrap().unwrap().vv;
        for proxy in &proxies {
            proxy.asked.lock().unwrap().clear();
            proxy.hold.send_replace(true);
        }
        let run = tokio::spawn({
            let sync = sync.clone();
            async move { sync.sync_now(None).await }
        });
        for proxy in &mut proxies {
            proxy.holding.wait_for(|n| *n > 0).await.unwrap();
        }
        let receipts = phone.store().sync_vv_for(&local).unwrap();
        {
            let queued = sync.sync_now(Some(&id));
            tokio::pin!(queued);
            assert!(futures_util::poll!(&mut queued).is_pending());
            // Only the owner's reply can arrive. Release the phone as soon as
            // the signed certificate commits, without waiting for enforcement.
            proxies[1].hold.send_replace(false);
            while store.sync_record("device_removal", &id).unwrap().is_none() {
                tokio::task::yield_now().await;
            }
            proxies[0].hold.send_replace(false);
            run.await.unwrap().unwrap();
            let cancelled = queued.await.unwrap();
            assert_eq!(
                cancelled["peers"][0]["error"],
                "Sync with this device was stopped."
            );
        }
        assert_eq!(
            proxies[0]
                .asked
                .lock()
                .unwrap()
                .iter()
                .filter(|op| op.as_str() == "exchange_v4")
                .count(),
            1
        );
        assert_eq!(phone.store().sync_vv_for(&local).unwrap(), receipts);
        assert!(phone
            .store()
            .sync_record("playlist", &private)
            .unwrap()
            .is_none());
        assert!(owner
            .store()
            .sync_record("playlist", &private)
            .unwrap()
            .is_some());
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().vv, before);
        drop((store, sync));
        let (store, _sync) = open();
        assert!(store.sync_device_removed(&id).unwrap());
        assert_eq!(store.sync_peer(&id).unwrap().unwrap().state, "stopped");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_peer_collects_a_local_rename_before_merging_an_older_one() {
    use burrata_store::storage::Store;

    within(60, async {
        let (directory, open) = manual_initiator();
        let (store, sync) = open();
        let id = store.create_collection("Original").unwrap().id;
        let in_flight = store.create_collection("Second").unwrap().id;
        let a = node("A", false).await;
        let b = node("B", false).await;
        let queued = node("C", false).await;
        let mut proxies = Vec::new();
        for peer in [&a, &b, &queued] {
            let (_, token) = peer.daemon.devices.create("Local", Tier::Manage).unwrap();
            let proxy = relay(peer, &token).await;
            directory
                .add(&peer.name, &proxy.address, None, &token)
                .unwrap();
            join_service(&sync, peer, json!(["library"])).await;
            proxies.push(proxy);
        }
        sync.sync_now(None).await.unwrap();
        b.store().rename_collection(&in_flight, "Older B").unwrap();
        b.store().sync_collect().unwrap();
        let older = b
            .store()
            .sync_record("playlist", &in_flight)
            .unwrap()
            .unwrap();
        assert_eq!(older.1["name"], "Older B");
        assert!(
            older.0
                > store
                    .sync_record("playlist", &in_flight)
                    .unwrap()
                    .unwrap()
                    .0
        );
        queued.store().rename_collection(&id, "Earlier").unwrap();
        queued.store().sync_collect().unwrap();
        let record = |s: &Store| s.sync_record("playlist", &id).unwrap().unwrap();
        assert_eq!(record(&queued.store()).1["name"], "Earlier");
        assert!(record(&queued.store()).0 > record(&store).0);

        // Links are admitted in name order. Hold both permits after selection.
        for proxy in &proxies {
            proxy.hold.send_replace(true);
        }
        proxies[2].asked.lock().unwrap().clear();
        let run = tokio::spawn({
            let sync = sync.clone();
            async move { sync.sync_now(None).await }
        });
        for proxy in &mut proxies[..2] {
            within(8, proxy.holding.wait_for(|n| *n > 0)).await.unwrap();
        }
        assert!(proxies[2].asked.lock().unwrap().is_empty());
        assert_eq!(record(&store).1["name"], "Original");
        // A new list still needs collection by C even though renames of
        // existing lists now publish in the edit transaction.
        let fresh = store.create_collection("Just created").unwrap().id;
        assert!(store.sync_record("playlist", &fresh).unwrap().is_none());
        store.rename_collection(&id, "Latest").unwrap();
        store.rename_collection(&in_flight, "Latest B").unwrap();
        let check_b = |s: &Store| {
            assert_eq!(
                s.sync_record("playlist", &in_flight).unwrap().unwrap().1["name"],
                "Latest B"
            );
            assert!(s
                .list_collections()
                .unwrap()
                .iter()
                .any(|c| c.id == in_flight && c.name == "Latest B"));
        };
        check_b(&store);
        // B has already selected its earlier rename. It must finish before C
        // can collect, while A's reply stays held.
        proxies[1].hold.send_replace(false);
        within(8, proxies[2].holding.wait_for(|n| *n > 0))
            .await
            .unwrap();
        // C's first collection has run, but its reply cannot yet merge.
        assert!(store.sync_record("playlist", &fresh).unwrap().is_some());
        assert_eq!(record(&store).1["name"], "Latest");
        check_b(&store);
        for proxy in &proxies {
            proxy.hold.send_replace(false);
        }
        let report = run.await.unwrap().unwrap();
        assert_eq!(report["peers"][2]["ok"], true, "{report}");
        assert_eq!(report["peers"][1]["ok"], true, "{report}");
        let check = |s: &Store| {
            check_b(s);
            assert_eq!(record(s).1["name"], "Latest");
            assert!(s
                .list_collections()
                .unwrap()
                .iter()
                .any(|c| c.id == id && c.name == "Latest"));
        };
        check(&store);
        check(&queued.store());
        drop(sync);
        drop(store);
        let (store, sync) = open();
        check(&store);
        for _ in 0..2 {
            sync.sync_now(None).await.unwrap();
        }
        for peer in [&a, &b, &queued] {
            check(&peer.store());
        }
        check(&store);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_v4_peer_without_wait_still_gets_local_edits() {
    within(40, async {
        let (a, b) = (node("Writer", false).await, node("Old", false).await);
        let (dir, token) = a.pair_to_with_token(&b, Tier::Manage);
        let proxy = relay_version(&b, &token, true, "exchange_v4").await;
        dial_through(&a, &dir, &proxy.address);
        join(&a, &b, all()).await;
        let id = a.store().create_collection("For old device").unwrap().id;
        within(5, async {
            while !b
                .store()
                .list_collections()
                .unwrap()
                .iter()
                .any(|c| c.id == id)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        let back = b.store().create_collection("From old device").unwrap().id;
        a.sync().sync_now(None).await.unwrap();
        assert!(a
            .store()
            .list_collections()
            .unwrap()
            .iter()
            .any(|c| c.id == back));
        let calls = proxy.asked.lock().unwrap();
        assert!(calls.iter().any(|op| op == "exchange_v4"));
        assert!(
            !calls
                .iter()
                .any(|op| matches!(op.as_str(), "wait" | "beats")),
            "{calls:?}"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_v4_initiator_exchanges_edits_in_one_ordinary_call() {
    within(30, async {
        let (old, server) = (node("Old", false).await, node("Server", true).await);
        let from = old.sync().device_id().unwrap();
        let to = server.sync().device_id().unwrap();
        let (info, token) = server.daemon.devices.create("Old", Tier::Manage).unwrap();
        let categories = cats(all());
        server
            .store()
            .sync_peer_activate(&from, "Old", &categories, "responder")
            .unwrap();
        server
            .store()
            .sync_set_meta(&format!("link:{from}"), &info.id)
            .unwrap();
        let sent = old.store().create_collection("Sent").unwrap().id;
        let back = server.store().create_collection("Back").unwrap().id;
        let store = old.store();
        store.sync_collect().unwrap();
        let (ops, more) = store
            .sync_ops_for_peer(&to, &Default::default(), &categories, 500)
            .unwrap();
        assert!(!more);
        let mut vv = store.sync_vv_for(&to).unwrap();
        vv.insert("@library-enabled".into(), "~1".into());
        vv.insert("@connections-enabled".into(), "~1".into());
        // 72201631 sends no "more" and reads only the ordinary v4 reply.
        let reply = remote_client(&server, &token)
            .call_tool(
                "device_sync_peer",
                json!({
                    "op":"exchange_v4","protocol":4,"from":from,"vv":vv,"ops":ops,"continue":false
                }),
            )
            .await
            .unwrap();
        assert_eq!(reply["protocol"], 4);
        assert!(reply["vv"].is_object());
        assert_eq!(reply["more"], false);
        let incoming: Vec<burrata_store::storage::device_sync::SyncOp> =
            serde_json::from_value(reply["ops"].clone()).unwrap();
        store
            .sync_apply_peer_with(&to, true, &incoming, &categories, false)
            .unwrap();
        assert!(server
            .store()
            .list_collections()
            .unwrap()
            .iter()
            .any(|c| c.id == sent));
        assert!(store
            .list_collections()
            .unwrap()
            .iter()
            .any(|c| c.id == back));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_wait_limit_leaves_room_for_normal_calls() {
    within(40, async {
        let server = node("Server", true).await;
        let mut held = Vec::new();
        for n in 0..32 {
            let (client, args) =
                wait_link(&server, &format!("link-{n}"), &format!("Reader{n}")).await;
            held.push(tokio::spawn(async move {
                client.call_tool("device_sync_peer", args).await
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        // This includes an ordinary exchange while all wait slots are in use.
        let (client, args) = within(5, wait_link(&server, "extra", "Extra")).await;
        let err = within(3, client.call_tool("device_sync_peer", args))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("busy"), "{err}");
        assert!(held.iter().all(|task| !task.is_finished()));
        server.daemon.request_shutdown();
        for task in held {
            assert!(task.await.unwrap().is_err());
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_final_page_cannot_hide_entries_past_the_first_deadline() {
    within(30, async {
        let (sender, server) = (node("Writer", false).await, node("Server", true).await);
        let id = sender.sync().device_id().unwrap();
        let (client, _) = wait_link(&server, &id, "Writer").await;
        let store = sender.store();
        let pid = store.create_collection("Deferred").unwrap().id;
        store
            .replace_playlist_entries(&pid, &[sender.track("a"), sender.track("a")])
            .unwrap();
        store.sync_collect().unwrap();
        let (ops, more) = store
            .sync_ops_for(&Default::default(), &cats(all()), 500)
            .unwrap();
        assert!(!more);
        let page = json!({"op":"exchange_v4","protocol":4,"from":id,"continue":true,"more":true,
            "vv":{"@library-enabled":"~1"},"ops":ops});
        client
            .call_tool("device_sync_peer", page.clone())
            .await
            .unwrap();
        let deadline = server.store().sync_next_rebuild().unwrap();
        assert!(server.playlist_ids(&pid).is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        client.call_tool("device_sync_peer", page).await.unwrap();
        assert_eq!(server.store().sync_next_rebuild(), Some(deadline));
        within(5, async {
            while server.playlist_ids(&pid).len() != 2 {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(server
            .store()
            .sync_meta(&format!("unmat:entries|{pid}"))
            .unwrap()
            .is_none());
    })
    .await;
}
