//! Synthetic Wikidata, ListenBrainz and MusicBrainz answers from a loopback server.
use super::*;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

fn id(number: u32) -> String {
    format!("00000000-0000-4000-8000-{number:012}")
}

/// (number, listeners, first release date, type, secondary type)
const RELEASES: &[(u32, u64, &str, &str, Option<&str>)] = &[
    (1, 900, "1971-03-01", "Album", None),
    (2, 800, "1972", "Album", Some("Compilation")),
    (3, 700, "1973-05", "Album", Some("Live")),
    (4, 600, "1969-01-01", "Album", None), // MusicBrainz dates it before the period
    (5, 500, "1974-01-01", "Single", None),
    (6, 400, "1975-01-01", "Album", None),
    (7, 950, "1976-01-01", "Album", None), // only in the all-time top list
    (8, 0, "1977-01-01", "Album", None),   // nobody listens to it
    (9, 300, "1978-01-01", "Album", Some("Soundtrack")),
];

#[derive(Clone, Default)]
struct Fixture {
    musicbrainz_busy: Arc<AtomicBool>,
    all_down: Arc<AtomicBool>,
    asked: Arc<Mutex<Vec<String>>>,
}

type Reply = Result<Json<Value>, StatusCode>;

impl Fixture {
    fn note(&self, what: impl Into<String>) -> Result<(), StatusCode> {
        self.asked.lock().unwrap().push(what.into());
        if self.all_down.load(Ordering::SeqCst) {
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
        Ok(())
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

async fn wikidata(State(f): State<Fixture>, Query(q): Query<HashMap<String, String>>) -> Reply {
    f.note(format!("wikidata {}", q["query"]))?;
    let rows: Vec<Value> = RELEASES
        .iter()
        .filter(|row| row.0 != 7)
        .flat_map(|row| {
            let mut found = json!({"mbid":{"value": id(row.0)}});
            if row.0 == 9 {
                // Wikidata knows this one as a live album although its type does not say so.
                found["kind"] = json!({"value":"http://www.wikidata.org/entity/Q209939"});
            }
            [found.clone(), found]
        })
        .chain([json!({"mbid":{"value":"not an id"}})])
        .collect();
    Ok(Json(json!({"results":{"bindings":rows}})))
}

async fn popularity(State(f): State<Fixture>, Json(body): Json<Value>) -> Reply {
    f.note("popularity")?;
    Ok(Json(json!(body["release_group_mbids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|wanted| {
            let row = RELEASES.iter().find(|r| json!(id(r.0)) == *wanted);
            json!({"release_group_mbid": wanted,
                "total_user_count": row.map(|r| r.1).filter(|n| *n > 0)})
        })
        .collect::<Vec<_>>())))
}

async fn top(State(f): State<Fixture>) -> Reply {
    f.note("top")?;
    Ok(Json(json!({"payload":{"release_groups":[
        {"release_group_mbid": id(7)}, {"release_group_mbid": id(1)},
        {"release_group_mbid": null}]}})))
}

async fn musicbrainz(State(f): State<Fixture>, Query(q): Query<HashMap<String, String>>) -> Reply {
    f.note("musicbrainz")?;
    if f.musicbrainz_busy.load(Ordering::SeqCst) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let groups: Vec<Value> = RELEASES
        .iter()
        .filter(|row| q["query"].contains(&id(row.0)))
        .map(|row| {
            json!({"id": id(row.0), "title": format!("Release {}", row.0),
                "first-release-date": row.2, "primary-type": row.3,
                "secondary-types": row.4.into_iter().collect::<Vec<_>>(),
                "artist-credit": [{"name":"Fixture", "joinphrase":" & ", "artist":{"id": id(100)}},
                    {"name":"Friend", "artist":{"id": id(101)}}]})
        })
        .collect();
    Ok(Json(json!({"release-groups": groups})))
}

async fn metadata(State(f): State<Fixture>, Query(q): Query<HashMap<String, String>>) -> Reply {
    f.note("metadata")?;
    let found: serde_json::Map<String, Value> = RELEASES
        .iter()
        .filter(|row| q["release_group_mbids"].contains(&id(row.0)))
        .map(|row| {
            (
                id(row.0),
                json!({"artist":{"name":"Fixture","artists":[{"artist_mbid": id(100)}]},
                    "release_group":{"name": format!("Release {}", row.0), "date": row.2,
                        "type": row.3}}),
            )
        })
        .collect();
    Ok(Json(Value::Object(found)))
}

async fn service() -> (ArtistService, Fixture) {
    let fixture = Fixture::default();
    let app = Router::new()
        .route("/sparql", get(wikidata))
        .route("/1/popularity/release-group", post(popularity))
        .route("/1/stats/sitewide/release-groups", get(top))
        .route("/1/metadata/release_group/", get(metadata))
        .route("/ws/2/release-group", get(musicbrainz))
        .with_state(fixture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store =
        Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
    let mut artists = ArtistService::new(store).unwrap();
    artists.use_artist_fixture_endpoints(&origin);
    (artists, fixture)
}

fn seventies() -> PeriodQuery {
    PeriodQuery {
        // Not a whole decade, so the file that comes with the app does not answer.
        from_year: 1970,
        to_year: 1978,
        limit: 20,
        ..Default::default()
    }
}

fn numbers(page: &PeriodPage) -> Vec<u32> {
    page.items
        .iter()
        .map(|item| item.release_group_mbid[24..].parse().unwrap())
        .collect()
}

#[tokio::test]
async fn ranks_by_listeners_dates_by_musicbrainz_and_says_what_it_left_out() {
    let (artists, fixture) = service().await;
    let query = PeriodQuery {
        country_code: Some("de".into()),
        genre: Some("Krautrock".into()),
        ..seventies()
    };
    let page = artists.period_popularity(&query).await.unwrap();
    // 4 is dated earlier, 5 is a single, 8 has no listeners; 2, 3 and 9 are compilation or live.
    assert_eq!(numbers(&page), [1, 6]);
    assert_eq!((page.left_out, page.next_offset), (3, None));
    assert!(!page.incomplete);
    assert_eq!(page.items[0].artist, "Fixture & Friend");
    assert_eq!(page.items[1].rank, 2);
    let asked = fixture.asked();
    assert!(asked[0].contains("wdt:P297 \"DE\""), "{}", asked[0]);
    assert!(asked[0].contains("\"krautrock music\"@en"));
    // A country or genre choice does not use the all-time top list.
    assert!(!asked.iter().any(|request| request == "top"));

    // Every type, compilations too, from the saved candidates: only the dates are left.
    let all = artists
        .period_popularity(&PeriodQuery {
            kind: PeriodKind::All,
            include_compilations: true,
            limit: 3,
            ..query.clone()
        })
        .await
        .unwrap();
    assert_eq!(numbers(&all), [1, 2, 3]);
    assert_eq!((all.left_out, all.next_offset), (0, Some(3)));
    let rest = artists
        .period_popularity(&PeriodQuery {
            kind: PeriodKind::All,
            include_compilations: true,
            offset: 3,
            ..query
        })
        .await
        .unwrap();
    assert_eq!(numbers(&rest), [5, 6, 9]);
    assert_eq!(fixture.asked().len(), asked.len(), "nothing asked again");
}

#[tokio::test]
async fn busy_musicbrainz_falls_back_and_a_failure_is_not_saved() {
    let (artists, fixture) = service().await;
    fixture.all_down.store(true, Ordering::SeqCst);
    let query = PeriodQuery {
        country_code: Some("PL".into()),
        ..seventies()
    };
    assert_eq!(
        artists.period_popularity(&query).await,
        Err(PeriodError::Unavailable)
    );
    fixture.all_down.store(false, Ordering::SeqCst);
    fixture.musicbrainz_busy.store(true, Ordering::SeqCst);
    let page = artists.period_popularity(&query).await.unwrap();
    // Wikidata still marks its live album; the other marks are MusicBrainz's alone.
    assert_eq!(numbers(&page), [1, 2, 3, 6]);
    assert_eq!(page.left_out, 1);
    assert!(fixture.asked().iter().any(|request| request == "metadata"));
}

#[tokio::test]
async fn the_world_list_adds_the_all_time_top_once_it_is_dated() {
    let (artists, fixture) = service().await;
    let first = artists.period_popularity(&seventies()).await.unwrap();
    assert!(first.incomplete);
    assert_eq!(numbers(&first), [1, 6]);
    for _ in 0..200 {
        if artists.saved_period(TOP).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = artists.period_popularity(&seventies()).await.unwrap();
    assert!(!second.incomplete);
    assert_eq!(numbers(&second), [7, 1, 6]);
    assert_eq!(fixture.asked().iter().filter(|r| *r == "top").count(), 1);
}

#[tokio::test]
async fn a_decade_answers_at_once_from_the_file_and_an_old_saved_list_is_renewed() {
    let (artists, fixture) = service().await;
    fixture.all_down.store(true, Ordering::SeqCst);
    let decade = PeriodQuery {
        from_year: 1970,
        to_year: 1979,
        limit: 20,
        ..Default::default()
    };
    let page = artists.period_popularity(&decade).await.unwrap();
    assert_eq!(page.items.len(), 20);
    assert_eq!(page.next_offset, Some(20));
    assert!(page.items[0].listeners >= page.items[19].listeners);
    assert!(page
        .items
        .iter()
        .all(|item| item.first_released.starts_with("197")));

    // An old list is shown as it is, and renewed behind the answer.
    let query = PeriodQuery {
        country_code: Some("BR".into()),
        ..seventies()
    };
    artists.save_period(
        &scope(&query).unwrap().key(),
        &Saved {
            at: "2000-01-01T00:00:00+00:00".into(),
            rows: Vec::new(),
        },
    );
    let old = artists.period_popularity(&query).await.unwrap();
    assert!(old.items.is_empty() && old.as_of.starts_with("2000"));
    fixture.all_down.store(false, Ordering::SeqCst);
    for _ in 0..200 {
        let page = artists.period_popularity(&query).await.unwrap();
        if !page.items.is_empty() {
            assert!(!page.as_of.starts_with("2000"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the old list was never renewed");
}

#[test]
fn the_starting_file_is_small_and_complete() {
    assert!(STARTING.len() < 120 * 1024, "{}", STARTING.len());
    for from in (1950..=2020).step_by(10) {
        let (as_of, rows, _) = starting_rows(&Scope {
            from,
            to: from + 9,
            country: None,
            genre: None,
        })
        .unwrap_or_else(|| panic!("{from}s"));
        assert!(DateTime::parse_from_rfc3339(&as_of).is_ok());
        assert!(rows.len() <= STARTING_ROWS && rows.len() >= 50, "{from}s");
        assert!(rows.windows(2).all(|w| w[0].listeners >= w[1].listeners));
    }
}

#[test]
fn refuses_years_countries_genres_and_pages_out_of_bounds() {
    let good = seventies();
    assert!(scope(&good).is_ok());
    for bad in [
        PeriodQuery {
            from_year: 1980,
            ..good.clone()
        },
        PeriodQuery {
            from_year: 1000,
            ..good.clone()
        },
        PeriodQuery {
            country_code: Some("DEU".into()),
            ..good.clone()
        },
        PeriodQuery {
            genre: Some("rock\" } ?x".into()),
            ..good.clone()
        },
        PeriodQuery {
            limit: 51,
            ..good.clone()
        },
        PeriodQuery {
            offset: 1001,
            ..good.clone()
        },
    ] {
        assert_eq!(scope(&bad), Err(PeriodError::Invalid));
    }
}
