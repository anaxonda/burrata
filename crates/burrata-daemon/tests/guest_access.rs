//! Guest listening end to end on the embedded server: per-guest permission switches enforced
//! server-side on tools, results and streams.
#![cfg(not(windows))]
#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, EmbeddedHost, InviteRequest},
    start,
    web::{Role, UiAssets},
    DaemonConfig, RunningDaemon,
};
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};

/// The "host": a standalone daemon used only as a source of services (its
/// own listener is never used), standing in for the desktop's ServiceCtx.
async fn host_services(dir: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    config.remote_manage = true;
    start(config).await.unwrap()
}

struct Assets;
impl UiAssets for Assets {
    fn get(&self, path: &str) -> Option<Vec<u8>> {
        match path {
            "/index.html" => Some(b"<html><body>embedded ui</body></html>".to_vec()),
            "/assets/app.js" => Some(b"console.log(1)".to_vec()),
            _ => None,
        }
    }
}

fn config(dir: &Path) -> EmbeddedConfig {
    let mut config = EmbeddedConfig::new(dir.to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.tls_sans.push("share.example".into());
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    config.ui_assets = Some(Arc::new(Assets));
    config
}

async fn share(source: &RunningDaemon, dir: &Path) -> Result<EmbeddedHost, String> {
    start_embedded(source.service.ctx.clone(), source.bus.clone(), config(dir)).await
}

fn client(share_dir: &Path) -> Client {
    let pem = std::fs::read(share_dir.join("tls/cert.pem")).unwrap();
    Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

fn base(host: &EmbeddedHost) -> String {
    format!("https://127.0.0.1:{}", host.addr().port())
}

async fn redeem(host: &EmbeddedHost, http: &Client, request: InviteRequest) -> (Value, String) {
    let invite = host.invite(request).unwrap();
    let response = http
        .post(format!("{}/v1/pair/device", base(host)))
        .json(&json!({"code": invite["code"], "name": "test device"}))
        .send()
        .await
        .unwrap();
    (invite, response.text().await.unwrap())
}

async fn owner_token(host: &EmbeddedHost, http: &Client) -> String {
    let (_, body) = redeem(
        host,
        http,
        InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        },
    )
    .await;
    serde_json::from_str::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn call(http: &Client, host: &EmbeddedHost, token: &str, name: &str, args: Value) -> Value {
    http.post(format!("{}/v1/call", base(host)))
        .bearer_auth(token)
        .json(&json!({"name": name, "arguments": args}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn seed(source: &RunningDaemon, dir: &Path, name: &str, explicit: bool) -> String {
    let path = dir.join(format!("{name}.wav"));
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36u32 + 16000).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 1, 0]);
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.resize(44 + 16000, 0);
    std::fs::write(&path, bytes).unwrap();
    let id = format!("local:{name}");
    let track = Track {
        id: id.clone(),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(1.0),
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
        provenance: if explicit {
            json!({"spotify": {"explicit": true}})
        } else {
            Value::Null
        },
        ..Default::default()
    };
    source
        .service
        .ctx
        .store
        .save_asset(&LocalAsset {
            id: format!("asset-{name}"),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: format!("hash-{name}"),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track,
        })
        .unwrap();
    id
}

struct Net<'a> {
    host: &'a EmbeddedHost,
    http: Client,
}

impl Net<'_> {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", base(self.host))
    }

    /// Join (or try to join) a party with its code; returns (status, body, cookie).
    async fn join(&self, code: &str, name: &str, client: &str) -> (u16, Value, String) {
        let response = self
            .http
            .post(self.url("/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", base(self.host))
            .json(&json!({"code": code, "name": name, "client": client}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let cookie = response
            .headers()
            .get("set-cookie")
            .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned())
            .unwrap_or_default();
        (status, response.json().await.unwrap_or(Value::Null), cookie)
    }

    /// A tool call with a browser session cookie: (http status, body).
    async fn cookie_call(&self, cookie: &str, name: &str, args: Value) -> (u16, Value) {
        let response = self
            .http
            .post(self.url("/v1/call"))
            .header("x-burrata-request", "1")
            .header("origin", base(self.host))
            .header("cookie", cookie)
            .json(&json!({"name": name, "arguments": args}))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn owner(&self, token: &str, name: &str, args: Value) -> Value {
        call(&self.http, self.host, token, name, args).await
    }
}

fn result(reply: &Value) -> &Value {
    assert_eq!(reply["isError"], false, "{reply}");
    &reply["structuredContent"]["result"]
}

fn refused(status: u16, body: &Value) -> bool {
    status >= 400 || body["isError"] == true || body["ok"] == false
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permissioned_guest_reaches_only_what_its_switches_allow() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let shared_track = seed(&source, &media, "shared", false);
    let hidden_track = seed(&source, &media, "hidden", false);

    let mut ids = std::collections::HashMap::new();
    for (name, track) in [("Shared", &shared_track), ("Hidden", &hidden_track)] {
        let created = net
            .owner(&owner, "create_playlist", json!({"name": name}))
            .await;
        assert_eq!(created["isError"], false, "{created}");
        let id = result(&created)["playlistId"]
            .as_str()
            .expect("playlistId")
            .to_owned();
        let added = net
            .owner(
                &owner,
                "add_tracks_to_playlist",
                json!({"playlistId": id, "trackIds": [track]}),
            )
            .await;
        assert_eq!(added["isError"], false, "{added}");
        ids.insert(name, id);
    }

    // The host sets what new guests start with: only the Shared playlist is visible.
    let policy = json!({"library": {"mode": "selected", "playlists": [ids["Shared"]]}});
    let set = net
        .owner(&owner, "set_guest_access", json!({"permissions": policy}))
        .await;
    assert_eq!(set["isError"], false, "{set}");
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Ann", "web")
        .await;
    assert_eq!(status, 200);

    // Library: only the selected playlist, by id.
    let (_, listed) = net
        .cookie_call(&cookie, "list_playlists", json!({"limit": 1}))
        .await;
    let (_, sidebar) = net
        .cookie_call(&cookie, "list_collections", json!({}))
        .await;
    assert_eq!(result(&sidebar).as_array().unwrap().len(), 1);
    assert_eq!(result(&sidebar)[0]["id"], ids["Shared"]);
    assert_eq!(result(&listed)["total"], 1);
    assert_eq!(result(&listed)["hasMore"], false);

    let names: Vec<_> = result(&listed)["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"))
        .iter()
        .map(|item| item["playlist"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, vec!["Shared".to_owned()]);
    let (status, body) = net
        .cookie_call(
            &cookie,
            "get_playlist",
            json!({"playlistId": ids["Shared"]}),
        )
        .await;
    assert!(!refused(status, &body), "{body}");
    let (status, body) = net
        .cookie_call(
            &cookie,
            "get_playlist",
            json!({"playlistId": ids["Hidden"]}),
        )
        .await;
    assert!(refused(status, &body), "a hidden playlist: {body}");
    let (status, body) = net.cookie_call(&cookie, "list_tracks", json!({})).await;
    assert!(
        refused(status, &body),
        "the whole library stays closed: {body}"
    );

    // A guest can read its own switches (and only its own).
    let (status, body) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    assert!(!refused(status, &body), "{body}");
    assert!(body.to_string().contains("\"guest\""), "{body}");

    // Never reachable: owner routes, accounts, history, other guests, deletion.
    for tool in [
        "get_network_share",
        "set_network_share",
        "revoke_paired_device",
        "get_guest_access",
        "set_guest_access",
        "list_playback_history",
        "get_connections",
        "remove_playlist_entries",
        "start_device_sync",
    ] {
        let (status, body) = net
            .cookie_call(
                &cookie,
                tool,
                json!({"playlistId": ids["Shared"], "deviceId": "x", "permissions": {}}),
            )
            .await;
        assert!(refused(status, &body), "{tool}: {body}");
    }
    // Playback, search, editing and server downloads are switched off.
    for tool in [
        "playback_state",
        "queue_tracks",
        "playback_command",
        "search_source",
        "add_tracks_to_playlist",
        "download_on_server",
    ] {
        let (status, body) = net
            .cookie_call(
                &cookie,
                tool,
                json!({"playlistId": ids["Shared"], "trackIds": [hidden_track]}),
            )
            .await;
        assert!(refused(status, &body), "{tool}: {body}");
    }

    // Streaming follows the library switch; keeping a copy needs its own switch.
    let stream = |id: &str, download: bool| {
        let url = net.url(&format!(
            "/v1/stream/{}{}",
            id.replace(':', "%3A"),
            if download { "/download" } else { "" }
        ));
        let request = net
            .http
            .get(url)
            .header("cookie", cookie.clone())
            .header("origin", base(&host));
        async move { request.send().await.unwrap().status().as_u16() }
    };
    let signed: Value = net
        .http
        .post(net.url("/v1/stream/sign"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .header("cookie", &cookie)
        .json(&json!({"trackId":shared_track}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(signed["url"].is_string());
    assert!(signed.get("downloadUrl").is_none());
    assert_eq!(stream(&hidden_track, false).await, 403);
    assert_ne!(stream(&shared_track, false).await, 403);
    assert_eq!(
        stream(&shared_track, true).await,
        403,
        "save to their device is off"
    );

    // The host flips switches for this one guest; enforcement follows at once.
    let invalid_place = json!({"areaMbid":"invalid-fixture-area"});
    let (_, blocked) = net
        .cookie_call(&cookie, "list_artists_by_area", invalid_place.clone())
        .await;
    assert_eq!(
        blocked["structuredContent"]["error"]["code"],
        "TOKEN_SCOPE_DENIED"
    );
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let guest = result(&access)["guests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["permissions"].is_object())
        .expect("the guest carries the policy")
        .clone();
    let guest_id = guest["id"].as_str().unwrap();
    let mut permissions = guest["permissions"].clone();
    permissions["saveToDevice"] = json!(true);
    permissions["searchOnline"] = json!(true);
    permissions["playback"] = json!("full");
    let set = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"guestId": guest_id, "permissions": permissions}),
        )
        .await;
    assert_eq!(set["isError"], false, "{set}");
    let (_, allowed) = net
        .cookie_call(&cookie, "list_artists_by_area", invalid_place)
        .await;
    assert_eq!(
        allowed["structuredContent"]["error"]["code"],
        "INVALID_ARGUMENT"
    );
    let (_, private) = net
        .cookie_call(
            &cookie,
            "library_artists_by_area",
            json!({
                "areaMbid":"00000000-0000-4000-8000-000000000081",
                "artistMbids":["00000000-0000-4000-8000-000000000084"]
            }),
        )
        .await;
    assert_eq!(
        private["structuredContent"]["error"]["code"],
        "TOKEN_SCOPE_DENIED"
    );
    assert_ne!(stream(&shared_track, true).await, 403);
    assert_eq!(
        stream(&hidden_track, true).await,
        403,
        "still not the hidden playlist"
    );
    let (status, body) = net.cookie_call(&cookie, "playback_state", json!({})).await;
    assert!(!refused(status, &body), "{body}");
    let (status, body) = net
        .cookie_call(
            &cookie,
            "playback_command",
            json!({"command": {"action": "pause"}}),
        )
        .await;
    assert!(
        refused(status, &body),
        "stored full grant cannot pause: {body}"
    );
    let (status, body) = net
        .cookie_call(&cookie, "queue_tracks", json!({"trackIds": [shared_track]}))
        .await;
    assert!(refused(status, &body), "stored grant cannot queue: {body}");
    let (status, body) = net
        .cookie_call(
            &cookie,
            "search_source",
            json!({"query": "x", "kinds": ["track"], "sourceIds": ["library"]}),
        )
        .await;
    assert!(
        refused(status, &body),
        "the library source needs the whole library: {body}"
    );

    // "Ask guests for a code": the code-free way in closes, the code still works.
    let open_join = || async {
        net.http
            .post(net.url("/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", base(net.host))
            .json(&json!({"guest": true, "name": "Bob", "client": "web"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };
    host.invite(InviteRequest {
        role: Role::Guest,
        ttl: None,
        network_wide: Some(true),
    })
    .unwrap();
    assert_eq!(open_join().await, 200, "an open link needs no code");
    let ask = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"permissions": {"requireCode": true}}),
        )
        .await;
    assert_eq!(ask["isError"], false, "{ask}");
    assert_eq!(open_join().await, 401, "a code is now required");
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, _) = net
        .join(invite["code"].as_str().unwrap(), "Cy", "web")
        .await;
    assert_eq!(status, 200, "the code still works");

    // Saving a playlist on the host needs its own switch, then covers only that playlist.
    let (status, body) = net
        .cookie_call(&cookie, "create_playlist", json!({"name": "Guest made"}))
        .await;
    assert!(refused(status, &body), "saving is off: {body}");
    permissions["savePlaylistsOnServer"] = json!(true);
    let set = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"guestId": guest_id, "permissions": permissions}),
        )
        .await;
    assert_eq!(set["isError"], false, "{set}");
    let (status, body) = net
        .cookie_call(&cookie, "create_playlist", json!({"name": "Guest made"}))
        .await;
    assert!(!refused(status, &body), "{body}");
    let made = result(&body)["playlistId"].as_str().unwrap().to_string();
    let (status, body) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId": made, "trackIds": [shared_track]}),
        )
        .await;
    assert!(!refused(status, &body), "their own saved playlist: {body}");
    let (status, body) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId": ids["Hidden"], "trackIds": [shared_track]}),
        )
        .await;
    assert!(refused(status, &body), "not someone else's: {body}");

    // Give lasting access: the guest becomes a device under a real name.
    let promoted = net
        .owner(
            &owner,
            "give_guest_lasting_access",
            json!({"guestId": guest_id, "name": "Ann's phone"}),
        )
        .await;
    assert_eq!(promoted["isError"], false, "{promoted}");
    let after = net.owner(&owner, "get_guest_access", json!({})).await;
    assert!(result(&after)["guests"]
        .as_array()
        .unwrap()
        .iter()
        .all(|g| g["id"] != guest_id));
    let shared = net.owner(&owner, "get_network_share", json!({})).await;
    assert!(result(&shared)["clients"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "Ann's phone" && c["guest"] == false));
}

