//! Read-only Relisten catalog metadata. No access to the library or player.
mod cache;
mod collections;
pub mod download;
pub mod playback;
#[cfg(test)]
mod tests;
mod wire;
pub use collections::{
    valid_collection_id, Collection, CollectionFilter, CollectionPage, CollectionShow,
};

use cache::Cache;
use chrono::{Datelike, NaiveDate};
use futures_util::future::join_all;
use reqwest::{Client, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::sync::Semaphore;

pub const PROVIDER: &str = "relisten";
pub const MAX_PAGE: usize = 50;
pub const MAX_OFFSET: usize = 10_000;
pub const MAX_SONGS: usize = 6;
pub const MAX_VIEWED_SHOWS: usize = 4;
pub const MAX_QUERY: usize = 120;
pub const MAX_CURSOR: usize = 512;
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_SOURCES: usize = 40;
const MAX_TRACKS_PER_SOURCE: usize = 100;
const MAX_TRACKS_PER_SHOW: usize = 1000;
const MAX_PERFORMANCES: usize = 12;
const API: &str = "https://api.relisten.net/api/v4";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveError {
    Invalid,
    NotFound,
    Busy,
    RateLimited,
    Timeout,
    TooLarge,
    Unavailable,
    InvalidResponse,
}

type Result<T> = std::result::Result<T, LiveError>;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub musicbrainz_id: Option<String>,
    pub url: String,
    /// For an artist or event found only inside a collection: how many recordings it has there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recordings: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Venue {
    pub id: Option<String>,
    pub name: String,
    pub location: Option<String>,
    pub show_count: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Show {
    pub id: String,
    pub date: NaiveDate,
    pub venue: Option<Venue>,
    pub source_count: Option<u32>,
    pub url: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub id: String,
    pub name: String,
    pub url: String,
    pub tracks: Vec<Track>,
    #[serde(skip)]
    pub flac_24_bit: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub duration_seconds: Option<f64>,
    pub playable: bool,
    /// The setlist.fm page that gave this name, when the tape had none.
    #[serde(skip)]
    pub title_source: Option<String>,
    #[serde(skip)]
    pub audio: playback::Audio,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowDetails {
    pub show: Show,
    pub sources: Vec<Source>,
    pub truncated: bool,
    #[serde(skip)]
    pub artist: Artist,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowPage {
    pub shows: Vec<Show>,
    pub years: Vec<Year>,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Year {
    pub year: u16,
    pub show_count: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShowRef {
    pub id: String,
    pub date: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SongCoverage {
    Catalog,
    ViewedShows,
    Unavailable,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub id: String,
    pub title: String,
    pub performance_count: Option<u32>,
    pub shows: Vec<Show>,
    #[serde(skip)]
    aliases: Vec<String>,
}

type Performances = (Vec<Show>, bool);

pub struct Relisten {
    client: Client,
    requests: Semaphore,
    directory: Cache<(), Vec<Artist>>,
    artists: Cache<String, Artist>,
    venues: Cache<String, Vec<Venue>>,
    imported_shows: Cache<(String, String), Vec<Show>>,
    show_pages: Cache<(String, ShowFilter), ShowPage>,
    years: Cache<String, Vec<Year>>,
    year_shows: Cache<(String, u16), Vec<Show>>,
    shows: Cache<(String, String), ShowDetails>,
    songs: Cache<String, Vec<Song>>,
    collections: Cache<(), Vec<Collection>>,
    collection_artists: Cache<String, Vec<Artist>>,
    collection_shows: Cache<String, Vec<CollectionShow>>,
    performances: Cache<(String, String), Performances>,
    #[cfg(any(test, feature = "test-support"))]
    test_hop: std::sync::Mutex<Option<playback::Hop>>,
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub struct ShowFilter {
    pub date: Option<String>,
    pub year: Option<u16>,
    pub venue_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: usize,
}

impl Relisten {
    pub fn shared() -> Result<&'static Self> {
        static INSTANCE: OnceLock<Result<Relisten>> = OnceLock::new();
        INSTANCE
            .get_or_init(Self::new)
            .as_ref()
            .map_err(|error| *error)
    }

    fn new() -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Burrata/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| LiveError::Unavailable)?;
        Ok(Self {
            client,
            requests: Semaphore::new(6),
            directory: Cache::new(1, 3600),
            artists: Cache::new(64, 3600),
            venues: Cache::new(12, 900),
            imported_shows: Cache::new(12, 900),
            show_pages: Cache::new(24, 300),
            years: Cache::new(24, 900),
            year_shows: Cache::new(16, 900),
            shows: Cache::new(12, 900),
            songs: Cache::new(12, 900),
            collections: Cache::new(1, 86400),
            collection_artists: Cache::new(8, 86400),
            collection_shows: Cache::new(3, 86400),
            performances: Cache::new(24, 900),
            #[cfg(any(test, feature = "test-support"))]
            test_hop: Default::default(),
        })
    }

    async fn fetch<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        self.fetch_capped(request, MAX_BODY).await
    }

    async fn fetch_capped<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        cap: usize,
    ) -> Result<T> {
        let _permit = self.requests.try_acquire().map_err(|_| LiveError::Busy)?;
        let mut response = request
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(transport_error)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(LiveError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => return Err(LiveError::RateLimited),
            StatusCode::SERVICE_UNAVAILABLE => return Err(LiveError::Busy),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                return Err(LiveError::Invalid);
            }
            _ => return Err(LiveError::Unavailable),
        }
        let json = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.split(';').next() == Some("application/json"));
        if !json {
            return Err(LiveError::InvalidResponse);
        }
        if response
            .content_length()
            .is_some_and(|size| size > cap as u64)
        {
            return Err(LiveError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if chunk.len() > cap - bytes.len() {
                return Err(LiveError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| LiveError::InvalidResponse)
    }

    pub async fn search_artists(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Artist>, Option<usize>)> {
        let query = match_key(query);
        let directory = self
            .directory
            .get((), async {
                let rows: Vec<wire::Artist> = self
                    .fetch(self.client.get(format!("{API}/artists")))
                    .await?;
                Ok(rows.into_iter().filter_map(artist).collect())
            })
            .await?;
        let mut matches: Vec<_> = directory
            .iter()
            .filter_map(|artist| {
                let name = match_key(&artist.name);
                let rank =
                    if name == query || artist.musicbrainz_id.as_deref() == Some(query.as_str()) {
                        0
                    } else if name.starts_with(&query) {
                        1
                    } else if name.contains(&query) {
                        2
                    } else {
                        return None;
                    };
                Some((rank, name, artist))
            })
            .collect();
        let listed: HashSet<&str> = directory.iter().map(|row| row.id.as_str()).collect();
        // Two letters would match most of a collection.
        let only = if query.chars().count() >= 3 {
            self.collection_only_artists(&query, &listed).await
        } else {
            Vec::new()
        };
        matches.extend(only.iter().map(|artist| {
            let name = match_key(&artist.name);
            let rank = if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else {
                2
            };
            (rank, name, artist)
        }));
        matches.sort_unstable_by(|a, b| (&a.0, &a.1, &a.2.id).cmp(&(&b.0, &b.1, &b.2.id)));
        Ok(page(matches.iter().map(|(_, _, row)| *row), offset, limit))
    }

    async fn artist(&self, id: &str) -> Result<Arc<Artist>> {
        if !valid_artist_id(id) {
            return Err(LiveError::Invalid);
        }
        self.artists
            .get(id.to_owned(), async {
                let row = self
                    .fetch(self.client.get(format!("{API}/artists/{id}")))
                    .await?;
                artist(row)
                    .filter(|artist| artist.id == id)
                    .ok_or(LiveError::InvalidResponse)
            })
            .await
    }

    pub async fn list_venues(
        &self,
        artist_id: &str,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Venue>, Option<usize>)> {
        self.artist(artist_id).await?;
        let venues = self
            .venues
            .get(artist_id.to_owned(), async {
                let rows: Vec<wire::VenueEntry> = self
                    .fetch(self.client.get(format!("{API}/artists/{artist_id}/venues")))
                    .await?;
                let mut seen = HashSet::new();
                let mut venues: Vec<_> = rows
                    .into_iter()
                    .filter_map(|entry| venue(artist_id, entry.artist_venue, entry.imported_venue))
                    .filter(|row| seen.insert(row.id.clone()))
                    .collect();
                venues.sort_by_cached_key(|row| (match_key(&row.name), row.id.clone()));
                Ok(venues)
            })
            .await?;
        let query = query.map(match_key);
        let matches = venues.iter().filter(|venue| {
            query.as_ref().is_none_or(|q| {
                match_key(&venue.name).contains(q)
                    || venue
                        .location
                        .as_ref()
                        .is_some_and(|location| match_key(location).contains(q))
            })
        });
        Ok(page(matches, offset, limit))
    }

    pub async fn list_shows(
        &self,
        artist_id: &str,
        filter: ShowFilter,
        offset: usize,
    ) -> Result<Arc<ShowPage>> {
        let artist = self.artist(artist_id).await?;
        if filter.date.is_none() && filter.venue_id.is_none() {
            return self
                .list_year_shows(&artist, &filter, offset)
                .await
                .map(Arc::new);
        }
        if let Some(venue_id) = filter
            .venue_id
            .as_deref()
            .filter(|v| v.starts_with("imported_venue_"))
        {
            let rows = self
                .imported_shows
                .get((artist.id.clone(), venue_id.to_owned()), async {
                    let result: wire::ImportedVenueShows = self
                        .fetch(self.client.get(format!("{API}/imported-venues/{venue_id}")))
                        .await?;
                    if result.artist_id != artist.id || result.id != venue_id {
                        return Err(LiveError::NotFound);
                    }
                    let mut rows: Vec<_> = result
                        .shows
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|row| show(row, &artist))
                        .collect();
                    rows.sort_unstable_by(|a, b| (b.date, &b.id).cmp(&(a.date, &a.id)));
                    Ok(rows)
                })
                .await?;
            let date = filter.date.as_deref().and_then(calendar_date);
            let (shows, next_offset) = page(
                rows.iter().filter(|row| {
                    date.is_none_or(|date| row.date == date)
                        && filter
                            .year
                            .is_none_or(|year| row.date.year() == i32::from(year))
                }),
                offset,
                filter.limit,
            );
            return Ok(Arc::new(ShowPage {
                shows,
                years: Vec::new(),
                truncated: next_offset.is_some(),
                next_offset,
                next_cursor: None,
            }));
        }
        self.show_pages
            .get((artist.id.clone(), filter.clone()), async {
                let date = filter.date.as_deref().and_then(calendar_date);
                // The finder can omit imported shows when date filters are applied.
                // The dedicated exact-date endpoint includes them.
                let response = if let Some(date) = date {
                    let request = self
                        .client
                        .get(format!("{API}/artists/{artist_id}/shows/by-date/{date}"));
                    let rows = match self.fetch::<wire::Show>(request).await {
                        Ok(show) => vec![wire::ShowHit { show }],
                        Err(LiveError::NotFound) => Vec::new(),
                        Err(error) => return Err(error),
                    };
                    wire::ShowPage {
                        items: Some(rows),
                        next_cursor: None,
                    }
                } else {
                    let mut payload = json!({
                        "venue_id": filter.venue_id,
                        "limit": filter.limit,
                        "cursor": filter.cursor,
                    });
                    if let Some(year) = filter.year {
                        payload["years"] = json!({"min": year, "max": year});
                    }
                    let request = self
                        .client
                        .post(format!("{API}/artists/{artist_id}/shows/search"))
                        .json(&payload);
                    self.fetch(request).await?
                };
                let next_cursor = response.next_cursor.filter(|cursor| {
                    valid_cursor(cursor) && Some(cursor) != filter.cursor.as_ref()
                });
                let mut seen = HashSet::new();
                let shows = response
                    .items
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|hit| show(hit.show, &artist))
                    .filter(|row| {
                        date.is_none_or(|date| row.date == date)
                            && filter
                                .year
                                .is_none_or(|year| row.date.year() == i32::from(year))
                    })
                    .filter(|row| {
                        filter.venue_id.as_ref().is_none_or(|venue_id| {
                            row.venue
                                .as_ref()
                                .is_some_and(|venue| venue.id.as_ref() == Some(venue_id))
                        })
                    })
                    .filter(|row| seen.insert(row.id.clone()))
                    .take(filter.limit)
                    .collect();
                Ok(ShowPage {
                    shows,
                    years: Vec::new(),
                    truncated: next_cursor.is_some(),
                    next_cursor,
                    next_offset: None,
                })
            })
            .await
    }

    async fn list_year_shows(
        &self,
        artist: &Artist,
        filter: &ShowFilter,
        offset: usize,
    ) -> Result<ShowPage> {
        let years = self
            .years
            .get(artist.id.clone(), async {
                let rows: Vec<wire::Year> = self
                    .fetch(
                        self.client
                            .get(format!("{API}/artists/{}/years", artist.id)),
                    )
                    .await?;
                let mut years: Vec<_> = rows
                    .into_iter()
                    .filter(|row| row.artist_id == artist.id)
                    .filter_map(|row| {
                        Some(Year {
                            year: parse_year(row.year.as_deref()?)?,
                            show_count: row.show_count,
                        })
                    })
                    .collect();
                years.sort_unstable_by_key(|row| std::cmp::Reverse(row.year));
                years.dedup_by_key(|row| row.year);
                Ok(years)
            })
            .await?;
        let (selected, offset) = match (filter.year, filter.cursor.as_deref()) {
            (Some(year), None) => (Some(year), offset),
            (None, Some(cursor)) => {
                let (year, offset) = parse_year_cursor(cursor).ok_or(LiveError::Invalid)?;
                (Some(year), offset)
            }
            (None, None) => (years.first().map(|row| row.year), 0),
            _ => return Err(LiveError::Invalid),
        };
        let Some(year) = selected.filter(|year| years.iter().any(|row| row.year == *year)) else {
            return Ok(ShowPage {
                shows: Vec::new(),
                years: years.as_ref().clone(),
                truncated: false,
                next_cursor: None,
                next_offset: None,
            });
        };
        let shows = self
            .year_shows
            .get((artist.id.clone(), year), async {
                let request = self.client.get(format!(
                    "{API}/artists/{}/years/by-number/{year:04}",
                    artist.id
                ));
                let row: wire::YearShows = self.fetch(request).await?;
                if row.artist_id != artist.id
                    || row.year.as_deref().and_then(parse_year) != Some(year)
                {
                    return Err(LiveError::InvalidResponse);
                }
                let mut seen = HashSet::new();
                let mut shows: Vec<_> = row
                    .shows
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|row| show(row, artist))
                    .filter(|row| row.date.year() == i32::from(year) && seen.insert(row.id.clone()))
                    .collect();
                shows.sort_unstable_by(|a, b| (b.date, &b.id).cmp(&(a.date, &a.id)));
                Ok(shows)
            })
            .await?;
        let (shows, next_offset) = page(shows.iter(), offset, filter.limit);
        let (next_cursor, next_offset) = if filter.year.is_some() {
            (None, next_offset)
        } else {
            let next = next_offset.map(|offset| (year, offset)).or_else(|| {
                years
                    .iter()
                    .find(|row| row.year < year)
                    .map(|row| (row.year, 0))
            });
            (
                next.map(|(year, offset)| format!("year_{year:04}_{offset}")),
                None,
            )
        };
        Ok(ShowPage {
            shows,
            years: years.as_ref().clone(),
            truncated: next_cursor.is_some() || next_offset.is_some(),
            next_cursor,
            next_offset,
        })
    }

    pub async fn show_details(
        &self,
        artist_id: &str,
        id: &str,
        date: NaiveDate,
    ) -> Result<Arc<ShowDetails>> {
        let detail = self.load_show(artist_id, id).await?;
        if detail.show.date != date {
            return Err(LiveError::NotFound);
        }
        Ok(detail)
    }

    async fn load_show(&self, artist_id: &str, id: &str) -> Result<Arc<ShowDetails>> {
        if !valid_show_id(id) {
            return Err(LiveError::Invalid);
        }
        let artist = self.artist(artist_id).await?;
        self.shows
            .get((artist.id.clone(), id.to_owned()), async {
                let row: wire::ShowDetails = self
                    .fetch(self.client.get(format!("{API}/shows/{id}")))
                    .await?;
                let detail = show_details(row, &artist).ok_or(LiveError::NotFound)?;
                if detail.show.id != id {
                    return Err(LiveError::NotFound);
                }
                Ok(detail)
            })
            .await
    }

    fn hop(&self) -> playback::Hop {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hop) = self.test_hop.lock().unwrap().clone() {
            return hop;
        }
        playback::default_hop()
    }

    /// Put synthetic catalog records where the network would: offline tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn seed_show(&self, artist: &str, show: &str) -> Result<()> {
        let row: wire::Artist =
            serde_json::from_str(artist).map_err(|_| LiveError::InvalidResponse)?;
        let artist = self::artist(row).ok_or(LiveError::InvalidResponse)?;
        let row: wire::ShowDetails =
            serde_json::from_str(show).map_err(|_| LiveError::InvalidResponse)?;
        let detail = show_details(row, &artist).ok_or(LiveError::InvalidResponse)?;
        let key = (artist.id.clone(), detail.show.id.clone());
        self.artists
            .get(artist.id.clone(), async { Ok(artist) })
            .await?;
        self.shows.get(key, async { Ok(detail) }).await?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_hop(&self, hop: playback::Hop) {
        *self.test_hop.lock().unwrap() = Some(hop);
    }

    pub async fn search_songs(
        &self,
        artist_id: &str,
        query: &str,
        offset: usize,
        limit: usize,
        viewed: &[ShowRef],
    ) -> Result<(SongCoverage, Vec<Song>, bool, Option<usize>)> {
        let artist = self.artist(artist_id).await?;
        let index = self
            .songs
            .get(artist.id.clone(), async {
                let rows: Vec<wire::SongEntry> = match self
                    .fetch(self.client.get(format!("{API}/artists/{artist_id}/songs")))
                    .await
                {
                    Ok(rows) => rows,
                    Err(LiveError::NotFound) => Vec::new(),
                    Err(error) => return Err(error),
                };
                Ok(rows
                    .into_iter()
                    .filter_map(|entry| song(entry.song.or(entry.imported_song)?, artist_id))
                    .collect())
            })
            .await?;
        let query = match_key(query);
        if index.is_empty() {
            return self
                .viewed_songs(artist_id, &query, offset, limit, viewed)
                .await;
        }

        let mut hits: Vec<_> = index
            .iter()
            .filter(|song| {
                match_key(&song.title).contains(&query)
                    || song
                        .aliases
                        .iter()
                        .any(|alias| match_key(alias).contains(&query))
            })
            .collect();
        hits.sort_by_cached_key(|song| (match_key(&song.title) != query, match_key(&song.title)));
        let next_offset = (hits.len() > offset.saturating_add(limit)).then(|| offset + limit);
        let mut truncated = next_offset.is_some();
        let artist = &artist;
        let fetched = join_all(
            hits.into_iter()
                .skip(offset)
                .take(limit)
                .map(|song| async move {
                    let result = self.song_performances(artist, &song.id).await;
                    (song, result)
                }),
        )
        .await;
        let mut songs = Vec::new();
        for (hit, result) in fetched {
            let mut hit = hit.clone();
            // Some catalog entries have no mapped performances.
            match result {
                Ok(rows) => {
                    hit.shows = rows.0.clone();
                    truncated |= rows.1;
                }
                Err(LiveError::NotFound) => {}
                Err(_) => truncated = true,
            }
            songs.push(hit);
        }
        Ok((SongCoverage::Catalog, songs, truncated, next_offset))
    }

    async fn song_performances(&self, artist: &Artist, song_id: &str) -> Result<Arc<Performances>> {
        self.performances
            .get((artist.id.clone(), song_id.to_owned()), async {
                if song_id.starts_with("imported_song_") {
                    let response: wire::ImportedSongShows = self
                        .fetch(self.client.get(format!("{API}/imported-songs/{song_id}")))
                        .await?;
                    if response.artist_id != artist.id || response.id != song_id {
                        return Err(LiveError::InvalidResponse);
                    }
                    let mut seen = HashSet::new();
                    let mut shows = response
                        .shows
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|row| show(row, artist))
                        .filter(|row| seen.insert(row.id.clone()));
                    let preview = shows.by_ref().take(MAX_PERFORMANCES).collect();
                    return Ok((preview, shows.next().is_some()));
                }
                let limit = MAX_PERFORMANCES.to_string();
                let request = self
                    .client
                    .get(format!("{API}/artists/{}/performances", artist.id))
                    .query(&[("song_id", song_id), ("limit", limit.as_str())]);
                let response: wire::PerformancePage = self.fetch(request).await?;
                let mut seen = HashSet::new();
                let rows = response.items.unwrap_or_default();
                let truncated = response.next_cursor.is_some() || rows.len() > MAX_PERFORMANCES;
                let shows = rows
                    .into_iter()
                    .filter(|row| {
                        row.song_id.as_deref() == Some(song_id) && seen.insert(row.show_id.clone())
                    })
                    .filter_map(|row| {
                        let date = calendar_date(row.date.as_deref()?)?;
                        if !valid_show_id(&row.show_id) {
                            return None;
                        }
                        Some(Show {
                            id: row.show_id,
                            date,
                            url: show_url(artist, date),
                            source_count: row.eligible_source_count,
                            venue: text(row.venue, 200).map(|name| Venue {
                                name,
                                id: None,
                                location: None,
                                show_count: None,
                            }),
                        })
                    })
                    .take(MAX_PERFORMANCES)
                    .collect();
                Ok((shows, truncated))
            })
            .await
    }

    async fn viewed_songs(
        &self,
        artist_id: &str,
        query: &str,
        offset: usize,
        limit: usize,
        viewed: &[ShowRef],
    ) -> Result<(SongCoverage, Vec<Song>, bool, Option<usize>)> {
        if viewed.is_empty() {
            return Ok((SongCoverage::Unavailable, Vec::new(), false, None));
        }
        let results = join_all(viewed.iter().take(MAX_VIEWED_SHOWS).map(|reference| async {
            let date = calendar_date(&reference.date).ok_or(LiveError::Invalid)?;
            self.show_details(artist_id, &reference.id, date).await
        }))
        .await;
        let mut shows = Vec::new();
        for result in results {
            match result {
                Ok(show) => shows.push(show),
                Err(LiveError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        if shows.is_empty() {
            return Ok((SongCoverage::Unavailable, Vec::new(), false, None));
        }
        let (mut songs, truncated) = viewed_matches(
            &shows,
            query,
            offset.saturating_add(limit).saturating_add(1),
        );
        let next_offset = (songs.len() > offset.saturating_add(limit)).then(|| offset + limit);
        let songs = songs.drain(..).skip(offset).take(limit).collect();
        Ok((
            SongCoverage::ViewedShows,
            songs,
            truncated || next_offset.is_some(),
            next_offset,
        ))
    }
}

fn viewed_matches(shows: &[Arc<ShowDetails>], query: &str, limit: usize) -> (Vec<Song>, bool) {
    let mut matches = BTreeMap::new();
    let mut truncated = false;
    for detail in shows {
        truncated |= detail.truncated;
        for track in detail.sources.iter().flat_map(|source| &source.tracks) {
            let key = match_key(&track.title);
            if !key.contains(query) || key == "untitled track" {
                continue;
            }
            let song = matches.entry(key).or_insert_with(|| Song {
                id: track.id.clone(),
                title: track.title.clone(),
                aliases: Vec::new(),
                performance_count: None,
                shows: Vec::new(),
            });
            if !song.shows.iter().any(|show| show.id == detail.show.id) {
                song.shows.push(detail.show.clone());
                song.performance_count = Some(song.shows.len() as u32);
            }
        }
    }
    truncated |= matches.len() > limit;
    (matches.into_values().take(limit).collect(), truncated)
}

fn page<'a, T: Clone + 'a>(
    rows: impl Iterator<Item = &'a T>,
    offset: usize,
    limit: usize,
) -> (Vec<T>, Option<usize>) {
    let mut rows = rows.skip(offset);
    let page = rows.by_ref().take(limit).cloned().collect();
    (page, rows.next().map(|_| offset + limit))
}

fn transport_error(error: reqwest::Error) -> LiveError {
    if error.is_timeout() {
        LiveError::Timeout
    } else {
        LiveError::Unavailable
    }
}

pub fn valid_artist_id(value: &str) -> bool {
    canonical_id(value, "artist_")
}
pub fn valid_show_id(value: &str) -> bool {
    canonical_id(value, "show_")
}

pub fn valid_venue_id(value: &str) -> bool {
    canonical_id(value, "imported_venue_") || short_id(value, "venue_")
}

fn canonical_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|id| {
        id.len() == 26
            && matches!(id.as_bytes()[0], b'0'..=b'7')
            && id
                .bytes()
                .all(|byte| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&byte))
    })
}

