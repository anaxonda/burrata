//! Concert tapes as ordinary tracks: identity, playback from that tape only, guests and names.
//! Synthetic metadata; no request leaves this process.
use burrata_core::{
    audio_quality::StreamingQuality,
    models::{LocalAsset, Track},
    portable_playlist::{serialize, PlaylistExportOptions, PlaylistInput},
};
use burrata_daemon::{
    chain::ChainConfig,
    embedded::{start_embedded, EmbeddedConfig, InviteRequest},
    guest_access::{may_stream_online, GuestPermissions},
    start,
    web::Role,
    DaemonConfig, RunningDaemon,
};
use burrata_providers::{
    playback_sources::resolve_with_trace_context,
    relisten::{playback, Relisten},
    setlistfm::SetlistFm,
};
use burrata_service::{handlers, Principal, ServiceCtx};
use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const ARTIST: &str = "artist_00000000000000000000000001";
const SHOW: &str = "show_00000000000000000000000002";
const TAPE: &str = "source_00000000000000000000000003";
const OTHER_TAPE: &str = "source_00000000000000000000000004";

/// The resolver and setlist.fm are one per process, and tests run side by side: a test holds
/// them alone, and gets its own record of the audio addresses asked about.
static PROCESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Record = Arc<Mutex<Vec<String>>>;

struct Alone {
    asked: Record,
    _held: tokio::sync::MutexGuard<'static, ()>,
}

async fn alone() -> Alone {
    Alone {
        _held: PROCESS.lock().await,
        asked: Record::default(),
    }
}

fn song(number: u32, tape: &str, title: &str, file: &str) -> Value {
    json!({"id": format!("track_{number:026}"), "artist_id": ARTIST, "show_id": SHOW,
        "source_id": tape, "track_position": number, "title": title, "duration": 200 + number,
        "mp3_url": format!("https://archive.org/download/{file}.mp3"),
        "flac_url": format!("https://archive.org/download/{file}.flac")})
}

async fn seed(asked: &Record) {
    let artist = json!({"id": ARTIST, "name": "Fixture Band", "slug": "fixture-band"});
    let mut foreign = song(13, TAPE, "Elsewhere", "x/13");
    foreign["mp3_url"] = json!("https://example.invalid/13.mp3");
    foreign["flac_url"] = Value::Null;
    let show = json!({"id": SHOW, "artist_id": ARTIST, "display_date": "1977-05-08",
    "imported_venue": {"artist_id": ARTIST, "id": "imported_venue_00000000000000000000000005",
        "name": "Barton Hall"},
    "sources": [
        {"id": TAPE, "artist_id": ARTIST, "show_id": SHOW, "recording_type": "SBD",
         "sets": [{"index": 1, "tracks": [
            song(11, TAPE, "Track 1", "a/11"), song(12, TAPE, "Second Song", "a/12"), foreign]}]},
        {"id": OTHER_TAPE, "artist_id": ARTIST, "show_id": SHOW, "recording_type": "AUD",
         "sets": [{"index": 1, "tracks": [song(21, OTHER_TAPE, "Opening", "b/21")]}]},
    ]});
    let relisten = Relisten::shared().unwrap();
    relisten
        .seed_show(&artist.to_string(), &show.to_string())
        .await
        .unwrap();
    let asked = asked.clone();
    relisten.set_test_hop(Arc::new(move |url| {
        asked.lock().unwrap().push(url.to_string());
        Box::pin(async move {
            Ok(match url.as_str() {
                // One song's file server sends the player somewhere else.
                "https://archive.org/download/a/12.flac"
                | "https://archive.org/download/a/12.mp3" => {
                    (302, Some("https://example.invalid/12.flac".into()))
                }
                "https://archive.org/download/a/11.flac" => {
                    (302, Some("https://ia801.us.archive.org/1/a/11.flac".into()))
                }
                _ => (200, None),
            })
        })
    }));
}

fn show_arguments(setlist: bool) -> Value {
    let mut arguments = json!({"artistId": ARTIST, "date": "1977-05-08", "showId": SHOW});
    if setlist {
        arguments["setlist"] = json!(true);
    }
    arguments
}

