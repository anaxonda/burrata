use super::*;
use std::{collections::HashSet, time::Instant};

const FIRST: &str = "artists.search.display-first.v2";
const ARTISTS: &str = "artists.search.musicbrainz";

#[derive(Default)]
pub(super) struct Backoff {
    failures: u8,
    until: Option<Instant>,
}

impl Backoff {
    pub(super) fn paused(&self) -> bool {
        self.until.is_some_and(|until| until > Instant::now())
    }

    pub(super) fn record(&mut self, ok: bool) {
        if ok {
            *self = Self::default();
            return;
        }
        self.failures += 1;
        if self.failures >= 3 {
            self.until = Some(Instant::now() + Duration::from_secs(30));
            self.failures = 0;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Browse,
    Candidates,
    Complete,
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Artist,
    Album,
}

impl Kind {
    fn field(self) -> &'static str {
        match self {
            Self::Artist => "artists",
            Self::Album => "release-groups",
        }
    }

    fn cache(self, q: &str, page: u32, size: u32) -> (&'static str, String) {
        let q = q.to_lowercase();
        match self {
            Self::Artist => (ARTISTS, format!("{q}:{page}:{size}")),
            Self::Album if size == PAGE_SIZE => (
                MUSICBRAINZ_RELEASE_GROUP_SEARCH_CACHE,
                format!("v2:{q}:{page}"),
            ),
            Self::Album => (
                MUSICBRAINZ_RELEASE_GROUP_SEARCH_CACHE,
                format!("v3:{q}:{page}:{size}"),
            ),
        }
    }

    // A partial conversion could hide a joint credit even on the last page.
    fn mirror_rows(self, data: &Value, limit: u32) -> Option<Vec<Value>> {
        let raw = data.as_array()?;
        if raw.len() > limit as usize {
            return None;
        }
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for item in raw {
            let row = match self {
                Self::Artist => {
                    let mut row = crate::lidarr_metadata::artist(item)?;
                    row["aliases"] = item["aliases"].clone();
                    row
                }
                Self::Album => crate::lidarr_metadata::album(item)?,
            };
            if !seen.insert(row["id"].as_str()?.to_ascii_lowercase()) {
                return None;
            }
            rows.push(row);
        }
        Some(rows)
    }

    fn has_rows(self, data: &Value) -> bool {
        data[self.field()]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| self.usable(r)))
    }

    fn usable(self, row: &Value) -> bool {
        match self {
            Self::Artist => parse_musicbrainz_artist(row).is_some(),
            Self::Album => parse_musicbrainz_release_group(row).is_some(),
        }
    }
}

