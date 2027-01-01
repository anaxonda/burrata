//! What people see while musicbrainz.org is busy and Lidarr's copy answers.
//! An integration test: the library's unit-test build is too large for a
//! shared development machine.
use axum::{extract::OriginalUri, http::StatusCode, routing::get, Json, Router};
use burrata_providers::artists::{
    ArtistCredentials, ArtistReleaseRef, ArtistService,
};
use burrata_providers::test_support::open_store;
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

const BUSY: &str = "MusicBrainz is busy. Try again in a moment.";
const CHILE: &str = "82d5f4d6-aed4-3ff5-81d1-5363ac6e97a7";
const VARIOUS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

// The official rate limit is process-wide; queued tests would look slow.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
const ARTIST: u32 = 1;
const GROUP: u32 = 2;
const EDITION: u32 = 3;

fn copy_artist() -> Value {
    json!({"id":id(ARTIST),"artistname":"Band","sortname":"Band","links":[],
        "artistaliases":["The Band"],"genres":["Folk"],
        "Albums":[{"Id":id(GROUP),"Title":"Album","Type":"Album","SecondaryTypes":[]}]})
}
fn copy_album() -> Value {
    let track = |n: u32, name: &str| {
        json!({"Id":id(10 + n),"RecordingId":id(20 + n),"ArtistId":id(ARTIST),"TrackName":name,
            "TrackNumber":n.to_string(),"TrackPosition":n,"DurationMs":1000 * n,"MediumNumber":1})
    };
    json!({"id":id(GROUP),"title":"Album","artistid":id(ARTIST),"artists":[copy_artist()],
        "Releases":[{"Id":id(EDITION),"Title":"Album","Status":"Official","ReleaseDate":"2020-03-04",
            "TrackCount":2,"Label":["Label"],"Media":[{"Position":1,"Format":"CD"}],
            "Tracks":[track(1, "One"), track(2, "Two")]}]})
}
fn official_release() -> Value {
    json!({"id":id(EDITION),"title":"Album","date":"2020-03-04",
        "artist-credit":[{"name":"Band","artist":{"id":id(ARTIST),"name":"Band"}}],
        "media":[{"position":1,"track-count":2,"tracks":[
            {"id":id(11),"number":"1","position":1,"title":"One",
                "recording":{"id":id(21),"isrcs":["GBAYE0000001"]}},
            {"id":id(12),"number":"2","position":2,"title":"Two","recording":{"id":id(22)}}]}]})
}
fn release() -> ArtistReleaseRef {
    serde_json::from_value(json!({
        "release":{"provider":"musicbrainz","id":id(GROUP)},"title":"Album",
        "sourceUrl":format!("https://musicbrainz.org/release-group/{}", id(GROUP)),"credits":[],
    }))
    .unwrap()
}
fn artist() -> burrata_providers::artists::ArtistRef {
    serde_json::from_value(json!({"provider":"musicbrainz","id":id(ARTIST)})).unwrap()
}

type Answer = Result<Value, u16>;

struct Fixture {
    service: ArtistService,
    server: tokio::task::JoinHandle<()>,
    official: Arc<AtomicUsize>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// `copy` answers `/lidarr/...`; `official` answers `/ws/2/...` after a delay
/// in milliseconds, given how many official requests came before.
async fn fixture(
    copy: impl Fn(&str) -> Answer + Send + Sync + 'static,
    official: impl Fn(&str, usize) -> (u64, Answer) + Send + Sync + 'static,
) -> Fixture {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let routes = Arc::new((copy, official));
    let app = Router::new().fallback(get(move |OriginalUri(uri): OriginalUri| {
        let path = uri.path().trim_start_matches('/');
        let (delay, answer) = match path.strip_prefix("lidarr/") {
            Some(path) => (0, routes.0(path)),
            None => routes.1(
                path.trim_start_matches("ws/2/"),
                counter.fetch_add(1, Ordering::SeqCst),
            ),
        };
        async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            answer.map(Json).map_err(|status| {
                (StatusCode::from_u16(status).unwrap(), [("retry-after", "1")])
            })
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store = Arc::new(open_store(Path::new(":memory:")).unwrap());
    let mut service = ArtistService::new(store).unwrap();
    service.use_artist_fixture_endpoints(&origin);
    Fixture {
        service,
        server,
        official: hits,
    }
}

fn busy(_: &str, _: usize) -> (u64, Answer) {
    (0, Err(503))
}

#[tokio::test]
async fn album_tracks_come_from_the_copy_while_official_is_busy() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(|_| Ok(copy_album()), busy).await;
    let tracks = f
        .service
        .get_release_tracks(&release(), &artist(), &ArtistCredentials::default())
        .await
        .unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].title, "One");
}