async fn open_show(ctx: &ServiceCtx) -> Value {
    handlers::call(ctx, "get_live_show", show_arguments(false))
        .await
        .unwrap()
}

async fn open_with_setlist(ctx: &ServiceCtx) -> Value {
    handlers::call(ctx, "get_live_show", show_arguments(true))
        .await
        .unwrap()
}

async fn play(ctx: &ServiceCtx, track: &Track) -> Result<String, String> {
    let (_stop, cancel) = tokio::sync::watch::channel(false);
    resolve_with_trace_context(
        &ctx.store,
        &ctx.acquisition,
        track,
        None,
        cancel,
        None,
        None,
        None,
    )
    .await
    .map(|source| source.source.input)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tape_song_keeps_its_identity_and_plays_only_from_its_tape() {
    let alone = alone().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    seed(&alone.asked).await;

    // Without a setlist.fm key nothing is added and nothing is asked.
    let result = open_show(ctx).await;
    assert!(result.get("setlist").is_none());
    assert!(
        !result.to_string().contains("/download/"),
        "no audio address"
    );
    let songs = &result["sources"][0]["tracks"];
    assert_eq!(songs[2]["playable"], false);
    assert!(songs[2].get("track").is_none());
    let track: Track = serde_json::from_value(songs[0]["track"].clone()).unwrap();
    assert_eq!(track.provider, "relisten");
    assert_eq!(track.title, "Track 1");
    assert_eq!(track.album.as_deref(), Some("1977-05-08 Barton Hall"));
    assert_eq!(track.version.as_deref(), Some("Live 1977-05-08"));
    assert_eq!(
        (track.track_number, track.duration_seconds),
        (Some(1), Some(211.0))
    );
    assert_eq!(track.provenance["concert"]["sourceId"], TAPE);
    assert_eq!(track.provenance["downloadable"], false);

    // Guests read their own list, filled when one of them opens the concert.
    GUEST_CALLER
        .scope(GuestSearchScope::default(), open_show(ctx))
        .await;
    // Liked, in a playlist, in the saved queue and read for history: the same song.
    let public = ctx.store.public_catalog_track(&track.id).unwrap().unwrap();
    assert_eq!(
        (&public.source_url, &public.version),
        (&track.source_url, &track.version)
    );
    ctx.store.set_favorite(&track, true).unwrap();
    let playlist = ctx.store.create_collection("Tapes").unwrap().id;
    ctx.store
        .replace_playlist_entries(&playlist, std::slice::from_ref(&track))
        .unwrap();
    let saved = ctx.store.get_track(&track.id).unwrap().unwrap();
    let history = ctx.store.history_page_tracks(&[&track.id]).unwrap();
    for copy in [&saved, &history[&track.id]] {
        assert_eq!(copy.provider_id, track.provider_id);
        assert_eq!(copy.source_url, track.source_url);
        assert_eq!(copy.title, track.title);
        assert_eq!(copy.provenance["concert"], track.provenance["concert"]);
    }

    // It still plays later, from a saved copy, after the redirect to a file server.
    assert_eq!(
        play(ctx, &saved).await.unwrap(),
        "https://ia801.us.archive.org/1/a/11.flac"
    );
    let second: Track = serde_json::from_value(songs[1]["track"].clone()).unwrap();
    assert_eq!(
        play(ctx, &second).await.unwrap_err(),
        playback::AUDIO_REFUSED
    );

    // A lossy quality choice takes the MP3 of the same song.
    let mut settings = ctx.store.settings().unwrap();
    let chosen = settings.streaming_quality;
    settings.streaming_quality = StreamingQuality::High;
    ctx.store.save_settings(&settings).unwrap();
    assert_eq!(
        play(ctx, &saved).await.unwrap(),
        "https://archive.org/download/a/11.mp3"
    );
    settings.streaming_quality = chosen;
    ctx.store.save_settings(&settings).unwrap();

    // A playlist download skips the tape song and says why; the run itself does not fail.
    let started = handlers::call(ctx, "download_playlist", json!({"playlistId": playlist}))
        .await
        .unwrap();
    let mut status = started.clone();
    for _ in 0..100 {
        if status["tracks"][0]["state"] == "skipped" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        status = handlers::call(
            ctx,
            "get_download_operation",
            json!({"operationId": started["operationId"]}),
        )
        .await
        .unwrap();
    }
    assert_eq!(status["tracks"][0]["state"], "skipped", "{status}");
    assert_eq!(status["tracks"][0]["reason"], playback::DOWNLOAD_REFUSED);

    // A missing tape or song is said so; the other tape is never taken instead.
    let mut gone = saved.clone();
    gone.provider_id = gone
        .provider_id
        .replace("00000000000000000000000003", "00000000000000000000000009");
    assert_eq!(play(ctx, &gone).await.unwrap_err(), playback::TAPE_GONE);
    let mut moved = saved.clone();
    moved.provider_id = moved
        .provider_id
        .replace("00000000000000000000000011", "00000000000000000000000021");
    assert_eq!(play(ctx, &moved).await.unwrap_err(), playback::SONG_GONE);

    let refused = handlers::call(
        ctx,
        "enqueue_download",
        json!({"trackId": track.id, "auto": true}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.message, playback::DOWNLOAD_REFUSED);

    // Guests follow the online-song rules.
    let mut guest = GuestPermissions::default();
    guest.search_online = false;
    assert!(!may_stream_online(&guest, &track.id, false));
    guest.search_online = true;
    assert!(may_stream_online(&guest, &track.id, false));
    guest.save_to_device = false;
    assert!(!may_stream_online(&guest, &track.id, true));

    // The owner's key fills only the missing name; a guest never uses it.
    SetlistFm::shared().set_test_answer(
        r#"{"setlist":[{"eventDate":"08-05-1977","url":"https://www.setlist.fm/setlist/f.html",
        "artist":{"name":"Fixture Band"},"venue":{"name":"Barton Hall"},
        "sets":{"set":[{"song":[{"name":"First Song"},{"name":"Second Song"},{"name":"Elsewhere"}]}]}}]}"#,
    );
    handlers::call(
        ctx,
        "save_connections",
        json!({"settings": {}, "setlistfmApiKey": "synthetic-key"}),
    )
    .await
    .unwrap();
    let as_guest = GUEST_CALLER
        .scope(GuestSearchScope::default(), open_show(ctx))
        .await;
    assert!(as_guest.get("setlist").is_none());
    assert_eq!(as_guest["sources"][0]["tracks"][0]["title"], "Track 1");
    assert!(as_guest.get("setlistAvailable").is_none());
    let guest_asks = GUEST_CALLER
        .scope(GuestSearchScope::default(), open_with_setlist(ctx))
        .await;
    assert!(guest_asks.get("setlist").is_none());
    // A read-only credential reads the concert but never spends the owner's key.
    let read_only = burrata_service::catalog::registry()
        .dispatch(
            daemon.service.as_ref(),
            &daemon.service.idempotency,
            burrata_service::Request {
                name: "get_live_show".into(),
                arguments: show_arguments(true),
                principal: Principal::ReadOnly,
                dry_run: false,
                idempotency_key: None,
            },
        )
        .await
        .unwrap();
    assert!(read_only.get("setlist").is_none() && read_only.get("setlistAvailable").is_none());
    assert_eq!(read_only["sources"][0]["tracks"][0]["title"], "Track 1");
    // The concert answers without setlist.fm and says that it can be asked.
    let plain = open_show(ctx).await;
    assert!(plain.get("setlist").is_none());
    assert_eq!(plain["setlistAvailable"], true);
    assert_eq!(plain["sources"][0]["tracks"][0]["title"], "Track 1");
    let named = open_with_setlist(ctx).await;
    assert!(named.get("setlistAvailable").is_none());
    assert_eq!(
        ctx.store.get_track(&track.id).unwrap().unwrap().title,
        "First Song",
        "the saved song gets its name"
    );
    let first = &named["sources"][0]["tracks"][0];
    assert_eq!(first["track"]["title"], "First Song");
    assert_eq!(first["track"]["id"], track.id);
    assert_eq!(
        first["titleSource"]["url"],
        "https://www.setlist.fm/setlist/f.html"
    );
    assert_eq!(named["setlist"]["appliedSourceIds"], json!([TAPE]));
    // One song on the other tape, three in the setlist: shown beside it, not applied.
    assert_eq!(named["sources"][1]["tracks"][0]["title"], "Opening");
    assert!(!named.to_string().contains("synthetic-key"));
    // A playlist file names the tape; a library file of the same names does not stand in.
    imports_the_same_tape(ctx, &track).await;
    // The second song's file server sends every format away, so no audio is ever fetched here.
    guests_reach_the_tape_only_with_online_search(&daemon, &second, &alone.asked).await;
    daemon.shutdown().await;
}

