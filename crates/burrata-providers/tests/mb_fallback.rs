//! What people see while musicbrainz.org is busy and Lidarr's copy answers.
//! An integration test: the library's unit-test build is too large for a
//! shared development machine.
use axum::{extract::OriginalUri, http::StatusCode, routing::get, Json, Router};
use burrata_providers::artists::{
    ArtistCredentials, ArtistReleaseRef, ArtistService, PlaceError, PlaceRelationship,
};
use burrata_providers::test_support::open_store;
use burrata_store::storage::{GuestSearchScope, GUEST_CALLER, GUEST_CATALOG};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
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
                (
                    StatusCode::from_u16(status).unwrap(),
                    [("retry-after", "1")],
                )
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
        .browse_release_tracks(&release(), Some(&artist()), &ArtistCredentials::default())
        .await
        .unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].title, "One");
    assert_eq!(tracks[0].provenance["recordingId"], id(21));
    assert_eq!(tracks[0].provenance["releaseId"], id(EDITION));
    assert_eq!(tracks[0].provenance["partialMetadata"], true);
    assert_eq!(tracks[0].isrc, None);

    // Matching reads stay official, with a readable refusal.
    let error = f
        .service
        .get_release_tracks(&release(), &artist(), &ArtistCredentials::default())
        .await
        .unwrap_err();
    assert_eq!(error, BUSY);
}

#[tokio::test]
async fn the_official_answer_replaces_the_copy_with_the_same_track_ids() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(|_| Ok(copy_album()), |_, _| (0, Ok(official_release()))).await;
    let read = || async {
        f.service
            .browse_release_tracks(&release(), Some(&artist()), &ArtistCredentials::default())
            .await
            .unwrap()
    };
    let first = read().await;
    assert_eq!(first[0].provenance["partialMetadata"], true);
    let second = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let tracks = read().await;
            if tracks[0].isrc.is_some() {
                return tracks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(second[0].provenance["partialMetadata"].is_null());
    assert_eq!(
        first.iter().map(|track| &track.id).collect::<Vec<_>>(),
        second.iter().map(|track| &track.id).collect::<Vec<_>>()
    );
    assert_eq!(f.official.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failing_or_unsuitable_copy_leaves_the_official_server() {
    let _turn = ONE_AT_A_TIME.lock().await;
    // A various-artists album is declined; so is a copy that errors.
    let various = || {
        let mut album = copy_album();
        album["artistid"] = VARIOUS.into();
        album["artists"][0]["id"] = VARIOUS.into();
        for track in album["Releases"][0]["Tracks"].as_array_mut().unwrap() {
            track["ArtistId"] = VARIOUS.into();
        }
        album
    };
    for copy in [Ok(various()), Err(500)] {
        let f = fixture(
            move |_| copy.clone(),
            |path, _| {
                if path.starts_with("release-group/") {
                    (
                        0,
                        Ok(json!({"releases":[{"id":id(EDITION),"status":"Official"}]})),
                    )
                } else {
                    (0, Ok(official_release()))
                }
            },
        )
        .await;
        let tracks = f
            .service
            .browse_release_tracks(&release(), Some(&artist()), &ArtistCredentials::default())
            .await
            .unwrap();
        assert!(tracks[0].provenance["partialMetadata"].is_null());
        assert!(tracks[0].isrc.is_some());
    }
}

#[tokio::test]
async fn artist_page_and_albums_come_from_the_copy_while_official_is_busy() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(|_| Ok(copy_artist()), busy).await;
    let credentials = ArtistCredentials::default();
    let profile = f
        .service
        .browse_artist_profile(&artist(), &credentials)
        .await
        .unwrap();
    assert_eq!(profile.artist.name, "Band");
    assert_eq!(profile.releases.items[0].title, "Album");
    assert_eq!(profile.releases.items[0].release.id, id(GROUP));
    assert!(profile.releases.items[0].credits.is_empty());
    assert!(!profile.warnings.iter().any(|w| w.contains("unavailable")));

    let page = f
        .service
        .browse_artist_discography(&artist(), None, &credentials)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.source_coverage[0].status, "partial");
    assert!(page.warnings.is_empty());
    assert_eq!(page.next_cursor, None);

    // Identity reads do not take the copy.
    let strict = f
        .service
        .get_artist_discography(&artist(), None, &credentials)
        .await
        .unwrap();
    assert!(strict.items.is_empty());
    assert!(f
        .service
        .get_artist_profile(&artist(), &credentials)
        .await
        .is_err());
}

#[tokio::test]
async fn searches_never_show_a_raw_status() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(|_| Err(500), busy).await;
    let error = f
        .service
        .search_artists("Band", 1, 5, &ArtistCredentials::default())
        .await
        .unwrap_err();
    assert!(error.contains(BUSY), "{error}");
    assert!(!error.contains("HTTP"), "{error}");
}