#[tokio::test(flavor = "multi_thread")]
async fn permanent_guest_entry_requires_its_own_code_and_closes_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let pair = |code: Option<String>| {
        net.http
            .post(net.url("/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
            .json(&json!({"guest_entry": true, "code": code}))
            .send()
    };
    assert_eq!(pair(None).await.unwrap().status().as_u16(), 401);
    let permissions = json!({"requireCode": true});
    let started = net
        .owner(
            &owner,
            "set_guest_access",
            json!({
                "permissions": permissions,
                "admission": "start",
            }),
        )
        .await;
    assert_eq!(started["isError"], false, "{started}");
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    let code = access["admission"]["code"].as_str().unwrap().to_owned();
    let link = access["link"].as_str().unwrap().to_owned();
    assert!(link.ends_with("/#guest"));
    assert!(!link.contains(&code));
    assert_eq!(pair(None).await.unwrap().status().as_u16(), 401);
    let joined = pair(Some(code.clone())).await.unwrap();
    assert_eq!(joined.status().as_u16(), 200);
    let cookie = joined
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let (_, me) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(result(&me)["permissions"]["library"]["mode"], "none");
    let guest_expiry = result(&me)["expiresAt"].as_i64().unwrap();
    let admission_expiry = access["admission"]["expiresAt"].as_i64().unwrap();
    assert!(guest_expiry.abs_diff(admission_expiry) <= 1);
    let stopped = net
        .owner(
            &owner,
            "set_guest_access",
            json!({
                "permissions": permissions,
                "admission": "stop",
            }),
        )
        .await;
    assert_eq!(stopped["isError"], false, "{stopped}");
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    assert_eq!(result(&access)["link"], link);
    assert!(result(&access)["admission"].is_null());
    let (status, closed) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(status, 403);
    assert_eq!(
        closed["structuredContent"]["error"]["code"],
        "GUEST_SHARING_CLOSED"
    );
    assert_eq!(pair(Some(code)).await.unwrap().status().as_u16(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_admission_restart_preference_is_persisted_and_stop_wins() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let permissions = json!({"requireCode": true, "duration": "oneHour"});

    // The default is not to resume an active admission after reopening this profile.
    let started = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"permissions": permissions, "admission": "start"}),
        )
        .await;
    result(&started);
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], false);
    let default_code = access["admission"]["code"].as_str().unwrap().to_owned();
    let joined = net
        .http
        .post(net.url("/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest_entry":true,"code":default_code}))
        .send()
        .await
        .unwrap();
    let cookie = joined.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let (_, before) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    result(&before);
    drop(net);
    host.stop().await;

    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], false);
    assert!(
        access["admission"].is_null(),
        "default admission resumed: {access}"
    );
    let closed = net
        .http
        .post(net.url("/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest_entry": true, "code": default_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(closed.status().as_u16(), 401);

    for name in ["get_my_permissions", "search_source"] {
        let (status, closed) = net.cookie_call(&cookie, name, json!({})).await;
        assert_eq!(status, 403, "{closed}");
        assert_eq!(
            closed["structuredContent"]["error"]["code"],
            "GUEST_SHARING_CLOSED"
        );
    }
    // Opt in through the public tool API; reopening must retain both code and deadline.
    let started = net
        .owner(
            &owner,
            "set_guest_access",
            json!({
                "permissions": permissions,
                "resumeAfterRestart": true,
                "admission": "start"
            }),
        )
        .await;
    result(&started);
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], true);
    let (_, after) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(result(&before), result(&after));
    let resume_code = access["admission"]["code"].as_str().unwrap().to_owned();
    // What the host hands out, and the port it listens on, as a guest would bookmark them.
    let port = host.addr().port();
    let link = access["link"].clone();
    let deadline = access["admission"]["expiresAt"].as_u64().unwrap();
    drop(net);
    host.stop().await;

    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    // A host starts again on the port it remembered.
    managed.port = port;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    // The link is there once the certificate is ready, a moment after the start.
    let mut access = net.owner(&owner, "get_guest_access", json!({})).await;
    for _ in 0..100 {
        if result(&access)["link"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        access = net.owner(&owner, "get_guest_access", json!({})).await;
    }
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], true);
    assert_eq!(access["admission"]["code"], resume_code);
    assert_eq!(access["admission"]["expiresAt"], deadline);
    assert_eq!(host.addr().port(), port, "the port moved");
    assert!(link.is_string(), "no guest link: {access}");
    assert_eq!(access["link"], link, "the guest link changed");
    // The guest page is served again, and the guest who was signed in still is.
    let page = net.http.get(net.url("/")).send().await.unwrap();
    assert_eq!(page.status().as_u16(), 200);
    let (_, still) = net
        .cookie_call(&cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(result(&before), result(&still));
    let admitted = net
        .http
        .post(net.url("/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest_entry": true, "code": resume_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        admitted.status().as_u16(),
        200,
        "the same code remains valid"
    );

    // Explicit stop is durable and does not clear the enabled resume preference.
    let stopped = net
        .owner(
            &owner,
            "set_guest_access",
            json!({
                "permissions": permissions,
                "admission": "stop"
            }),
        )
        .await;
    result(&stopped);
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], true);
    assert!(access["admission"].is_null());
    drop(net);
    host.stop().await;

    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let access = result(&access);
    assert_eq!(access["resumeAfterRestart"], true);
    assert!(
        access["admission"].is_null(),
        "explicit stop was undone: {access}"
    );
    let closed = net
        .http
        .post(net.url("/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest_entry": true, "code": resume_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(closed.status().as_u16(), 401);
    drop(net);
    host.stop().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scoped_guest_playlist_authorizes_only_its_members_and_revokes_signed_links() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let shared = seed(&source, dir.path(), "shared", false);
    let hidden = seed(&source, dir.path(), "hidden", false);
    let created = net
        .owner(&owner, "create_playlist", json!({"name":"Shared"}))
        .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap();
    let added = net
        .owner(
            &owner,
            "add_tracks_to_playlist",
            json!({"playlistId":playlist,"trackIds":[&shared]}),
        )
        .await;
    result(&added);
    let updated = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"permissions":{
                "exportPlaylists":true,
                "savePlaylistsOnServer":true,
                "editPlaylists":{"mode":"selected","playlists":["missing-playlist"]},
                "libraryAccess":{"playlists":{"mode":"selected","playlists":[playlist]}}
            }}),
        )
        .await;
    result(&updated);
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Scoped Guest", "web")
        .await;
    assert_eq!(status, 200);
    let (_, lists) = net
        .cookie_call(&cookie, "list_collections", json!({}))
        .await;
    assert_eq!(result(&lists).as_array().unwrap().len(), 1);
    assert_eq!(result(&lists)[0]["id"], playlist);
    // Sections and renamed titles of playlists that are not shared stay with the host.
    let private = net
        .owner(&owner, "create_playlist", json!({"name":"Kept back"}))
        .await;
    let private = result(&private)["playlistId"].as_str().unwrap();
    let mut layout = json!({"sections":[{"id":"s1","name":"Open section"},
        {"id":"s2","name":"Secret section"}],"assignments":{},"names":{}});
    layout["assignments"][playlist] = json!("s1");
    layout["assignments"][private] = json!("s2");
    layout["names"][private] = json!("Secret title");
    result(
        &net.owner(&owner, "save_sidebar_layout", json!({ "layout": layout }))
            .await,
    );
    let (_, seen) = net
        .cookie_call(&cookie, "get_sidebar_layout", json!({}))
        .await;
    let seen = result(&seen).to_string();
    assert!(seen.contains("Open section"), "{seen}");
    assert!(
        !seen.contains("Secret") && !seen.contains(private),
        "{seen}"
    );
    let owned = net.owner(&owner, "get_sidebar_layout", json!({})).await;
    assert!(result(&owned).to_string().contains("Secret title"));
    let page = json!({"view":"collection","collectionId":playlist});
    let (_, rows) = net
        .cookie_call(&cookie, "ui_list_tracks_page", page.clone())
        .await;
    assert_eq!(result(&rows)["total"], 1);
    assert!(result(&rows)["sortAvailability"].is_null());
    for (key, value) in [
        ("availability", "local"),
        ("sortField", "bpm"),
        ("provider", "local"),
    ] {
        let mut args = page.clone();
        args[key] = json!(value);
        let (status, body) = net.cookie_call(&cookie, "ui_list_tracks_page", args).await;
        assert!(refused(status, &body), "{key}={value}");
    }
    let (status, songs) = net
        .cookie_call(&cookie, "list_tracks_page", json!({"view":"library"}))
        .await;
    assert!(refused(status, &songs));
    let (_, exported) = net
        .cookie_call(
            &cookie,
            "render_portable_playlist_export",
            json!({"collectionId":playlist,"options":{"includeMediaLinks":true}}),
        )
        .await;
    let text = result(&exported)["text"].as_str().unwrap();
    assert!(text.contains("Fixture shared"));
    assert!(!text.contains("shared.wav"));
    let (status, mirror) = net
        .cookie_call(
            &cookie,
            "render_portable_playlist_export",
            json!({"collectionId":playlist,"options":{"purpose":"mirror"}}),
        )
        .await;
    assert!(refused(status, &mirror));

    let (status, absent) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId":"missing-playlist","trackIds":[&shared]}),
        )
        .await;
    assert!(refused(status, &absent));
    let (_, created) = net
        .cookie_call(&cookie, "create_playlist", json!({"name":"Guest mix"}))
        .await;
    let own = result(&created)["playlistId"].as_str().unwrap();
    for tool in ["add_tracks_to_playlist", "append_playlist_entries"] {
        let (status, denied) = net
            .cookie_call(
                &cookie,
                tool,
                json!({"playlistId":own,"trackIds":[&shared,&hidden]}),
            )
            .await;
        assert!(
            refused(status, &denied),
            "{tool} must reject the whole batch"
        );
    }
    assert!(source
        .service
        .ctx
        .store
        .list_collections()
        .unwrap()
        .iter()
        .all(|c| c.id != own));
    let (_, added) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId":own,"trackIds":[&shared]}),
        )
        .await;
    assert_eq!(result(&added)["added"], 1);

    let (status, replay) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId":own,"trackIds":[&shared]}),
        )
        .await;
    assert!(refused(status, &replay));
    for number in 2..=21 {
        let (_, created) = net
            .cookie_call(
                &cookie,
                "create_playlist",
                json!({"name":format!("Mix {number}")}),
            )
            .await;
        let id = &result(&created)["playlistId"];
        let (_, saved) = net
            .cookie_call(
                &cookie,
                "add_tracks_to_playlist",
                json!({"playlistId":id,"trackIds":[&shared]}),
            )
            .await;
        if number <= 20 {
            assert_eq!(result(&saved)["added"], 1)
        } else {
            assert_eq!(
                saved["structuredContent"]["error"]["code"],
                "GUEST_PLAYLIST_LIMIT"
            );
        }
    }
    let (_, pending) = net
        .cookie_call(&cookie, "create_playlist", json!({"name":"Pending"}))
        .await;
    let pending_id = result(&pending)["playlistId"].as_str().unwrap();

    let sign = |track: &str| {
        net.http
            .post(net.url("/v1/stream/sign"))
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
            .header("cookie", &cookie)
            .json(&json!({"trackId": track, "probe": true}))
            .send()
    };
    assert_eq!(sign(&hidden).await.unwrap().status().as_u16(), 403);
    let response = sign(&shared).await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let signed: Value = response.json().await.unwrap();
    let signed_url = signed["url"].as_str().unwrap();
    let response = net.http.head(net.url(signed_url)).send().await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    // The converted file Safari gets is behind the same checks.
    let safari = |url: String| {
        net.http
            .get(net.url(&url))
            .header("origin", base(&host))
            .header("cookie", &cookie)
            .header("range", "bytes=0-1")
            .send()
    };
    let converted = format!("{signed_url}&format=safari");
    assert_eq!(safari(converted.clone()).await.unwrap().status(), 206);
    let denied = safari(format!("/v1/stream/{hidden}?format=safari"))
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    let (status, body) = net.cookie_call(&cookie, "browse_jellyfin", json!({})).await;
    assert!(refused(status, &body));
    let artwork_sign = net
        .http
        .post(net.url("/v1/assets/artwork/sign"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .header("cookie", &cookie)
        .json(&json!({"keys":["unshared-cache-key"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(artwork_sign.status().as_u16(), 403);

    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let id = result(&access)["guests"][0]["id"].as_str().unwrap();
    let updated = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"guestId": id, "permissions":{"libraryAccess":{}}}),
        )
        .await;
    result(&updated);
    let (status, revoked) = net
        .cookie_call(
            &cookie,
            "add_tracks_to_playlist",
            json!({"playlistId":pending_id,"trackIds":[&shared]}),
        )
        .await;
    assert!(refused(status, &revoked));
    assert!(source
        .service
        .ctx
        .store
        .list_collections()
        .unwrap()
        .iter()
        .all(|c| c.id != pending_id));

    assert_eq!(
        net.http
            .head(net.url(signed_url))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        403
    );
    // The cached conversion is no way around the revocation.
    assert_eq!(safari(converted).await.unwrap().status(), 403);
    assert_eq!(sign(&shared).await.unwrap().status().as_u16(), 403);
    let remove = json!({"playlistId":playlist,"entries":[{"trackId":shared,"ordinal":0}]});
    let undo = json!({"playlistId":playlist,"undoGuestRemoval":true});
    for enabled in [false, true, false] {
        result(&net.owner(&owner,"set_guest_access",json!({"guestId":id,"permissions":{
            "removeSongs":enabled,"editPlaylists":{"mode":"all"},"libraryAccess":{"playlists":{"mode":"all"}},
            "radioStations":{"mode":if enabled {"selected"}else{"none"},"stations":["main"]}
        }})).await);
        let (status, stations) = net
            .cookie_call(&cookie, "list_radio_stations", json!({}))
            .await;
        assert_eq!(refused(status, &stations), !enabled, "{stations}");
        if enabled {
            let rows = result(&stations)["stations"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], "shared:main");
            assert_eq!(rows[0]["streamUrl"], "");
        }
        let (status, removed) = net
            .cookie_call(&cookie, "remove_playlist_entries", remove.clone())
            .await;
        assert_eq!(refused(status, &removed), !enabled, "{removed}");
        if enabled {
            assert_eq!(result(&removed)["removed"].as_array().unwrap().len(), 1);
            assert_eq!(result(&removed)["removed"][0]["requestIndex"], 0);
            assert!(result(&removed)["removed"][0].get("trackId").is_none());
            let mut receipt = undo.clone();
            receipt["undoToken"] = result(&removed)["undoToken"].clone();
            assert!(receipt["undoToken"].is_string());
            let (_, restored) = net
                .cookie_call(&cookie, "remove_playlist_entries", receipt)
                .await;
            assert_eq!(result(&restored)["restored"], true);
            let (_, again) = net
                .cookie_call(&cookie, "remove_playlist_entries", remove.clone())
                .await;
            assert_eq!(result(&again)["removed"].as_array().unwrap().len(), 1);
        }
    }
    let (status, body) = net
        .cookie_call(&cookie, "remove_playlist_entries", undo)
        .await;
    assert!(refused(status, &body));
    let store = &source.service.ctx.store;
    store.undo_guest_removal(playlist, false).unwrap();
    assert_eq!(
        store.list_playlist_occurrences(playlist).unwrap()[0].listing_id,
        shared
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_radio_refuses_subscription_paths_and_hides_inactive_selections() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Scoped Guest", "web")
        .await;
    assert_eq!(status, 200);
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let id = result(&access)["guests"][0]["id"].as_str().unwrap();
    let url = "https://radio.example.org/live/alice/pass123/42.mp3";
    let saved = burrata_providers::radio::add_custom_radio_station(
        "Subscription".into(),
        url.into(),
        &source.service.ctx.store,
    )
    .await
    .unwrap();
    let station = saved.iter().find(|s| s.stream_url == url).unwrap();
    let selected = json!(["main", station.id]);
    let shared = format!("shared:{}", station.id);
    let track = format!("radio:{shared}");
    for mode in ["selected", "all", "none"] {
        result(
            &net.owner(
                &owner,
                "set_guest_access",
                json!({
                    "guestId":id, "permissions":{"radioStations":{"mode":mode,"stations":selected}}
                }),
            )
            .await,
        );
        let (_, me) = net
            .cookie_call(&cookie, "get_my_permissions", json!({}))
            .await;
        let visible = &result(&me)["permissions"]["radioStations"];
        assert_eq!(visible["mode"], mode);
        assert_eq!(
            visible["stations"],
            if mode == "selected" {
                selected.clone()
            } else {
                json!([])
            }
        );
        let access = net.owner(&owner, "get_guest_access", json!({})).await;
        assert_eq!(
            result(&access)["guests"][0]["permissions"]["radioStations"]["stations"],
            selected
        );
        if mode == "none" {
            continue;
        }
        let (_, listing) = net
            .cookie_call(&cookie, "list_radio_stations", json!({}))
            .await;
        let rows = result(&listing)["stations"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["id"] == "shared:main"));
        assert!(rows.iter().all(|row| row["id"] != shared));
        let (status, details) = net
            .cookie_call(&cookie, "get_station_details", json!({"stationId":shared}))
            .await;
        assert!(refused(status, &details), "{details}");
        assert!(!details.to_string().contains("pass123"));
        let sign = net
            .http
            .post(net.url("/v1/stream/sign"))
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
            .header("cookie", &cookie)
            .json(&json!({"trackId":track,"probe":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(sign.status().as_u16(), 403);
        let play = net
            .http
            .get(net.url(&format!("/v1/stream/{track}")))
            .header("origin", base(&host))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(play.status().as_u16(), 403);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn listening_guest_can_only_start_a_party_with_the_hosts_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;

    let settings = net
        .owner(
            &owner,
            "set_party_settings",
            json!({"shareLibrary": true, "autoStart": false}),
        )
        .await;
    assert_eq!(result(&settings)["settings"]["shareLibrary"], true);
    let admission = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"permissions": {}, "admission": "start"}),
        )
        .await;
    result(&admission);
    let joined = net
        .http
        .post(net.url("/v1/web/pair"))
        .header("x-burrata-request", "1")
        .header("origin", base(&host))
        .json(&json!({"guest_entry": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(joined.status().as_u16(), 200);
    let cookie = joined.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let (_, me) = net
        .cookie_call(cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(result(&me)["partyAvailable"], true);
    assert_eq!(result(&me)["partyMember"], false);
    assert_eq!(result(&me)["permissions"]["canStartParty"], false);
    let (status, body) = net.cookie_call(cookie, "party_start", json!({})).await;
    assert!(refused(status, &body), "{body}");
    assert_eq!(host.status()["party"], false);

    let guests = net.owner(&owner, "get_guest_access", json!({})).await;
    let guest_id = result(&guests)["guests"][0]["id"].as_str().unwrap();
    let change = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"guestId": guest_id, "permissions": {"canStartParty": true}}),
        )
        .await;
    assert_eq!(result(&change)["set"]["permissions"]["canStartParty"], true);
    for args in [
        json!({"shareLibrary": false}),
        json!({"settings": {"autoStart": true}}),
    ] {
        let (status, body) = net.cookie_call(cookie, "party_start", args).await;
        assert!(refused(status, &body), "{body}");
    }
    assert_eq!(host.status()["party"], false);
    for args in [json!({"client": "client-starter"}), json!({})] {
        let (_, body) = net.cookie_call(cookie, "party_start", args).await;
        assert_eq!(result(&body), &json!({"active": true}));
    }
    let party = net.owner(&owner, "get_party", json!({})).await;
    assert_eq!(result(&party)["settings"]["shareLibrary"], true);
    assert_eq!(result(&party)["settings"]["autoStart"], false);
    assert!(result(&party)["link"]["code"].is_string());
    let (_, me) = net
        .cookie_call(cookie, "get_my_permissions", json!({}))
        .await;
    assert_eq!(result(&me)["partyMember"], true);
    assert_eq!(result(&me)["kind"], "guest");
    assert_eq!(result(&me)["permissions"]["library"]["mode"], "none");
    for tool in [
        "list_playlists",
        "get_party",
        "get_party_state",
        "party_end",
        "set_party_settings",
        "party_block_guest",
        "party_add_to_queue",
        "set_guest_access",
        "resume_playback",
    ] {
        let (status, body) = net.cookie_call(cookie, tool, json!({})).await;
        assert!(refused(status, &body), "{tool}: {body}");
    }

    let changed = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"guestId": guest_id, "permissions": {}}),
        )
        .await;
    result(&changed);
    let (status, body) = net.cookie_call(cookie, "party_start", json!({})).await;
    assert!(refused(status, &body), "{body}");
    let stopped = net
        .owner(
            &owner,
            "set_guest_access",
            json!({"permissions": {}, "admission": "stop"}),
        )
        .await;
    result(&stopped);
    let (status, closed) = net.cookie_call(cookie, "party_start", json!({})).await;
    assert_eq!(status, 403);
    assert_eq!(
        closed["structuredContent"]["error"]["code"],
        "GUEST_SHARING_CLOSED"
    );
}