/// A guest's browser asks the shared server for a tape song's audio.
async fn guests_reach_the_tape_only_with_online_search(
    daemon: &RunningDaemon,
    track: &Track,
    record: &Record,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EmbeddedConfig::new(dir.path().to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.remote_manage = true;
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    let host = start_embedded(daemon.service.ctx.clone(), daemon.bus.clone(), config)
        .await
        .unwrap();
    let pem = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let http = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{}", host.addr().port());
    let owner = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired: Value = http
        .post(format!("{base}/v1/pair/device"))
        .json(&json!({"code": owner["code"], "name": "owner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut answers = Vec::new();
    for search_online in [false, true] {
        let set: Value = http
            .post(format!("{base}/v1/call"))
            .bearer_auth(paired["token"].as_str().unwrap())
            .json(
                &json!({"name": "set_guest_access", "arguments": {"permissions":
                {"library": {"mode": "none"}, "searchOnline": search_online}}}),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(set["isError"], false, "{set}");
        let invite = host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let joined = http
            .post(format!("{base}/v1/web/pair"))
            .header("x-burrata-request", "1")
            .header("origin", &base)
            .json(&json!({"code": invite["code"], "name": "Ann", "client": "web"}))
            .send()
            .await
            .unwrap();
        let cookie = joined.headers()["set-cookie"].to_str().unwrap().to_owned();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        record.lock().unwrap().clear();
        let status = http
            .get(format!("{base}/v1/stream/{}", track.id.replace(':', "%3A")))
            .header("cookie", &cookie)
            .header("origin", &base)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        let asked = record.lock().unwrap().clone();
        answers.push((status, asked));
    }
    assert_eq!(answers[0].0, 403, "without online search");
    assert!(answers[0].1.is_empty(), "{:?}", answers[0].1);
    // Allowed: the request reaches the song's own tape, where this fixture's server refuses it.
    assert_ne!(answers[1].0, 403, "with online search");
    assert!(
        answers[1]
            .1
            .iter()
            .any(|url| url.contains("/download/a/12.")),
        "{:?}",
        answers[1].1
    );
    host.stop().await;
}

async fn imports_the_same_tape(ctx: &ServiceCtx, track: &Track) {
    let saved = ctx.store.get_track(&track.id).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.wav");
    std::fs::write(&path, b"not played").unwrap();
    let mut copy = saved.clone();
    (copy.id, copy.provider, copy.provider_id) =
        ("local:copy".into(), "local".into(), "copy".into());
    copy.provenance = Value::Null;
    copy.source_url = String::new();
    copy.asset_id = Some("asset-copy".into());
    copy.local_path = Some(path.to_string_lossy().into_owned());
    copy.local_availability = "available".into();
    ctx.store
        .save_asset(&LocalAsset {
            id: "asset-copy".into(),
            recording_id: String::new(),
            path: path.to_string_lossy().into_owned(),
            hash: "hash-copy".into(),
            source_codec: "pcm_s16le".into(),
            final_codec: "pcm_s16le".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(8_000),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: saved.duration_seconds,
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: copy,
        })
        .unwrap();
    let text = serialize(
        &PlaylistInput::from_tracks("From a friend", std::slice::from_ref(&saved)),
        &PlaylistExportOptions::default(),
    )
    .unwrap();
    let preview = handlers::call(
        ctx,
        "preview_portable_playlist_import",
        json!({"text": text}),
    )
    .await
    .unwrap();
    assert_eq!(preview["entries"][0]["status"], "exactSource", "{preview}");
    let imported = handlers::call(
        ctx,
        "apply_portable_playlist_import",
        json!({"text": text, "previewId": preview["previewId"],
            "expectedSourceHash": preview["sourceHash"]}),
    )
    .await
    .unwrap();
    let songs = ctx
        .store
        .list_tracks("collection", imported["collection"]["id"].as_str())
        .unwrap();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].id, track.id);
    assert_eq!(songs[0].provenance["explicitSourceLock"], true);
}

/// A daemon that has not opened the concert, with its shared server and the owner paired.
struct Shared {
    daemon: RunningDaemon,
    host: burrata_daemon::embedded::EmbeddedHost,
    http: reqwest::Client,
    base: String,
    owner: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn shared(asked: &Record) -> Shared {
    let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut config = DaemonConfig::new(dirs.0.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    seed(asked).await;
    let mut config = EmbeddedConfig::new(dirs.1.path().to_path_buf(), 0);
    config.bind_ip = "127.0.0.1".parse().unwrap();
    config.lan_only = false;
    config.remote_manage = true;
    config.chain = ChainConfig {
        disable_tailscale: true,
        ..Default::default()
    };
    let host = start_embedded(daemon.service.ctx.clone(), daemon.bus.clone(), config)
        .await
        .unwrap();
    let pem = std::fs::read(dirs.1.path().join("tls/cert.pem")).unwrap();
    let http = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{}", host.addr().port());
    let invite = host
        .invite(InviteRequest {
            role: Role::Owner,
            ttl: None,
            network_wide: None,
        })
        .unwrap();
    let paired: Value = http
        .post(format!("{base}/v1/pair/device"))
        .json(&json!({"code": invite["code"], "name": "owner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    Shared {
        owner: paired["token"].as_str().unwrap().to_owned(),
        daemon,
        host,
        http,
        base,
        _dirs: dirs,
    }
}

impl Shared {
    /// A guest's browser session with online search and "save to device".
    async fn guest(&self) -> String {
        let set: Value = self
            .http
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(&self.owner)
            .json(
                &json!({"name": "set_guest_access", "arguments": {"permissions":
                {"library": {"mode": "none"}, "searchOnline": true, "saveToDevice": true}}}),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(set["isError"], false, "{set}");
        let invite = self
            .host
            .invite(InviteRequest {
                role: Role::Guest,
                ttl: None,
                network_wide: None,
            })
            .unwrap();
        let joined = self
            .http
            .post(format!("{}/v1/web/pair", self.base))
            .header("x-burrata-request", "1")
            .header("origin", &self.base)
            .json(&json!({"code": invite["code"], "name": "Ann", "client": "web"}))
            .send()
            .await
            .unwrap();
        let cookie = joined.headers()["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    fn get(&self, cookie: &str, path: &str) -> reqwest::RequestBuilder {
        self.http
            .get(format!("{}{path}", self.base))
            .header("cookie", cookie)
            .header("origin", &self.base)
    }

    fn post(&self, cookie: &str, path: &str) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{path}", self.base))
            .header("cookie", cookie)
            .header("origin", &self.base)
            .header("x-burrata-request", "1")
    }
}

fn song_id(source: &str, number: u32) -> String {
    let key = |id: &str| id.rsplit('_').next().unwrap().to_owned();
    format!(
        "relisten%3A{}.{}.{}.{number:026}",
        key(ARTIST),
        key(SHOW),
        key(source)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concert_song_is_never_downloaded() {
    let alone = alone().await;
    let shared = shared(&alone.asked).await;
    let ctx = &shared.daemon.service.ctx;
    open_show(ctx).await;
    let id = song_id(TAPE, 12);
    let cookie = shared.guest().await;
    let path = format!("/v1/stream/{id}/download");
    alone.asked.lock().unwrap().clear();
    for (who, query) in [
        ("guest", ""),
        ("guest", "?format=aac"),
        ("guest", "?prepare=1"),
        ("owner", ""),
        ("owner", "?format=opus"),
    ] {
        let request = if who == "owner" {
            shared
                .http
                .get(format!("{}{path}{query}", shared.base))
                .bearer_auth(&shared.owner)
        } else {
            shared.get(&cookie, &format!("{path}{query}"))
        };
        let answer = request.send().await.unwrap();
        let status = answer.status().as_u16();
        let body = answer.text().await.unwrap();
        assert_eq!(status, 403, "{who} {query}: {body}");
        assert!(body.contains("DOWNLOAD_REFUSED"), "{who} {query}: {body}");
    }
    // A zip file gets no concert song either.
    let started: Value = shared
        .post(&cookie, "/v1/zip")
        .json(&json!({"tracks": [{"id": id.replace("%3A", ":")}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut zip = Value::Null;
    for _ in 0..200 {
        zip = shared
            .get(
                &cookie,
                &format!("/v1/zip/{}", started["id"].as_str().unwrap()),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if zip["state"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(zip["state"], "failed", "{zip}");
    // Refused before any lookup of the tape's files.
    assert!(
        alone.asked.lock().unwrap().is_empty(),
        "{:?}",
        alone.asked.lock()
    );
    shared.host.stop().await;
    shared.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_gets_the_same_answer_whatever_the_owner_has_opened() {
    let alone = alone().await;
    let shared = shared(&alone.asked).await;
    let ctx = &shared.daemon.service.ctx;
    let cookie = shared.guest().await;
    // A song the owner will open and one a guest only asks to see.
    let (seen, played) = (song_id(TAPE, 11), song_id(TAPE, 12));
    let visible = || async {
        shared
            .post(&cookie, "/v1/web/records/visible")
            .json(&json!({"trackIds": [seen.replace("%3A", ":")]}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let stream = |id: String| {
        let request = shared.get(&cookie, &format!("/v1/stream/{id}"));
        async move { request.send().await.unwrap().status().as_u16() }
    };
    let before = visible().await;
    // Never opened by anyone here: a public concert song still plays. Its file server
    // sends the player away in this fixture, so nothing is fetched.
    let first = stream(played.clone()).await;
    assert_ne!(first, 403);

    let result = open_show(ctx).await;
    let track: Track =
        serde_json::from_value(result["sources"][0]["tracks"][0]["track"].clone()).unwrap();
    let mut edited = track.clone();
    edited.title = "My private name".into();
    ctx.store.cache_track(&edited).unwrap();
    ctx.store.set_favorite(&edited, true).unwrap();

    assert_eq!(visible().await, before, "the owner's catalog shows through");
    assert_eq!(stream(played.clone()).await, first);
    shared.host.stop().await;
    shared.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_spends_the_setlist_key() {
    let alone = alone().await;
    use burrata_service::device_sync::{Caller, CALLER};
    let shared = shared(&alone.asked).await;
    let ctx = &shared.daemon.service.ctx;
    SetlistFm::shared().set_test_answer(r#"{"setlist":[]}"#);
    handlers::call(
        ctx,
        "save_connections",
        json!({"settings": {}, "setlistfmApiKey": "synthetic-key"}),
    )
    .await
    .unwrap();
    let device = |owner| Caller {
        device_id: "phone".into(),
        name: "Phone".into(),
        owner,
        local: false,
        connections_only: false,
    };
    // A paired device with Control rights dispatches as full, but is not the owner.
    let opened = CALLER.scope(device(false), open_show(ctx)).await;
    assert!(opened.get("setlistAvailable").is_none(), "{opened}");
    let asked = CALLER.scope(device(false), open_with_setlist(ctx)).await;
    assert!(asked.get("setlist").is_none(), "{asked}");
    let owner = CALLER.scope(device(true), open_show(ctx)).await;
    assert_eq!(owner["setlistAvailable"], true);

    // A guest opening the concert leaves the owner's stored listing as it is.
    let mut track: Track =
        serde_json::from_value(owner["sources"][0]["tracks"][0]["track"].clone()).unwrap();
    track.title = "My private name".into();
    ctx.store.cache_track(&track).unwrap();
    GUEST_CALLER
        .scope(GuestSearchScope::default(), open_show(ctx))
        .await;
    assert_eq!(
        ctx.store.get_track(&track.id).unwrap().unwrap().title,
        "My private name"
    );
    shared.host.stop().await;
    shared.daemon.shutdown().await;
}