fn short_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|id| {
        (8..=26).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

pub fn valid_cursor(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CURSOR
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn parse_year(value: &str) -> Option<u16> {
    let year = value.parse::<u16>().ok()?;
    ((1..=9999).contains(&year) && value == format!("{year:04}")).then_some(year)
}

pub fn parse_year_cursor(value: &str) -> Option<(u16, usize)> {
    let (year, offset) = value.strip_prefix("year_")?.split_once('_')?;
    let offset = offset.parse::<usize>().ok()?;
    (offset <= MAX_OFFSET).then_some((parse_year(year)?, offset))
}

pub fn calendar_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 10 || value.starts_with("0000") {
        return None;
    }
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    (date.format("%Y-%m-%d").to_string() == value).then_some(date)
}

fn match_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn text(value: Option<String>, max: usize) -> Option<String> {
    let value: String = value?
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max)
        .collect();
    (!value.is_empty()).then_some(value)
}

fn artist(row: wire::Artist) -> Option<Artist> {
    let slug = row.slug?;
    if !valid_artist_id(&row.id)
        || slug.is_empty()
        || slug.len() > 120
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return None;
    }
    let musicbrainz_id = row.musicbrainz_id.and_then(|id| {
        let parsed = uuid::Uuid::parse_str(&id).ok()?;
        (!parsed.is_nil()).then(|| parsed.hyphenated().to_string())
    });
    Some(Artist {
        id: row.id,
        name: text(row.name, 200)?,
        url: format!("https://relisten.net/{slug}"),
        slug,
        musicbrainz_id,
        recordings: None,
    })
}

