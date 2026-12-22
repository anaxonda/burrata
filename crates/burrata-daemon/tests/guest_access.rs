//! Guest listening end to end on the embedded server: per-guest permission switches enforced
//! server-side on tools, results and streams.
#![cfg(not(windows))]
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
    assert_eq!(stream(&hidden_track, false).await, 403);
    assert_ne!(stream(&shared_track, false).await, 403);
    assert_eq!(
        stream(&shared_track, true).await,
        403,
        "save to their device is off"
    );

    // The host flips switches for this one guest; enforcement follows at once.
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
    let deadline = access["admission"]["expiresAt"].as_u64().unwrap();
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
    assert_eq!(access["admission"]["code"], resume_code);
    assert_eq!(access["admission"]["expiresAt"], deadline);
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
    assert_eq!(sign(&shared).await.unwrap().status().as_u16(), 403);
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
    for _ in 0..2 {
        let (_, body) = net.cookie_call(cookie, "party_start", json!({})).await;
        assert_eq!(result(&body), &json!({"active": true}));
    }
    let party = net.owner(&owner, "get_party", json!({})).await;
    assert_eq!(result(&party)["settings"]["shareLibrary"], true);
    assert_eq!(result(&party)["settings"]["autoStart"], false);
    assert!(result(&party)["link"]["code"].is_string());
    let (_, me) = net
        .cookie_call(cookie, "get_my_permissions", json!({}))
        .await;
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
