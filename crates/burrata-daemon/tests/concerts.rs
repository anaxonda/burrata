//! Concert tapes as ordinary tracks: identity, playback from that tape only, guests and names.
//! Synthetic metadata; no request leaves this process.
use burrata_core::{audio_quality::StreamingQuality, models::Track};
use burrata_daemon::{
    guest_access::{may_stream_online, GuestPermissions},
    start, DaemonConfig,
};
use burrata_providers::{
    playback_sources::resolve_with_trace_context,
    relisten::{playback, Relisten},
    setlistfm::SetlistFm,
};
use burrata_service::{handlers, ServiceCtx};
use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
use serde_json::{json, Value};
use std::sync::Arc;

const ARTIST: &str = "artist_00000000000000000000000001";
const SHOW: &str = "show_00000000000000000000000002";
const TAPE: &str = "source_00000000000000000000000003";
const OTHER_TAPE: &str = "source_00000000000000000000000004";

fn song(number: u32, tape: &str, title: &str, file: &str) -> Value {
    json!({"id": format!("track_{number:026}"), "artist_id": ARTIST, "show_id": SHOW,
        "source_id": tape, "track_position": number, "title": title, "duration": 200 + number,
        "mp3_url": format!("https://archive.org/download/{file}.mp3"),
        "flac_url": format!("https://archive.org/download/{file}.flac")})
}

async fn seed() {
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
    relisten.set_test_hop(Arc::new(|url| {
        Box::pin(async move {
            Ok(match url.as_str() {
                // One song's file server sends the player somewhere else.
                "https://archive.org/download/a/12.flac" => {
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

async fn open_show(ctx: &ServiceCtx) -> Value {
    handlers::call(
        ctx,
        "get_live_show",
        json!({"artistId": ARTIST, "date": "1977-05-08", "showId": SHOW}),
    )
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
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    seed().await;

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
    let named = open_show(ctx).await;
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
    daemon.shutdown().await;
}