fn show_url(artist: &Artist, date: NaiveDate) -> String {
    format!("{}/{}", artist.url, date.format("%Y/%m/%d"))
}

fn venue(
    artist_id: &str,
    canonical: Option<wire::ArtistVenue>,
    imported: Option<wire::ImportedVenue>,
) -> Option<Venue> {
    let canonical = canonical
        .filter(|entry| entry.artist_id == artist_id)
        .and_then(|entry| {
            let row = entry.venue?;
            let location = [row.city, row.region, row.country]
                .into_iter()
                .filter_map(|part| text(part, 66))
                .collect::<Vec<_>>()
                .join(", ");
            Some(Venue {
                id: Some(row.id).filter(|id| short_id(id, "venue_")),
                name: text(row.name, 200)?,
                location: (!location.is_empty()).then_some(location),
                show_count: entry.artist_show_count,
            })
        });
    canonical.or_else(|| {
        let entry = imported.filter(|entry| entry.artist_id == artist_id)?;
        let row = entry.venue;
        Some(Venue {
            id: Some(row.id).filter(|id| canonical_id(id, "imported_venue_")),
            name: text(row.name, 200)?,
            location: text(row.location, 200)
                .filter(|location| !location.eq_ignore_ascii_case("unknown location")),
            show_count: row.show_count,
        })
    })
}