/// The plain-HTTP LAN guest listener: its status says so (the page then never shows the
/// owner pairing box), entry follows the host's current code rules, and every attempt is audited.
#[tokio::test(flavor = "multi_thread")]
async fn lan_guest_listener_follows_code_changes_and_audits_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let ip = burrata_daemon::visibility::local_network_ip()
        .unwrap_or_else(|| "127.0.0.1".parse().unwrap());
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.allow_network = true;
    config.remote_manage = true;
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    config.listen = std::net::SocketAddr::new(ip, 0);
    config.guest_http = Some(std::net::SocketAddr::new(ip, 0));
    config.allow_ordinary_lan_guests = true;
    let daemon = start(config).await.unwrap();
    let guest = daemon.guest_http_addr.expect("LAN guest listener");
    let http = Client::new();
    let url = |path: &str| format!("http://{guest}{path}");
    let status = || async {
        http.get(url("/v1/web/status"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let pair = |code: Option<&str>, guest_entry: bool| {
        http.post(url("/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", format!("http://{guest}"))
            .json(&json!({"guest_entry": guest_entry, "code": code}))
            .send()
    };
    let api = format!("http://{}/v1/call", daemon.addr);
    let full = daemon.tokens.full.clone();
    let manage = |args: Value| {
        let (api, full) = (api.clone(), full.clone());
        async move {
            let reply: Value = Client::new()
                .post(api)
                .bearer_auth(full)
                .json(&json!({"name": "set_guest_access", "arguments": args}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(reply["isError"], false, "{reply}");
        }
    };
    let current_code = || {
        let (api, full) = (api.clone(), full.clone());
        async move {
            let reply: Value = Client::new()
                .post(api)
                .bearer_auth(full)
                .json(&json!({"name": "get_guest_access", "arguments": {}}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            result(&reply)["admission"]["code"]
                .as_str()
                .map(str::to_owned)
        }
    };

    // Closed: the listener identifies itself, entry is refused.
    let closed = status().await;
    assert_eq!(closed["lanGuest"], true);
    assert_eq!(closed["guestEntryOpen"], false);
    assert_eq!(pair(None, true).await.unwrap().status().as_u16(), 401);

    // The pairing box's request (no guest_entry) never admits a LAN guest.
    assert_eq!(
        pair(Some("12345678"), false)
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );

    // Open with a code required.
    manage(json!({"permissions": {"requireCode": true}, "admission": "start"})).await;
    let first = current_code().await.expect("a code");
    let open = status().await;
    assert_eq!(
        (
            open["guestEntryOpen"].clone(),
            open["guestEntryRequiresCode"].clone()
        ),
        (json!(true), json!(true))
    );
    assert_eq!(pair(None, true).await.unwrap().status().as_u16(), 401);
    assert_eq!(
        pair(Some(&first), true).await.unwrap().status().as_u16(),
        200
    );

    // The host switches the requirement off while a guest page is open: entry works without it.
    manage(
        json!({"permissions": {"requireCode": false,"canStartParty":true}, "admission": "start"}),
    )
    .await;
    let relaxed = status().await;
    assert_eq!(relaxed["guestEntryOpen"], true);
    assert_eq!(relaxed["guestEntryRequiresCode"], false);
    let joined = pair(None, true).await.unwrap();
    assert_eq!(joined.status().as_u16(), 200);
    let cookie = joined.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let guest_call = |name: &str| {
        http.post(url("/v1/call"))
            .header("x-burrata-request", "1")
            .header("origin", format!("http://{guest}"))
            .header("cookie", cookie)
            .json(&json!({"name":name,"arguments":{}}))
            .send()
    };
    let me: Value = guest_call("get_my_permissions")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result(&me)["partyAvailable"], false);
    let party: Value = guest_call("party_start")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        party["structuredContent"]["error"]["code"], "UNSUPPORTED",
        "{party}"
    );

    // A listening guest asks about its remembered songs over plain HTTP, within its request budget.
    let records = |cookie: String| {
        http.post(url("/v1/web/records/visible"))
            .header("x-burrata-request", "1")
            .header("origin", format!("http://{guest}"))
            .header("cookie", cookie)
            .json(&json!({"trackIds":["local:gone"]}))
            .send()
    };
    let another = || async {
        let joined = pair(None, true).await.unwrap();
        assert_eq!(joined.status().as_u16(), 200);
        joined.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let (flooding, quiet) = (another().await, another().await);
    for _ in 0..60 {
        assert_eq!(records(flooding.clone()).await.unwrap().status(), 200);
    }
    let refused = records(flooding.clone()).await.unwrap();
    assert_eq!(refused.status(), 429);
    assert!(refused.text().await.unwrap().contains("RATE_LIMITED"));
    assert_eq!(records(quiet).await.unwrap().status(), 200);

    // The save window of iPhone home-screen apps is up beside this listener.
    let session: Value = http
        .get(url("/v1/web/session"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let port = session["saveWindowPort"].as_u64().expect("a port") as u16;
    assert!(port > guest.port() && Some(port) != daemon.network_addr.map(|a| a.port()));
    let window = format!("http://{ip}:{port}/");
    // This machine's own address is a loopback one where there is no local network.
    if !ip.is_loopback() {
        assert_eq!(http.get(&window).send().await.unwrap().status(), 200);
    }

    // Requiring a code again replaces the code: the old one stops working, the new one works.
    manage(json!({"permissions": {"requireCode": true}, "admission": "start"})).await;
    let second = current_code().await.expect("a code");
    assert_ne!(first, second);
    assert_eq!(status().await["guestEntryRequiresCode"], true);
    assert_eq!(
        pair(Some(&first), true).await.unwrap().status().as_u16(),
        401
    );
    assert_eq!(
        pair(Some(&second), true).await.unwrap().status().as_u16(),
        200
    );

    // Failed and successful attempts left a trace, with no codes in it.
    let log = std::fs::read_to_string(daemon.data_dir.join("remote-audit.log")).unwrap();
    assert!(
        log.contains(
            "web_pair:lan_guest:guest_entry\",\"dryRun\":false,\"outcomeCode\":\"INVALID_CODE\""
        ),
        "{log}"
    );
    assert!(
        log.contains(
            "web_pair:lan_guest:guest_entry_code\",\"dryRun\":false,\"outcomeCode\":\"OK\""
        ),
        "{log}"
    );
    assert!(
        log.contains("web_pair:lan_guest:guest_entry\",\"dryRun\":false,\"outcomeCode\":\"OK\""),
        "{log}"
    );
    assert!(
        log.contains("web_pair:lan_guest:code\",\"dryRun\":false,\"outcomeCode\":\"INVALID_CODE\""),
        "{log}"
    );
    for secret in [&first, &second] {
        assert!(!log.contains(secret.as_str()));
    }
    daemon.shutdown().await;
    assert!(http.get(&window).send().await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_track_keeps_its_stored_lyrics_and_no_other_track_does() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let files = dir.path().canonicalize().unwrap();
    let [shared, hidden] = ["shared", "hidden"].map(|name| {
        let id = seed(&source, &files, name, false);
        let path = files.join(format!("{name}.wav"));
        std::fs::write(
            files.join(format!("{name}.lrc")),
            "[00:00.10]Words of the host\n",
        )
        .unwrap();
        let store = &source.service.ctx.store;
        let mut asset = store
            .get_asset_by_path(&path.to_string_lossy())
            .unwrap()
            .unwrap();
        asset.hash = burrata_providers::media::hash_file(&path).unwrap();
        store.save_asset(&asset).unwrap();
        id
    });
    let created = net
        .owner(&owner, "create_playlist", json!({"name":"Shared"}))
        .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap();
    result(
        &net.owner(
            &owner,
            "add_tracks_to_playlist",
            json!({"playlistId":playlist,"trackIds":[&shared]}),
        )
        .await,
    );
    result(
        &net.owner(
            &owner,
            "set_guest_access",
            json!({"permissions":{
                "searchOnline":true,
                "libraryAccess":{"playlists":{"mode":"selected","playlists":[playlist]}}
            }}),
        )
        .await,
    );
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Lyrics Guest", "web")
        .await;
    assert_eq!(status, 200);
    // A duration of zero stops the public lookup before any network request.
    let ask = |id: &str| {
        json!({"visibleTrack":{
            "trackId":id,"trackName":"Fixture shared","artistName":"Fixture Artist",
            "durationSeconds":0.0
        }})
    };
    let (_, lyrics) = net.cookie_call(&cookie, "get_lyrics", ask(&shared)).await;
    assert_eq!(result(&lyrics)["provider"], "localLrc", "{lyrics}");
    assert!(result(&lyrics).to_string().contains("Words of the host"));
    let (_, other) = net.cookie_call(&cookie, "get_lyrics", ask(&hidden)).await;
    assert!(!other.to_string().contains("Words of the host"), "{other}");
    assert_eq!(result(&other)["status"], "invalidRequest");
}

/// A public id the host happens to own (a downloaded file it shares with nobody).
fn public_row(source: &RunningDaemon, dir: &Path, id: &str, owned: bool) {
    let (provider, item) = id.split_once(':').unwrap();
    let row = Track {
        id: id.into(),
        provider: provider.into(),
        provider_id: item.into(),
        title: "Public title".into(),
        artist: "Public artist".into(),
        duration_seconds: Some(1.0),
        ..Default::default()
    };
    let store = &source.service.ctx.store;
    // What a guest's search or album page leaves behind.
    store
        .cache_missing_tracks(std::slice::from_ref(&row))
        .unwrap();
    if provider == "catalog" {
        store.remember_guest_catalog_track(&row).unwrap();
    }
    if !owned {
        return;
    }
    let path = dir.join(format!("{}.wav", item.replace(':', "-")));
    std::fs::write(&path, b"PRIVATE HOST BYTES").unwrap();
    std::fs::write(path.with_extension("lrc"), "[00:00.10]Words of the host\n").unwrap();
    let track = Track {
        local_path: Some(path.to_string_lossy().into_owned()),
        asset_id: Some(format!("asset-{item}")),
        local_availability: "available".into(),
        ..row
    };
    store.save_track(&track).unwrap();
    store
        .save_asset(&LocalAsset {
            id: format!("asset-{item}"),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: burrata_providers::media::hash_file(&path).unwrap(),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: track.clone(),
        })
        .unwrap();
    // The host's own edit: nothing of it may reach a guest.
    store
        .update_track(&Track {
            title: "Host private title".into(),
            album: Some("Host private album".into()),
            ..track
        })
        .unwrap();
}

/// Everything a guest can ask about one id.
async fn about(net: &Net<'_>, cookie: &str, playlist: &str, id: &str) -> Vec<(String, String)> {
    let mut seen = Vec::new();
    let page = json!({"view":"collection","collectionId":playlist});
    let with = |extra: Value| {
        let mut args = page.clone();
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    let lyrics = json!({"visibleTrack":{"trackId":id,"trackName":"Public title",
        "artistName":"Public artist","durationSeconds":0.0}});
    let export = json!({"collectionId":playlist,
        "options":{"purpose":"share","format":"m3u8"}});
    for (label, tool, args) in [
        ("details", "get_track", json!({"trackId":id})),
        ("lyrics", "get_lyrics", lyrics),
        ("playlist", "get_playlist", json!({"playlistId":playlist})),
        ("page", "list_tracks_page", page.clone()),
        (
            "local only",
            "ui_list_tracks_page",
            with(json!({"availability":"local"})),
        ),
        (
            "host title",
            "ui_list_tracks_page",
            with(json!({"query":"Host private"})),
        ),
        (
            "by title",
            "ui_list_tracks_page",
            with(json!({"sortField":"title","direction":"desc"})),
        ),
        (
            "artwork",
            "get_playlist_artwork",
            json!({"collectionIds":[playlist]}),
        ),
        ("export", "render_portable_playlist_export", export),
        // A second or padded id must not slip past the check.
        (
            "page, second id",
            "list_tracks_page",
            with(json!({"playlistId":"nothing"})),
        ),
        (
            "ui page, second id",
            "ui_list_tracks_page",
            with(json!({"playlistId":"nothing"})),
        ),
        (
            "padded",
            "get_playlist",
            json!({"playlistId":format!(" {playlist} ")}),
        ),
        (
            "padded page",
            "list_tracks_page",
            with(json!({"collectionId":format!(" {playlist} ")})),
        ),
    ] {
        // The per-guest call budget is not what is under test: wait it out.
        let (status, body) = loop {
            let (status, body) = net.cookie_call(cookie, tool, args.clone()).await;
            if !body.to_string().contains("RATE_LIMITED") {
                break (status, body);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        seen.push((label.into(), format!("{status} {body}")));
    }
    let response = net
        .http
        .post(net.url("/v1/stream/sign"))
        .header("x-burrata-request", "1")
        .header("origin", base(net.host))
        .header("cookie", cookie)
        .json(&json!({"trackId": id, "probe": false}))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
    seen.push(("sign".into(), format!("{status} {keys:?}")));
    let response = net
        .http
        .get(net.url("/v1/assets/artwork/track"))
        .query(&[("track", id)])
        .header("cookie", cookie)
        .header("origin", base(net.host))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    seen.push(("cover".into(), format!("{status} {body}")));
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_id_a_guest_saved_says_nothing_about_what_the_host_owns() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let files = dir.path().canonicalize().unwrap();
    // Each pair differs only in whether the host owns it.
    let pairs = [
        ("youtube:ownedAAAAAA", "youtube:otherAAAAAA"),
        (
            "catalog:monochrome:111111111111111111",
            "catalog:monochrome:222222222222222222",
        ),
    ];
    for (owned, other) in pairs {
        public_row(&source, &files, owned, true);
        public_row(&source, &files, other, false);
    }
    let access = |mode: &str, playlists: Vec<String>| {
        json!({"searchOnline":true,"saveToDevice":true,"exportPlaylists":true,
            "savePlaylistsOnServer":true,
            "libraryAccess":{"playlists":{"mode":mode,"playlists":playlists}}})
    };
    result(
        &net.owner(
            &owner,
            "set_guest_access",
            json!({"permissions": access("none", vec![])}),
        )
        .await,
    );
    let mut guests = Vec::new();
    for name in ["Saver", "Viewer"] {
        let invite = host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let (status, _, cookie) = net
            .join(invite["code"].as_str().unwrap(), name, "web")
            .await;
        assert_eq!(status, 200);
        guests.push(cookie);
    }

    let mut saved = Vec::new();
    for (owned, other) in pairs {
        // One playlist per id, so each reply speaks about that id alone.
        for id in [owned, other] {
            let (status, body) = net
                .cookie_call(&guests[0], "create_playlist", json!({"name":"Mix"}))
                .await;
            assert!(!refused(status, &body), "{body}");
            let made = result(&body)["playlistId"].as_str().unwrap().to_owned();
            let (status, body) = net
                .cookie_call(
                    &guests[0],
                    "add_tracks_to_playlist",
                    json!({"playlistId":made,"trackIds":[id]}),
                )
                .await;
            assert!(!refused(status, &body), "{id}: {body}");
            saved.push(made);
        }
    }

    let normalised = |text: &str, id: &str, playlist: &str| {
        let item = id.rsplit(':').next().unwrap();
        text.replace(id, "ID")
            .replace(item, "ITEM")
            .replace(playlist, "PLAYLIST")
    };
    let mut differences = Vec::new();
    for mode in ["selected", "all"] {
        let list = if mode == "all" { vec![] } else { saved.clone() };
        let guest_ids: Vec<String> =
            result(&net.owner(&owner, "get_guest_access", json!({})).await)["guests"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|g| g["permissions"].is_object().then(|| g["id"].as_str()))
                .flatten()
                .map(str::to_owned)
                .collect();
        assert_eq!(guest_ids.len(), 2);
        for guest in guest_ids {
            result(
                &net.owner(
                    &owner,
                    "set_guest_access",
                    json!({"guestId":guest,"permissions": access(mode, list.clone())}),
                )
                .await,
            );
        }
        for (who, cookie) in ["saver", "viewer"].iter().zip(&guests) {
            for (pair, (owned, other)) in pairs.iter().enumerate() {
                let (mine, theirs) = (&saved[pair * 2], &saved[pair * 2 + 1]);
                let a = about(&net, cookie, mine, owned).await;
                let b = about(&net, cookie, theirs, other).await;
                for ((label, a), (_, b)) in a.iter().zip(&b) {
                    let (a, b) = (normalised(a, owned, mine), normalised(b, other, theirs));
                    if a != b {
                        differences.push(format!(
                            "{mode}/{who}/{owned}/{label}\n   owned: {a}\n   other: {b}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} replies tell an owned id apart:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_guest_adds_to_a_shared_playlist_is_not_shared_with_anyone() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let files = dir.path().canonicalize().unwrap();
    let [first, second] = ["first", "second"].map(|name| seed(&source, &files, name, false));
    let created = net
        .owner(&owner, "create_playlist", json!({"name":"Shared"}))
        .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap().to_owned();
    let lists = json!({"mode":"selected","playlists":[playlist]});
    let mut guests = Vec::new();
    // The editor may see the whole saved library; the viewer only the playlist.
    for (name, permissions) in [
        (
            "Editor",
            json!({"libraryAccess":{"savedLibrary":true,"playlists":lists},
                "editPlaylists":lists}),
        ),
        ("Viewer", json!({"libraryAccess":{"playlists":lists}})),
    ] {
        result(
            &net.owner(
                &owner,
                "set_guest_access",
                json!({"permissions":permissions}),
            )
            .await,
        );
        let invite = host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let (status, _, cookie) = net
            .join(invite["code"].as_str().unwrap(), name, "web")
            .await;
        assert_eq!(status, 200);
        guests.push(cookie);
    }
    let sign = |track: &str| {
        net.http
            .post(net.url("/v1/stream/sign"))
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
            .header("cookie", &guests[1])
            .json(&json!({"trackId": track, "probe": false}))
            .send()
    };
    for (tool, track) in [
        ("add_tracks_to_playlist", &first),
        ("append_playlist_entries", &second),
    ] {
        let add = json!({"playlistId":playlist,"trackIds":[track]});
        let (status, body) = net.cookie_call(&guests[0], tool, add.clone()).await;
        assert!(!refused(status, &body), "{tool}: {body}");
        assert_eq!(sign(track).await.unwrap().status().as_u16(), 403, "{tool}");
        let (status, body) = net
            .cookie_call(&guests[1], "get_playlist", json!({"playlistId":playlist}))
            .await;
        assert!(!refused(status, &body), "{body}");
        let title = format!("Fixture {}", track.trim_start_matches("local:"));
        assert!(!body.to_string().contains(&title), "{tool}: {body}");
        // The host adding the same song themselves shares it, as before.
        result(&net.owner(&owner, tool, add).await);
        assert_eq!(sign(track).await.unwrap().status().as_u16(), 200, "{tool}");
    }
}

/// Track pages are built from the rows they show; `get_playlist` still reads
/// the whole view. Both must tell a guest the same.
#[tokio::test(flavor = "multi_thread")]
async fn guest_playlist_pages_hold_exactly_what_the_whole_playlist_shows() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let files = dir.path().canonicalize().unwrap();
    let [h1, h2, h3, added] =
        ["h1", "h2", "h3", "added"].map(|name| seed(&source, &files, name, false));
    let online = Track {
        id: "youtube:fixtureVid1".into(),
        provider: "youtube".into(),
        provider_id: "fixtureVid1".into(),
        title: "Online fixture".into(),
        artist: "Fixture Artist".into(),
        ..Default::default()
    };
    source.service.ctx.store.save_track(&online).unwrap();
    let created = net
        .owner(&owner, "create_playlist", json!({"name":"Shared"}))
        .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap().to_owned();
    let lists = json!({"mode":"selected","playlists":[playlist]});
    let mut guests = Vec::new();
    for (name, permissions) in [
        (
            "Editor",
            json!({"libraryAccess":{"savedLibrary":true,"playlists":lists},
                "editPlaylists":lists}),
        ),
        ("Viewer", json!({"libraryAccess":{"playlists":lists}})),
    ] {
        result(
            &net.owner(
                &owner,
                "set_guest_access",
                json!({"permissions":permissions}),
            )
            .await,
        );
        let invite = host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let (status, _, cookie) = net
            .join(invite["code"].as_str().unwrap(), name, "web")
            .await;
        assert_eq!(status, 200);
        guests.push(cookie);
    }
    // The guest's songs sit between the host's.
    for (by_guest, track) in [
        (false, &h1),
        (true, &added),
        (false, &h2),
        (true, &online.id),
        (false, &h3),
    ] {
        let add = json!({"playlistId":playlist,"trackIds":[track]});
        if by_guest {
            let (status, body) = net
                .cookie_call(&guests[0], "add_tracks_to_playlist", add)
                .await;
            assert!(!refused(status, &body), "{body}");
        } else {
            result(&net.owner(&owner, "add_tracks_to_playlist", add).await);
        }
    }
    let viewer = guests[1].clone();
    let rows = |items: &Value| -> Vec<(String, String)> {
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap().to_owned(),
                    row["title"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let check = |expected: Vec<&String>| {
        let (net, viewer, playlist, rows) = (&net, &viewer, &playlist, &rows);
        let expected: Vec<String> = expected.into_iter().cloned().collect();
        async move {
            let (_, whole) = net
                .cookie_call(
                    viewer,
                    "get_playlist",
                    json!({"playlistId":playlist,"limit":50}),
                )
                .await;
            let whole = rows(&result(&whole)["tracks"]);
            let ids: Vec<&String> = whole.iter().map(|row| &row.0).collect();
            assert_eq!(ids, expected.iter().collect::<Vec<_>>());
            for (tool, key) in [
                ("ui_list_tracks_page", "tracks"),
                ("list_tracks_page", "items"),
            ] {
                let mut paged = Vec::new();
                for offset in (0..=whole.len()).step_by(2) {
                    let (_, reply) = net
                        .cookie_call(
                            viewer,
                            tool,
                            json!({"view":"collections","collectionId":playlist,
                                "offset":offset,"limit":2}),
                        )
                        .await;
                    let page = result(&reply);
                    assert_eq!(page["total"], whole.len(), "{tool} {offset}");
                    paged.extend(rows(&page[key]));
                }
                assert_eq!(paged, whole, "{tool}");
            }
        }
    };
    // The file the guest added is hidden; the online song shows publicly.
    check(vec![&h1, &h2, &online.id, &h3]).await;
    let access = net.owner(&owner, "get_guest_access", json!({})).await;
    let id = result(&access)["guests"]
        .as_array()
        .unwrap()
        .iter()
        // Only the editor's grant holds the saved library.
        .find(|guest| guest["permissions"]["libraryAccess"]["savedLibrary"] != true)
        .unwrap()["id"]
        .clone();
    let grant = |library: Value| {
        net.owner(
            &owner,
            "set_guest_access",
            json!({"guestId": id, "permissions":{"libraryAccess": library}}),
        )
    };
    result(&grant(json!({"savedLibrary":true,"playlists":lists})).await);
    check(vec![&h1, &added, &h2, &online.id, &h3]).await;
    result(&grant(json!({"playlists":lists})).await);
    check(vec![&h1, &h2, &online.id, &h3]).await;
    result(&grant(json!({})).await);
    for tool in ["ui_list_tracks_page", "list_tracks_page"] {
        let (status, body) = net
            .cookie_call(
                &viewer,
                tool,
                json!({"view":"collections","collectionId":playlist}),
            )
            .await;
        assert!(refused(status, &body), "{tool}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guests_library_tracks_albums_and_artists_hold_only_what_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let store = &source.service.ctx.store;
    // One album: a shared server track, and the host's own saved and liked track.
    let shared = Track {
        id: "jellyfin:account.one".into(),
        provider: "jellyfin".into(),
        provider_id: "account.one".into(),
        title: "Server song".into(),
        artist: "Fixture Artist".into(),
        album: Some("Split album".into()),
        ..Default::default()
    };
    store
        .replace_server_library_catalog("jellyfin", "account", "r1", std::slice::from_ref(&shared))
        .unwrap();
    let own = seed(&source, dir.path(), "kept-back", false);
    let mut own_track = store.get_track(&own).unwrap().unwrap();
    own_track.album = Some("Split album".into());
    store.save_track(&own_track).unwrap();
    store.set_favorite(&own_track, true).unwrap();

    let share = |permissions: Value| {
        net.owner(
            &owner,
            "set_guest_access",
            json!({ "permissions": permissions }),
        )
    };
    result(&share(json!({"libraryAccess":{"jellyfin":true}})).await);
    let join = |name: &'static str| {
        let invite = host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let net = &net;
        async move {
            let (status, _, cookie) = net
                .join(invite["code"].as_str().unwrap(), name, "web")
                .await;
            assert_eq!(status, 200);
            cookie
        }
    };
    let cookie = join("Server Guest").await;
    let page = json!({"view":"library","limit":50,"offset":0});
    let (_, tracks) = net
        .cookie_call(&cookie, "ui_list_tracks_page", page.clone())
        .await;
    let (_, albums) = net
        .cookie_call(
            &cookie,
            "ui_list_library_entities",
            json!({"kind":"album","limit":50,"offset":0}),
        )
        .await;
    let album = result(&albums)["items"][0]["id"].clone();
    let (_, inside) = net
        .cookie_call(
            &cookie,
            "list_library_entity_tracks",
            json!({"id":album,"limit":50,"offset":0}),
        )
        .await;
    let (_, entity) = net
        .cookie_call(&cookie, "get_library_entity", json!({ "id": album }))
        .await;
    assert_eq!(result(&tracks)["total"], 1);
    assert_eq!(result(&albums)["total"], 1);
    assert_eq!(result(&albums)["items"][0]["trackCount"], 1);
    assert_eq!(result(&inside)["total"], 1);
    assert_eq!(result(&entity)["trackCount"], 1);
    let allowed = [
        "id",
        "provider",
        "providerId",
        "title",
        "artist",
        "album",
        "albumArtist",
        "durationSeconds",
        "version",
        "trackNumber",
        "discNumber",
        "genre",
        "releaseDate",
        "rank",
        "sourceUrl",
        "favorite",
        "provenance",
    ];
    for reply in [&tracks, &inside] {
        for key in result(reply)["tracks"][0].as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "{key}");
        }
    }
    let seen = format!("{tracks}{albums}{inside}{entity}");
    assert!(
        !seen.contains("kept-back") && !seen.contains("Fixture kept"),
        "{seen}"
    );
    for (tool, args) in [
        (
            "ui_list_library_entities",
            json!({"kind":"album","sort":"dateAdded","limit":5,"offset":0}),
        ),
        (
            "ui_list_library_entities",
            json!({"kind":"album","addedFrom":"spotify","limit":5,"offset":0}),
        ),
        (
            "list_library_entity_tracks",
            json!({"id":album,"availability":"local","limit":5,"offset":0}),
        ),
        (
            "get_library_entity",
            json!({"id":album,"includeDerived":true}),
        ),
        ("list_favorite_track_ids", json!({})),
    ] {
        let (status, body) = net.cookie_call(&cookie, tool, args.clone()).await;
        assert!(refused(status, &body), "{tool} {args}");
    }
    // Old-style switches map onto the same path: the saved library, no media server.
    result(&share(json!({"library":{"mode":"all"}})).await);
    let legacy = join("Old Guest").await;
    let (_, rows) = net
        .cookie_call(&legacy, "ui_list_tracks_page", page.clone())
        .await;
    let text = result(&rows).to_string();
    assert!(
        text.contains("Fixture kept-back") && !text.contains("Server song"),
        "{text}"
    );
    // With nothing shared, the same calls are refused.
    result(&share(json!({})).await);
    let none = join("No Library").await;
    for (tool, args) in [
        ("ui_list_tracks_page", page.clone()),
        (
            "ui_list_library_entities",
            json!({"kind":"artist","limit":5,"offset":0}),
        ),
        (
            "list_library_entity_tracks",
            json!({"id":album,"limit":5,"offset":0}),
        ),
        ("get_library_entity", json!({"id":album})),
    ] {
        let (status, body) = net.cookie_call(&none, tool, args).await;
        assert!(refused(status, &body), "{tool}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_playlist_view_says_no_more_than_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let store = &source.service.ctx.store;
    let track = Track {
        id: "jellyfin:account.one".into(),
        provider: "jellyfin".into(),
        provider_id: "account.one".into(),
        title: "Server song".into(),
        artist: "Fixture Artist".into(),
        album: Some("Fixture Album".into()),
        ..Default::default()
    };
    store
        .replace_server_library_catalog("jellyfin", "account", "r1", std::slice::from_ref(&track))
        .unwrap();
    let list = store.create_collection("Shared mix").unwrap().id;
    store
        .append_playlist_entries(&list, std::slice::from_ref(&track))
        .unwrap();
    result(
        &net.owner(
            &owner,
            "set_guest_access",
            json!({"permissions":{"libraryAccess":{"playlists":{"mode":"all"}}}}),
        )
        .await,
    );
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Reader", "web")
        .await;
    assert_eq!(status, 200);
    let probe = |extra: Value| {
        let mut args = json!({"view":"collection","collectionId":list,"limit":50,"offset":0});
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        let net = &net;
        let cookie = &cookie;
        async move { net.cookie_call(cookie, "ui_list_tracks_page", args).await }
    };
    let variants = [
        json!({}),
        json!({"query":"Secretname"}),
        json!({"query":"wav"}),
        json!({"provider":"local"}),
        json!({"provider":"jellyfin"}),
    ];
    let mut before = Vec::new();
    for variant in &variants {
        let (_, reply) = probe(variant.clone()).await;
        // A refused variant says nothing; what matters is that no answer moves.
        before.push((
            reply["isError"].clone(),
            reply["structuredContent"]["result"]["total"].clone(),
        ));
    }
    assert_eq!(before[0], (json!(false), json!(1)), "plain view");
    // The host's own edits and listening.
    let mut edited = store.get_track(&track.id).unwrap().unwrap();
    edited.remixers = Some(vec!["Secretname".into()]);
    edited.label = Some("Secretname Records".into());
    store.update_track(&edited).unwrap();
    store.set_favorite(&edited, true).unwrap();
    for (variant, (failed, total)) in variants.iter().zip(before) {
        let (_, reply) = probe(variant.clone()).await;
        assert_eq!(reply["isError"], failed, "{variant}: {reply}");
        assert_eq!(
            reply["structuredContent"]["result"]["total"], total,
            "{variant}: {reply}"
        );
        let text = reply["structuredContent"]["result"].to_string();
        assert!(
            !text.contains("Secretname") && !text.contains(".wav"),
            "{text}"
        );
    }
}

/// A media server whose every track has a cover.
struct CoverServer;

impl burrata_service::ServerLibraryHost for CoverServer {
    fn browse(
        &self,
        _: &str,
        _: &str,
        _: usize,
        _: usize,
        _: Option<Value>,
    ) -> Result<Value, String> {
        Err("unused".into())
    }
    fn refresh<'a>(&'a self, _: &'a str) -> burrata_service::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn status<'a>(&'a self, _: &'a str) -> burrata_service::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn connect<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: String,
    ) -> burrata_service::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn disconnect<'a>(
        &'a self,
        _: &'a str,
    ) -> burrata_service::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn preferences<'a>(
        &'a self,
        _: &'a str,
        _: bool,
        _: bool,
    ) -> burrata_service::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn track_artwork<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> burrata_service::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(Some("data:image/png;base64,iVBORw0KGgo=".into())) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_sees_the_cover_of_a_shared_media_server_track_only() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let mut ctx = source.service.ctx.clone();
    ctx.server_library = Some(std::sync::Arc::new(CoverServer));
    let host = start_embedded(ctx, source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    // Saved from the media server, so the shared library holds it (a track shared only through the
    // server needs a signed-in account, which this fixture has not).
    let track = Track {
        id: "jellyfin:account.one".into(),
        provider: "jellyfin".into(),
        provider_id: "account.one".into(),
        title: "Server song".into(),
        artist: "Fixture Artist".into(),
        ..Default::default()
    };
    source.service.ctx.store.save_track(&track).unwrap();
    let share = json!({"permissions": {"libraryAccess": {"savedLibrary": true}}});
    result(&net.owner(&owner, "set_guest_access", share).await);
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Cover Guest", "web")
        .await;
    assert_eq!(status, 200);
    let cover = |id: &'static str| {
        net.http
            .get(net.url("/v1/assets/artwork/track"))
            .query(&[("track", id)])
            .header("cookie", &cookie)
            .send()
    };
    let shown = cover("jellyfin:account.one").await.unwrap();
    assert_eq!(shown.status(), 200);
    assert_eq!(shown.headers()["content-type"], "image/png");
    assert!(shown.bytes().await.unwrap().starts_with(b"\x89PNG"));
    // Not shared, and unknown: the same refusal, without asking the server.
    let hidden = cover("subsonic:account.one").await.unwrap();
    let unknown = cover("subsonic:account.none").await.unwrap();
    assert_eq!(hidden.status(), 403);
    assert_eq!(unknown.status(), 403);
}

/// Recorded yt-dlp answers: one public playlist, one private one, and a channel's videos. No network.
#[cfg(unix)]
const FAKE_YT_DLP: &str = r#"#!/bin/sh
for last; do :; done
case "$last" in
  *list=PLfixturePublic1) printf '%s' '{"id":"PLfixturePublic1","title":"Open mix","availability":"public","channel":"Someone","entries":[{"id":"abcdefghijk","title":"Listed song","channel":"Band - Topic","duration":61}]}' ;;
  *list=PLfixtureHidden1) printf '%s' '{"id":"PLfixtureHidden1","title":"Mine","availability":"private","entries":[]}' ;;
  *UC8TZwtZ17WKFJSmwTZQpBTA*) printf '%s' '{"id":"UC8TZwtZ17WKFJSmwTZQpBTA","channel":"MAJ","channel_id":"UC8TZwtZ17WKFJSmwTZQpBTA","title":"MAJ - Videos","availability":"public","channel_url":"https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA","webpage_url":"https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA/videos","entries":[{"id":"lmnopqrstuv","title":"Uploaded set","duration":120}]}' ;;
  *) exit 1 ;;
esac
"#;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn youtube_playlists_and_channels_open_with_no_youtube_sign_in() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let tool = dir.path().join("yt-dlp");
    crate::test_script::write(&tool, FAKE_YT_DLP).unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = &source.service.ctx.store;
    let mut settings = store.settings().unwrap();
    settings.yt_dlp_path = tool.to_string_lossy().into_owned();
    store.save_settings(&settings).unwrap();

    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let host = share(&source, &share_dir).await.unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Ann", "web")
        .await;
    assert_eq!(status, 200);

    let playlist = |id: &str| json!({"provider":"youtube","playlistId":id});
    let channel = json!({"ownerId":"UC8TZwtZ17WKFJSmwTZQpBTA"});
    for who in ["guest", "owner"] {
        let ask = |name: &'static str, args: Value| {
            let (net, owner, cookie) = (&net, &owner, &cookie);
            async move {
                if who == "guest" {
                    net.cookie_call(cookie, name, args).await.1
                } else {
                    net.owner(owner, name, args).await
                }
            }
        };
        let sources = ask("list_search_sources", json!({})).await;
        let youtube = result(&sources)
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["id"] == "youtube")
            .unwrap_or_else(|| panic!("{who}: {sources}"));
        for kind in ["playlist", "channel"] {
            assert!(
                youtube["kinds"].as_array().unwrap().contains(&json!(kind)),
                "{who}: {youtube}"
            );
        }
        let opened = ask("get_remote_playlist", playlist("PLfixturePublic1")).await;
        assert_eq!(
            result(&opened)["tracks"][0]["id"],
            "youtube:abcdefghijk",
            "{who}: {opened}"
        );
        let hidden = ask("get_remote_playlist", playlist("PLfixtureHidden1")).await;
        assert_eq!(hidden["isError"], true, "{who}: {hidden}");
        let videos = ask("browse_youtube_channel_videos", channel.clone()).await;
        assert!(
            videos.to_string().contains("youtube:lmnopqrstuv"),
            "{who}: {videos}"
        );
    }
}

/// Several songs as one file over the web page's own routes: with the session's checks, for a
/// guest and for the owner. The songs are real local files, converted for Safari where needed.
#[tokio::test(flavor = "multi_thread")]
async fn a_zip_file_is_made_over_the_web_routes_and_holds_only_shared_songs() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let shared = seed(&source, dir.path(), "shared", false);
    let hidden = seed(&source, dir.path(), "hidden", false);
    let created = net
        .owner(&owner, "create_playlist", json!({"name":"Shared"}))
        .await;
    let playlist = result(&created)["playlistId"].as_str().unwrap();
    let added = json!({"playlistId":playlist,"trackIds":[&shared]});
    result(&net.owner(&owner, "add_tracks_to_playlist", added).await);
    let allow = |save: bool| {
        json!({"permissions":{"saveToDevice":save,
            "libraryAccess":{"playlists":{"mode":"selected","playlists":[playlist]}}}})
    };
    result(&net.owner(&owner, "set_guest_access", allow(true)).await);
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let code = invite["code"].as_str().unwrap();
    let (status, _, cookie) = net.join(code, "Zip Guest", "web").await;
    assert_eq!(status, 200);

    let wanted = json!({"name":"Mix","kind":"playlist","format":"safari",
        "tracks":[{"id":&shared,"title":"One"},{"id":&hidden,"title":"Two"}]});
    let page = |method: reqwest::Method, path: &str| {
        net.http
            .request(method, net.url(path))
            .header("x-burrata-request", "1")
            .header("origin", base(&host))
    };
    // Without a session, or from another site's page.
    let nobody = page(reqwest::Method::POST, "/v1/zip").json(&wanted);
    assert_eq!(nobody.send().await.unwrap().status(), 401);
    let foreign = net
        .http
        .post(net.url("/v1/zip"))
        .header("origin", "https://elsewhere.example")
        .header("cookie", &cookie)
        .json(&wanted);
    assert_eq!(foreign.send().await.unwrap().status(), 403);

    for guest in [true, false] {
        let own = |request: reqwest::RequestBuilder| match guest {
            true => request.header("cookie", &cookie),
            false => request.bearer_auth(&owner),
        };
        let started = own(page(reqwest::Method::POST, "/v1/zip").json(&wanted));
        let started = started.send().await.unwrap();
        assert_eq!(started.status(), 202);
        let started: Value = started.json().await.unwrap();
        let path = format!("/v1/zip/{}", started["id"].as_str().unwrap());
        let mut progress = started;
        for _ in 0..200 {
            if progress["state"] != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            let asked = own(page(reqwest::Method::GET, &path)).send().await.unwrap();
            progress = asked.json().await.unwrap();
        }
        assert_eq!(progress["state"], "ready", "{progress}");
        assert_eq!(progress["failed"], i32::from(guest), "{progress}");
        // The link alone is enough, and is sent as it is: with its length, in ranges.
        let link = net.url(progress["downloadUrl"].as_str().unwrap());
        let whole = net.http.get(&link).header("accept-encoding", "gzip, br");
        let whole = whole.send().await.unwrap();
        assert_eq!(whole.status(), 200);
        assert_eq!(whole.headers()["content-type"], "application/zip");
        assert!(whole.headers().get("content-encoding").is_none());
        assert_eq!(
            whole.headers()["content-length"],
            progress["size"].to_string()
        );
        let bytes = whole.bytes().await.unwrap();
        let has = |text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(has("01 Fixture Artist - Fixture shared.m4a"));
        assert_eq!(has("Fixture hidden"), !guest);
        assert_eq!(has("Songs not included.txt"), guest);
        let part = net.http.get(&link).header("range", "bytes=0-3");
        let part = part.send().await.unwrap();
        assert_eq!(part.status(), 206);
        assert_eq!(part.bytes().await.unwrap(), &b"PK\x03\x04"[..]);
        // The other one cannot see it.
        let other = page(reqwest::Method::GET, &path);
        let other = match guest {
            true => other.bearer_auth(&owner),
            false => other.header("cookie", &cookie),
        };
        assert_eq!(other.send().await.unwrap().status(), 404);
        if guest {
            let ended = own(page(reqwest::Method::DELETE, &path)).send().await;
            assert_eq!(ended.unwrap().status(), 200);
            assert_eq!(net.http.get(&link).send().await.unwrap().status(), 404);
        }
    }
    // The host switches this guest's downloads off: that ends a finished file too.
    let again = page(reqwest::Method::POST, "/v1/zip").header("cookie", &cookie);
    let mut progress: Value = again
        .json(&wanted)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let path = format!("/v1/zip/{}", progress["id"].as_str().unwrap());
    while progress["state"] == "running" {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let asked = page(reqwest::Method::GET, &path).header("cookie", &cookie);
        progress = asked.send().await.unwrap().json().await.unwrap();
    }
    let link = net.url(progress["downloadUrl"].as_str().unwrap());
    let guests = net.owner(&owner, "get_guest_access", json!({})).await;
    let mut off = allow(false);
    off["guestId"] = result(&guests)["guests"][0]["id"].clone();
    result(&net.owner(&owner, "set_guest_access", off).await);
    let late = net.http.get(&link).send().await.unwrap();
    assert!(!late.status().is_success(), "{}", late.status());
    let refused = page(reqwest::Method::POST, "/v1/zip").header("cookie", &cookie);
    let refused = refused.json(&wanted).send().await.unwrap();
    assert_eq!(refused.status(), 403);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(refused["error"]["code"], "TOKEN_SCOPE_DENIED");
    drop(net);
    host.stop().await;
    source.shutdown().await;
}

/// Switching sharing off, or quitting the app, in the middle of a zip file.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_share_ends_its_zip_files_and_it_can_start_again() {
    let dir = tempfile::tempdir().unwrap();
    let source = host_services(&dir.path().join("src")).await;
    let share_dir = dir.path().join("share");
    let song = seed(&source, dir.path(), "shared", false);
    let zips = || {
        let files = std::fs::read_dir(share_dir.join("stream-tmp"));
        let files = files.into_iter().flatten().flatten();
        files
            .filter(|file| file.file_name().to_string_lossy().starts_with("zip-"))
            .count()
    };
    for songs in [200, 2] {
        let host = share(&source, &share_dir).await.unwrap();
        let http = client(&share_dir);
        let owner = owner_token(&host, &http).await;
        let tracks: Vec<_> = (0..songs).map(|_| json!({"id": &song})).collect();
        let send = |method: reqwest::Method, path: &str| {
            http.request(method, format!("{}{path}", base(&host)))
                .header("x-burrata-request", "1")
                .bearer_auth(&owner)
        };
        let started = send(reqwest::Method::POST, "/v1/zip")
            .json(&json!({"name": "Mix", "format": "safari", "tracks": tracks}));
        let started = started.send().await.unwrap();
        assert_eq!(started.status(), 202);
        let started: Value = started.json().await.unwrap();
        let path = format!("/v1/zip/{}", started["id"].as_str().unwrap());
        let progress = || async {
            let asked = send(reqwest::Method::GET, &path).send().await.unwrap();
            asked.json::<Value>().await.unwrap()
        };
        let mut now = progress().await;
        // The first is stopped in the middle, the second is made to its end.
        while now["state"] == "running" && (songs == 2 || now["done"] == 0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            now = progress().await;
        }
        assert_eq!(zips(), 1);
        let state = if songs == 2 { "ready" } else { "running" };
        assert_eq!(now["state"], state, "{now}");
        assert_eq!(now["failed"], 0, "{now}");
        host.stop().await;
        assert_eq!(zips(), 0);
        // The host's own service is another one and goes on.
        let own = reqwest::Client::new()
            .get(format!("http://{}/v1/stream/{song}/download", source.addr))
            .bearer_auth(&source.tokens.full)
            .send();
        assert_eq!(own.await.unwrap().status(), 200);
    }
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_copies_the_authorized_radio_listing_even_after_an_album_correction() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("src");
    let source = host_services(&data).await;
    let share_dir = dir.path().join("share");
    let mut managed = config(&share_dir);
    managed.remote_manage = true;
    let host = start_embedded(source.service.ctx.clone(), source.bus.clone(), managed)
        .await
        .unwrap();
    let net = Net {
        host: &host,
        http: client(&share_dir),
    };
    let owner = owner_token(&host, &net.http).await;
    let store = &source.service.ctx.store;
    let mut a = Track {
        id: "radio_song:abc".into(),
        provider: "radio_song".into(),
        provider_id: "abc".into(),
        artist: "Artist".into(),
        title: "Song".into(),
        album: Some("Studio".into()),
        ..Default::default()
    };
    let b = Track {
        id: "radio_song:abc#uncoded".into(),
        provider_id: "abc#uncoded".into(),
        album: Some("Live".into()),
        ..a.clone()
    };
    store.save_track(&a).unwrap();
    store.save_track(&b).unwrap();
    let shared = store.create_collection("Shared").unwrap().id;
    let target = store.create_collection("Destination").unwrap().id;
    store
        .add_to_collection(&shared, std::slice::from_ref(&a))
        .unwrap();
    a.album = b.album.clone();
    store.update_track(&a).unwrap();
    let lists = json!({"mode":"selected","playlists":[shared,target]});
    result(
        &net.owner(
            &owner,
            "set_guest_access",
            json!({"permissions":{
                "libraryAccess":{"playlists":lists},"editPlaylists":lists
            }}),
        )
        .await,
    );
    let invite = host
        .invite(InviteRequest {
            role: Role::Guest,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let (status, _, cookie) = net
        .join(invite["code"].as_str().unwrap(), "Editor", "web")
        .await;
    assert_eq!(status, 200);
    let add = |id: &str| json!({"playlistId":target,"trackIds":[id]});
    let (_, added) = net
        .cookie_call(&cookie, "add_tracks_to_playlist", add(&a.id))
        .await;
    assert_eq!(result(&added)["added"], 1);
    let (status, denied) = net
        .cookie_call(&cookie, "add_tracks_to_playlist", add(&b.id))
        .await;
    assert!(refused(status, &denied));
    let copy = store.create_collection("Host copy").unwrap().id;
    let hydrated = store.get_track(&a.id).unwrap().unwrap();
    assert_eq!(hydrated.album, b.album);
    burrata_service::shared::edit_collection_entries(store, None, &copy, &[hydrated], false)
        .unwrap();
    drop(net);
    host.stop().await;
    source.shutdown().await;
    let reopened = burrata_engine::storage_open::open_store(&data.join("burrata.sqlite")).unwrap();
    for playlist in [&target, &copy] {
        let rows = reopened.list_tracks("collection", Some(playlist)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, a.id);
    }
    assert!(reopened
        .guest_playlist_entry_ids(&target)
        .unwrap()
        .contains(&a.id));
    assert!(!reopened
        .track_in_shared_playlists(&b.id, Some(&[shared, target]))
        .unwrap());
}