#[tokio::test]
async fn country_search_retries_then_falls_back_to_a_saved_answer() {
    let _turn = ONE_AT_A_TIME.lock().await;
    // Two refusals, one answer, then refusals for good.
    let f = fixture(
        |_| Err(404),
        |_, before| match before {
            2 => (
                0,
                Ok(json!({"offset":0,"count":1,"artists":[
                    {"id":id(ARTIST),"name":"Band","country":"CL"}]})),
            ),
            _ => (0, Err(503)),
        },
    )
    .await;
    let list = || {
        f.service
            .list_artists_by_area(CHILE, PlaceRelationship::Any, None, 0, 25)
    };
    let (_, page) = list().await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.saved_at, None);
    assert_eq!(f.official.load(Ordering::SeqCst), 3);

    // The hour-long cache expires.
    f.service
        .store()
        .set_provider_cache(
            "artists.places.musicbrainz.artist-search.v1",
            "(beginarea:\"Chile\" OR area:\"Chile\" OR country:CL):0:25",
            &json!({}),
            0,
        )
        .unwrap();
    let (_, page) = list().await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.saved_at.is_some());

    // Nothing saved for another page.
    let refused = f
        .service
        .list_artists_by_area(CHILE, PlaceRelationship::Any, None, 25, 25)
        .await;
    assert!(matches!(refused, Err(PlaceError::Busy)));
}

fn official_albums() -> Value {
    json!({"release-group-count":1,"release-groups":[
        {"id":id(GROUP),"title":"Album","first-release-date":"2020-03-04"}]})
}

#[tokio::test]
async fn a_slow_or_refusing_official_server_does_not_hold_back_the_album_list() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let credentials = ArtistCredentials::default();

    let f = fixture(|_| Ok(copy_artist()), busy).await;
    // Let the process-wide rate limit pass.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let started = Instant::now();
    let page = f
        .service
        .browse_artist_discography(&artist(), None, &credentials)
        .await
        .unwrap();
    let taken = started.elapsed();
    assert!(taken < Duration::from_secs(1), "{taken:?}");
    assert_eq!(page.source_coverage[0].status, "partial");

    let f = fixture(|_| Ok(copy_artist()), |_, _| (3000, Ok(official_albums()))).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let subject = artist();
    let read = || {
        f.service
            .browse_artist_discography(&subject, None, &credentials)
    };
    let started = Instant::now();
    let page = read().await.unwrap();
    let taken = started.elapsed();
    assert!(taken >= Duration::from_millis(1400), "{taken:?}");
    assert!(taken < Duration::from_millis(2500), "{taken:?}");
    assert_eq!(page.items[0].release_date, None);
    // The official request carries on and the next visit has the dates.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let page = read().await.unwrap();
    assert_eq!(page.items[0].release_date.as_deref(), Some("2020-03-04"));
    assert_eq!(f.official.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_listening_guest_gets_the_copy_without_background_requests() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(
        |path| {
            Ok(if path.starts_with("album/") {
                copy_album()
            } else {
                copy_artist()
            })
        },
        busy,
    )
    .await;
    let guest = GuestSearchScope {
        listening_guest: true,
        ..Default::default()
    };
    let visit = async {
        let credentials = ArtistCredentials::default();
        let tracks = f
            .service
            .browse_release_tracks(&release(), Some(&artist()), &credentials)
            .await
            .unwrap();
        assert_eq!(tracks.len(), 2);
        // The copy answered before the official server was asked.
        assert_eq!(f.official.load(Ordering::SeqCst), 0);
        let profile = f
            .service
            .browse_artist_profile(&artist(), &credentials)
            .await
            .unwrap();
        assert_eq!(profile.artist.name, "Band");
        assert_eq!(profile.releases.items[0].title, "Album");
        let page = f
            .service
            .browse_artist_discography(&artist(), None, &credentials)
            .await
            .unwrap();
        assert_eq!(page.items.len(), 1);
    };
    GUEST_CALLER
        .scope(guest, GUEST_CATALOG.scope((), visit))
        .await;
    // Nothing keeps asking once the guest has an answer.
    let asked = f.official.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(f.official.load(Ordering::SeqCst), asked);
    let mapping = f
        .service
        .store()
        .get_artist_mapping("musicbrainz", &id(ARTIST))
        .unwrap();
    assert_eq!(mapping, None);
}

#[tokio::test]
async fn the_artist_card_finds_the_artist_and_the_copys_biography_while_official_is_busy() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let f = fixture(
        |path| {
            let mut artist = copy_artist();
            artist["overview"] = "A synthetic biography.".into();
            Ok(if path.starts_with("search/") {
                json!([artist])
            } else {
                artist
            })
        },
        busy,
    )
    .await;
    let credentials = ArtistCredentials::default();
    let page = f
        .service
        .search_artists_quick("Band", 1, 20, &credentials)
        .await
        .unwrap();
    assert_eq!(page.results[0].artist.id, id(ARTIST));
    let profile = f
        .service
        .browse_artist_profile(&artist(), &credentials)
        .await
        .unwrap();
    assert_eq!(profile.biography.as_deref(), Some("A synthetic biography."));
    assert_eq!(profile.biography_source.as_deref(), Some("Lidarr metadata"));
}