fn show(row: wire::Show, artist: &Artist) -> Option<Show> {
    if row.artist_id != artist.id || !valid_show_id(&row.id) {
        return None;
    }
    let date = match row.display_date.as_deref() {
        Some(display) => calendar_date(display)?,
        None => {
            let iso = row.date.as_deref()?;
            calendar_date(iso.split('T').next()?)?
        }
    };
    Some(Show {
        id: row.id,
        date,
        url: show_url(artist, date),
        source_count: row.source_count,
        venue: venue(&artist.id, row.artist_venue, row.imported_venue),
    })
}

fn show_details(row: wire::ShowDetails, artist: &Artist) -> Option<ShowDetails> {
    let show = show(row.show, artist)?;
    let mut sources: Vec<(bool, usize, Source)> = Vec::new();
    let raw_sources = row.sources.unwrap_or_default();
    let mut truncated = raw_sources.len() > MAX_SOURCES;
    let mut seen_sources = HashSet::new();
    let mut total_tracks = 0;
    for mut source in raw_sources.into_iter().take(MAX_SOURCES) {
        if source.artist_id != artist.id
            || source.show_id != show.id
            || !canonical_id(&source.id, "source_")
            || !seen_sources.insert(source.id.clone())
        {
            continue;
        }
        let kind = text(source.recording_type, 60);
        let taper = text(source.taper, 120);
        let source_key = source.id.strip_prefix("source_")?;
        let url = format!("{}?source={source_key}", show.url);
        let mut sets = source.sets.take().unwrap_or_default();
        sets.sort_by_key(|set| set.index.unwrap_or(u32::MAX));
        let mut tracks = Vec::new();
        let mut seen_tracks = HashSet::new();
        for set in sets {
            let mut rows = set.tracks.unwrap_or_default();
            rows.sort_by_key(|track| track.track_position.unwrap_or(u32::MAX));
            for track in rows {
                if track.artist_id != artist.id
                    || track.show_id != show.id
                    || track.source_id != source.id
                    || !canonical_id(&track.id, "track_")
                    || !seen_tracks.insert(track.id.clone())
                {
                    continue;
                }
                if tracks.len() == MAX_TRACKS_PER_SOURCE || total_tracks == MAX_TRACKS_PER_SHOW {
                    truncated = true;
                    break;
                }
                total_tracks += 1;
                let audio = playback::Audio::new(
                    track.mp3_url,
                    track.flac_url,
                    track.playable != Some(false),
                );
                tracks.push(Track {
                    playable: audio.is_playable(),
                    title_source: None,
                    audio,
                    id: track.id,
                    title: text(track.title, 300).unwrap_or_else(|| "Untitled track".to_owned()),
                    duration_seconds: track
                        .duration
                        .filter(|seconds| seconds.is_finite() && *seconds > 0.0),
                });
            }
        }
        let playable = tracks.iter().filter(|track| track.playable).count();
        let every_song_plays = playable > 0 && playable == tracks.len();
        sources.push((
            every_song_plays,
            playable,
            Source {
                flac_24_bit: source.flac_type.as_deref() == Some("Flac24Bit"),
                id: source.id,
                name: tape_name(kind.as_deref(), taper.as_deref()),
                url,
                tracks,
            },
        ));
    }
    // The page opens with the first: complete recordings (every song plays, and not a
    // fragment under three quarters of the fullest one), then more songs, then the id.
    let fullest = sources
        .iter()
        .map(|tape| tape.2.tracks.len())
        .max()
        .unwrap_or(0);
    let complete = |tape: &(bool, usize, Source)| tape.0 && tape.2.tracks.len() * 4 >= fullest * 3;
    sources.sort_by(|a, b| {
        (complete(b), b.1)
            .cmp(&(complete(a), a.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    let sources = number_tapes(sources.into_iter().map(|(_, _, source)| source).collect());
    Some(ShowDetails {
        show,
        sources,
        truncated,
        artist: artist.clone(),
    })
}

/// A tape in plain words: how it was recorded and by whom. Empty when Relisten does not say how.
fn tape_name(kind: Option<&str>, taper: Option<&str>) -> String {
    let kind = kind.unwrap_or_default().to_ascii_lowercase();
    let words = kind
        .split(|c: char| !c.is_ascii_alphanumeric())
        .collect::<Vec<_>>();
    let has = |names: &[&str]| words.iter().any(|word| names.contains(word));
    let how = if has(&["mtx", "matrix"]) || (has(&["sbd"]) && has(&["aud"])) {
        "Mixing desk and audience"
    } else if has(&["fm"]) {
        "FM broadcast"
    } else if has(&["sbd", "soundboard"]) {
        "Mixing desk"
    } else if has(&["aud", "audience", "fob"]) {
        "Audience recording"
    } else if has(&["webcast"]) {
        "Webcast"
    } else {
        ""
    };
    match taper {
        Some(taper) if !how.is_empty() => format!("{how} · recorded by {taper}"),
        Some(taper) => format!(" · recorded by {taper}"),
        None => how.to_owned(),
    }
}

/// Number the tapes that have no kind of their own, and those that would read the same.
fn number_tapes(mut sources: Vec<Source>) -> Vec<Source> {
    let many = sources.len() > 1;
    let mut seen = HashMap::<String, u32>::new();
    for (index, source) in sources.iter_mut().enumerate() {
        if source.name.is_empty() || source.name.starts_with(" ·") {
            let number = if many {
                format!(" {}", index + 1)
            } else {
                String::new()
            };
            source.name = format!("Recording{number}{}", source.name);
        }
        let count = seen.entry(source.name.clone()).or_default();
        *count += 1;
        if *count > 1 {
            source.name = format!("{} ({count})", source.name);
        }
    }
    sources
}

fn song(row: wire::Song, artist_id: &str) -> Option<Song> {
    if row.artist_id != artist_id
        || !(short_id(&row.id, "song_") || canonical_id(&row.id, "imported_song_"))
    {
        return None;
    }
    Some(Song {
        id: row.id,
        title: text(row.name, 300)?,
        aliases: row
            .aliases
            .unwrap_or_default()
            .into_iter()
            .take(24)
            .filter_map(|alias| text(Some(alias), 300))
            .collect(),
        performance_count: row.matched_show_count.or(row.setlist_show_count),
        shows: Vec::new(),
    })
}