// Display ordering only. A sort name or Lidarr alias is never an identity proof.
fn rank(query: &str, row: &Value) -> u8 {
    let matches = |s: &str| exact_musicbrainz_alias(query, s);
    if row["name"].as_str().is_some_and(matches) {
        return 0;
    }
    if row["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().or_else(|| vetted_musicbrainz_alias(a)))
        .any(matches)
    {
        return 1;
    }
    let key = matching::normalize(query);
    if !key.is_empty()
        && ["name", "sort-name"].iter().any(|&k| {
            row[k]
                .as_str()
                .is_some_and(|s| matching::normalize(s) == key)
        })
    {
        return 2;
    }
    3
}

impl ArtistService {
    async fn mirror_search(&self, kind: Kind, query: &str, size: u32, mode: Mode) -> Option<Value> {
        let (path, cache) = match kind {
            Kind::Artist => ("search/artist", "artists.search.lidarr.artist.v1"),
            Kind::Album => ("search/album", "artists.search.lidarr.album.v1"),
        };
        let limit = size + 1;
        let key = format!("{}:{limit}", query.to_lowercase());
        let cached = self.store.get_provider_cache(cache, &key).ok().flatten();
        let cold = cached.is_none();
        let data = if let Some(data) = cached {
            Some(data)
        } else {
            if self.search_backoff.lock().ok()?.paused() {
                return None;
            }
            self.lidarr_get(
                path,
                &[("query", query.to_owned()), ("limit", limit.to_string())],
            )
            .await
            .ok()
        };
        let validated = data.and_then(|data| {
            let rows = kind.mirror_rows(&data, limit)?;
            Some((data, rows))
        });
        if cold {
            self.search_backoff
                .lock()
                .ok()?
                .record(validated.is_some());
        }
        let (data, mut rows) = validated?;
        let more = rows.len() > size as usize;
        if rows.is_empty() || (mode == Mode::Candidates && more) {
            return None;
        }
        if cold {
            let _ = self
                .store
                .set_provider_cache(cache, &key, &data, SEARCH_TTL);
        }
        if matches!(kind, Kind::Artist) {
            rows.sort_by_key(|row| rank(query, row));
            for row in &mut rows {
                row.as_object_mut()?.remove("aliases");
            }
        }
        Some(json!({(kind.field()): rows, "lidarr":true, "more":more}))
    }

    async fn official_page(
        &self,
        kind: Kind,
        query: &str,
        page: u32,
        size: u32,
    ) -> Result<Value, String> {
        let (path, term) = match kind {
            Kind::Artist => ("artist", musicbrainz_artist_query_with_aliases(query)),
            Kind::Album => (
                "release-group",
                musicbrainz_release_group_search_query(query),
            ),
        };
        let (cache, key) = kind.cache(query, page, size);
        self.musicbrainz_json(
            path,
            &[
                ("query", term),
                ("limit", size.to_string()),
                ("offset", ((page - 1) * size).to_string()),
            ],
            cache,
            &key,
            SEARCH_TTL,
        )
        .await
    }

    async fn first_page(
        &self,
        kind: Kind,
        query: &str,
        size: u32,
        mode: Mode,
    ) -> Result<Value, String> {
        let (cache, key) = kind.cache(query, 1, size);
        if let Some(data) = self.store.get_provider_cache(cache, &key)? {
            if kind.has_rows(&data) {
                return Ok(data);
            }
        }
        // Only the bounded mirror fill survives a lost race. Poll the same
        // official future again on mirror failure, including after the hedge.
        let service = self.clone();
        let term = query.to_owned();
        let mut mirror =
            tokio::spawn(async move { service.mirror_search(kind, &term, size, mode).await });
        let official = self.official_page(kind, query, 1, size);
        tokio::pin!(official);
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(700), &mut mirror).await {
            if let Ok(Some(data)) = result {
                return Ok(data);
            }
            return official.await;
        }
        tokio::select! {
            result = &mut mirror => match result {
                Ok(Some(data)) => Ok(data),
                _ => official.await,
            },
            result = &mut official => {
                if result.as_ref().is_ok_and(|data| kind.has_rows(data)) {
                    return result;
                }
                mirror.await.ok().flatten().map(Ok).unwrap_or(result)
            }
        }
    }

    pub(super) async fn catalog_page(
        &self,
        kind: Kind,
        query: &str,
        page: u32,
        size: u32,
        mode: Mode,
    ) -> Result<Value, String> {
        if mode == Mode::Complete || crate::storage::catalog_request_is_read_only() {
            return self.official_page(kind, query, page, size).await;
        }
        if mode == Mode::Candidates {
            return self.first_page(kind, query, size, mode).await;
        }
        let field = kind.field();
        let key = format!("{field}:{}:{size}", query.to_lowercase());
        let first = self.store.get_provider_cache(FIRST, &key)?;
        if page == 1 {
            if let Some(data) = first {
                return Ok(data);
            }
            let mut data = self.first_page(kind, query, size, mode).await?;
            if data["lidarr"] == true {
                if matches!(kind, Kind::Artist) {
                    for row in data[field].as_array().into_iter().flatten() {
                        if let Some(id) = row["id"].as_str() {
                            self.record_library_url_links("artist", "musicbrainz", id, row);
                            let _ = self.store.set_provider_cache(
                                "artists.catalog-identity.lidarr.v1",
                                id,
                                row,
                                PROFILE_TTL,
                            );
                        }
                    }
                }
                let _ = self
                    .store
                    .set_provider_cache(FIRST, &key, &data, SEARCH_TTL);
            } else if matches!(kind, Kind::Artist) {
                if let Some(rows) = data[field].as_array_mut() {
                    rows.sort_by_key(|r| rank(query, r));
                }
            }
            return Ok(data);
        }
        let Some(first) = first else {
            return self.official_page(kind, query, page, size).await;
        };
        // Provider order differs. Replay cached official batches from zero,
        // excluding exactly the displayed prefix (never the lookahead).
        let mut seen: HashSet<_> = first[field]
            .as_array()
            .into_iter()
            .flatten()
            .take(size as usize)
            .filter_map(|r| r["id"].as_str().map(str::to_ascii_lowercase))
            .collect();
        let skip = ((page - 2) * size) as usize;
        let mut rows = Vec::new();
        for batch in 1..=51 {
            let data = self.official_page(kind, query, batch, 100).await?;
            let items = data[field]
                .as_array()
                .ok_or("Missing MusicBrainz results")?;
            for row in items {
                if let Some(id) = row["id"].as_str() {
                    if seen.insert(id.to_ascii_lowercase()) && kind.usable(row) {
                        rows.push(row.clone());
                    }
                }
            }
            if rows.len() > skip + size as usize
                || items.is_empty()
                || data["count"].as_u64().unwrap_or(0) <= u64::from(batch) * 100
            {
                break;
            }
        }
        let more = rows.len() > skip + size as usize;
        let rows = rows
            .into_iter()
            .skip(skip)
            .take(size as usize)
            .collect::<Vec<_>>();
        Ok(json!({(field): rows, "more":more}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    type Params = Query<HashMap<String, String>>;
    fn id(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }
    fn artist(n: u32) -> Value {
        json!({"id":id(n),"artistname":format!("Artist {n}"),"links":[]})
    }
    fn album(n: u32) -> Value {
        json!({"id":id(n),"title":format!("Album {n}"),"artistid":id(1),"artists":[artist(1)]})
    }

    async fn fixture(app: Router) -> (ArtistService, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut service = ArtistService::new(store).unwrap();
        service.use_artist_fixture_endpoints(&origin);
        service.endpoints.lidarr = format!("{origin}/lidarr/");
        (service, server)
    }

    #[tokio::test]
    async fn short_mirror_page_with_joint_credit_falls_back_for_both_albums() {
        let app = Router::new()
            .route(
                "/lidarr/search/album",
                get(|| async {
                    let mut joint = album(2);
                    joint["artists"] = json!([artist(1), artist(2)]);
                    Json(json!([album(1), joint]))
                }),
            )
            .route(
                "/ws/2/release-group",
                get(|| async {
                    let mut joint = album(2);
                    joint["artist-credit"] = json!([
                        {"name":"A","artist":{"id":id(1),"name":"A"},"joinphrase":" & "},
                        {"name":"B","artist":{"id":id(2),"name":"B"}}
                    ]);
                    Json(json!({"count":2,"release-groups":[album(1), joint]}))
                }),
            );
        let (service, server) = fixture(app).await;
        let page = service
            .search_albums_for("musicbrainz", "Album", 1, &ArtistCredentials::default())
            .await
            .unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|r| r.release.id.clone())
                .collect::<Vec<_>>(),
            [id(1), id(2)]
        );
        assert_eq!(page.items[1].credits.len(), 2);
        assert_eq!(page.next_page, None);
        server.abort();
    }

    #[tokio::test]
    async fn three_malformed_successes_pause_the_mirror_on_the_fourth_lookup() {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new()
            .route(
                "/lidarr/search/artist",
                get(move || {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    async move {
                        Json(match n {
                            0 => json!({"error":"invalid"}),
                            1 => json!([{"id":"bad"}]),
                            2 => json!([artist(1), {"id":"bad"}]),
                            _ => json!([artist(1)]),
                        })
                    }
                }),
            )
            .route(
                "/ws/2/artist",
                get(|| async {
                    Json(json!({"count":1,"artists":[{"id":id(2),"name":"Official"}]}))
                }),
            );
        let (service, server) = fixture(app).await;
        for q in ["one", "two", "three", "four"] {
            assert_eq!(
                service.musicbrainz_suggestions(q).await.unwrap()[0].name,
                "Official"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        server.abort();
    }

    #[tokio::test]
    async fn full_pages_skip_official_then_replay_from_zero_without_gaps() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = Router::new()
            .route(
                "/lidarr/search/artist",
                get(|q: Params| async move {
                    assert_eq!(q["limit"], "6");
                    Json((1..=6).map(artist).collect::<Vec<_>>())
                }),
            )
            .route(
                "/lidarr/search/album",
                get(|q: Params| async move {
                    assert_eq!(q["limit"], "26");
                    Json((1..=26).map(album).collect::<Vec<_>>())
                }),
            )
            .route(
                "/ws/2/artist",
                get(move |q: Params| {
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(q["offset"], "0");
                        let rows = [7, 1, 6, 2, 8, 3, 9, 4, 10, 5, 11]
                            .map(|n| json!({"id":id(n),"name":format!("Official {n}")}));
                        Json(json!({"count":11,"artists":rows}))
                    }
                }),
            )
            .route(
                "/ws/2/release-group",
                get(|q: Params| async move {
                    assert_eq!(q["offset"], "0");
                    Json(
                        json!({"count":4,"release-groups":[album(27),album(2),album(26),album(1)]}),
                    )
                }),
            );
        let (service, server) = fixture(app).await;
        let credentials = ArtistCredentials::default();
        let suggestions = service.musicbrainz_suggestions("Artist 6").await.unwrap();
        assert_eq!(suggestions.len(), 5);
        assert_eq!(suggestions[0].name, "Artist 6");
        let page = |n| service.search_artists_for("musicbrainz", "Artist", n, 5, &credentials);
        let first = page(1).await.unwrap();
        assert!(first.has_more && first.total.is_none());
        assert_eq!(first.results.len(), 5);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let second = page(2).await.unwrap();
        assert!(second.has_more);
        assert_eq!(
            second
                .results
                .iter()
                .map(|r| r.artist.id.clone())
                .collect::<Vec<_>>(),
            [7, 6, 8, 9, 10].map(id)
        );
        let third = page(3).await.unwrap();
        assert!(!third.has_more);
        assert_eq!(third.results[0].artist.id, id(11));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let albums = service
            .search_albums_for("musicbrainz", "Album", 1, &credentials)
            .await
            .unwrap();
        assert_eq!(albums.items.len(), 25);
        assert_eq!(albums.next_page, Some(2));
        let albums = service
            .search_albums_for("musicbrainz", "Album", 2, &credentials)
            .await
            .unwrap();
        assert_eq!(
            albums
                .items
                .iter()
                .map(|r| r.release.id.clone())
                .collect::<Vec<_>>(),
            [id(27), id(26)]
        );
        assert_eq!(albums.next_page, None);
        server.abort();
    }

    #[tokio::test]
    async fn display_ranks_fixture_aliases_but_matching_keeps_official_order_and_evidence() {
        let fixtures: Vec<Value> = [
            include_str!("../../tests/fixtures/search-names/cho-yong-pil.json"),
            include_str!("../../tests/fixtures/search-names/fairuz.json"),
            include_str!("../../tests/fixtures/search-names/aliki-vougiouklaki.json"),
            include_str!("../../tests/fixtures/search-names/lata-mangeshkar.json"),
            include_str!("../../tests/fixtures/search-names/vera-grv.json"),
        ]
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
        let mirror = fixtures.iter().rev().map(|r| json!({
            "id":r["id"], "artistname":r["name"], "sortname":r["sort-name"], "links":[],
            "aliases": if r["name"] == "조용필" { Value::Null } else { r["aliases"].clone() }
        })).collect::<Vec<_>>();
        let official = fixtures.clone();
        let app = Router::new()
            .route(
                "/lidarr/search/artist",
                get(move |q: Params| {
                    let rows = if q["limit"] == "7" {
                        Vec::new()
                    } else {
                        mirror.clone()
                    };
                    async move { Json(rows) }
                }),
            )
            .route(
                "/ws/2/artist",
                get(move || {
                    let rows = official.clone();
                    async move { Json(json!({"count":5,"artists":rows})) }
                }),
            );
        let (service, server) = fixture(app).await;
        for (query, expected) in [
            "cho yong pil",
            "Fairouz",
            "Aliki Vougiouklaki",
            "Lata Mangeshkar",
            "Vera GRV",
        ]
        .into_iter()
        .zip(fixtures)
        {
            let rows = service.musicbrainz_suggestions(query).await.unwrap();
            assert_eq!(rows[0].artist.id, expected["id"].as_str().unwrap());
            assert!(rows[0].name_aliases.is_empty());
            let strict = service
                .search_artists(query, 1, 5, &ArtistCredentials::default())
                .await
                .unwrap();
            assert_eq!(strict.results[0].name, "조용필");
            assert!(!strict.results[0].name_aliases.is_empty());
            let official = service
                .search_artists_for("musicbrainz", query, 1, 6, &ArtistCredentials::default())
                .await
                .unwrap();
            assert_eq!(rows[0].artist, official.results[0].artist);
        }
        server.abort();
    }

    #[tokio::test]
    async fn failed_hedge_waits_for_usable_mirror_without_retrying() {
        let started = Arc::new(tokio::sync::Notify::new());
        let wait = started.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = Router::new()
            .route(
                "/lidarr/search/artist",
                get(move || {
                    let wait = wait.clone();
                    async move {
                        wait.notified().await;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Json(json!([artist(1)]))
                    }
                }),
            )
            .route(
                "/ws/2/artist",
                get(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    async { StatusCode::SERVICE_UNAVAILABLE }
                }),
            );
        let (service, server) = fixture(app).await;
        let rows = service.musicbrainz_suggestions("Artist").await.unwrap();
        assert_eq!(rows[0].name, "Artist 1");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn hedge_warms_late_response_and_failures_fall_back_once_then_pause() {
        let calls = Arc::new(AtomicUsize::new(0));
        let official = calls.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let mirror = hits.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        let wait = release.clone();
        let app =
            Router::new()
                .route(
                    "/lidarr/search/artist",
                    get(move |q: Params| {
                        let wait = wait.clone();
                        let mirror = mirror.clone();
                        async move {
                            mirror.fetch_add(1, Ordering::SeqCst);
                            match q["query"].as_str() {
                                "slow" => wait.notified().await,
                                "timeout" => tokio::time::sleep(Duration::from_secs(5)).await,
                                "bad" => return Ok(Json(json!([{"id":"bad"}]))),
                                "empty" => return Ok(Json(json!([]))),
                                _ => return Err(StatusCode::INTERNAL_SERVER_ERROR),
                            }
                            Ok(Json(json!([artist(1)])))
                        }
                    }),
                )
                .route(
                    "/ws/2/artist",
                    get(move || {
                        official.fetch_add(1, Ordering::SeqCst);
                        async move {
                            Json(json!({"count":1,"artists":[{"id":id(2),"name":"Official"}]}))
                        }
                    }),
                );
        let (service, server) = fixture(app).await;
        let start = Instant::now();
        assert_eq!(
            service.musicbrainz_suggestions("slow").await.unwrap()[0].name,
            "Official"
        );
        assert!(start.elapsed() >= Duration::from_millis(600));
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), async {
            while service
                .store
                .get_provider_cache("artists.search.lidarr.artist.v1", "slow:6")
                .unwrap()
                .is_none()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(service
            .store
            .get_provider_cache(FIRST, "artists:slow:5")
            .unwrap()
            .is_none());
        // A valid empty result resets the streak between malformed and transport failures.
        for q in ["bad", "empty", "timeout", "500", "again"] {
            assert_eq!(
                service.musicbrainz_suggestions(q).await.unwrap()[0].name,
                "Official"
            );
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.search_backoff.lock().unwrap().until.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        service.musicbrainz_suggestions("paused").await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 7);
        assert_eq!(hits.load(Ordering::SeqCst), 6);
        server.abort();
    }
}
