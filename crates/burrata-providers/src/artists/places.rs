//! Exact MusicBrainz place evidence and optional public ListenBrainz popularity.
use super::{
    lucene_escape, temporary, valid_mbid, ArtistRef, ArtistService, BUSY, PROFILE_TTL, SEARCH_TTL,
};
use burrata_core::matching;
use icu_normalizer::ComposingNormalizerBorrowed;
use reqwest::{header, redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
    time::Duration,
};

const AREA_CACHE: &str = "artists.places.musicbrainz.area.v1";
const AREA_SEARCH: &str = "artists.places.musicbrainz.area-search.v1";
const ARTIST_SEARCH: &str = "artists.places.musicbrainz.artist-search.v1";
const SAVED: &str = "artists.places.musicbrainz.saved.v1";
const SAVED_TTL: u64 = 30 * 24 * 60 * 60;
const LOOKUP_LIMIT: Duration = Duration::from_secs(10);
const POPULARITY_URL: &str = "https://api.listenbrainz.org/1/popularity/artist";
const POPULARITY_CACHE: &str = "artists.places.listenbrainz.popularity.v1";
const MAX_POPULARITY_BYTES: usize = 32 * 1024;
const MAX_GENRE_QUERY: usize = 80;
const MAX_REPORTED_GENRES: usize = 32;
pub const MAX_PLACE_PAGE: u32 = 25;
pub const MAX_PLACE_OFFSET: u32 = 1_000;
pub const MAX_POPULARITY_ARTISTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceError {
    Invalid,
    Unavailable,
    Busy,
    InvalidResponse,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaceRelationship {
    #[default]
    Any,
    Begin,
    Associated,
}

/// One literal tag search and its normalized word boundaries for verification.
pub struct PlaceGenre {
    label: String,
    words: String,
}

impl PlaceGenre {
    pub fn parse(value: &str) -> Result<Self, PlaceError> {
        let value = value.trim();
        if !(1..=MAX_GENRE_QUERY).contains(&value.chars().count())
            || value.chars().any(char::is_control)
        {
            return Err(PlaceError::Invalid);
        }
        let words = matching::normalize(value);
        if words.is_empty() {
            return Err(PlaceError::Invalid);
        }
        Ok(Self {
            label: ComposingNormalizerBorrowed::new_nfc()
                .normalize(&value.to_lowercase())
                .into_owned(),
            words: format!(" {words} "),
        })
    }

    fn matches(&self, tag_words: &str) -> bool {
        format!(" {tag_words} ").contains(&self.words)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistArea {
    pub mbid: String,
    pub name: String,
    #[serde(rename = "type")]
    pub area_type: Option<String>,
    pub disambiguation: Option<String>,
    pub parent: Option<String>,
    pub country_code: Option<String>,
    pub subdivision_code: Option<String>,
}

impl ArtistArea {
    pub fn association_country_code(&self) -> Option<&str> {
        (self.area_type.as_deref() == Some("Country"))
            .then_some(self.country_code.as_deref())
            .flatten()
    }
}

// Exact MusicBrainz country areas from the verified ISO 3166-1 snapshot.
fn embedded_country_areas() -> &'static [ArtistArea] {
    static COUNTRIES: OnceLock<Vec<ArtistArea>> = OnceLock::new();
    COUNTRIES.get_or_init(|| {
        serde_json::from_str(include_str!("musicbrainz-countries.json")).unwrap_or_default()
    })
}

fn embedded_country(id: &str) -> Option<ArtistArea> {
    embedded_country_areas()
        .iter()
        .find(|area| area.mbid == id)
        .cloned()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPlace {
    pub artist: ArtistRef,
    pub name: String,
    pub artist_type: Option<String>,
    pub disambiguation: Option<String>,
    pub begin_area: Option<ArtistArea>,
    pub associated_area: Option<ArtistArea>,
    pub associated_country_code: Option<String>,
    /// MusicBrainz life span: born or formed, and died or ended.
    pub begin_date: Option<String>,
    pub end_date: Option<String>,
    pub genres: Vec<String>,
    pub matched_begin: bool,
    pub matched_associated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPopularity {
    pub mbid: String,
    pub listeners: Option<u64>,
    pub listens: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacePage<T> {
    pub items: Vec<T>,
    pub next_offset: Option<u32>,
    pub source_total: u32,
    /// When MusicBrainz refused and this is an earlier answer.
    pub saved_at: Option<String>,
}

pub(super) fn public_client() -> Result<&'static Client, PlaceError> {
    static CLIENT: OnceLock<Result<Client, PlaceError>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent(format!(
                    "{} (https://github.com/anaxonda/burrata)",
                    crate::env::user_agent(crate::tools::app_version())
                ))
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|_| PlaceError::Unavailable)
        })
        .as_ref()
        .map_err(|error| *error)
}

impl ArtistService {
    pub async fn search_artist_areas(
        &self,
        query: &str,
        offset: u32,
        limit: u32,
    ) -> Result<PlacePage<ArtistArea>, PlaceError> {
        validate_page(offset, limit)?;
        let term = area_search_term(query)?;
        let deadline = tokio::time::Instant::now() + LOOKUP_LIMIT;
        let (payload, saved_at) = self
            .place_search("area", &term, AREA_SEARCH, offset, limit, deadline)
            .await?;
        let mut page = parse_page(&payload, "areas", offset, limit, |row| {
            let area = parse_area(row)?;
            // A country selected in the offline-library tab still has public ISO evidence.
            if area.association_country_code().is_some() {
                let _ = self
                    .store
                    .set_provider_cache(AREA_CACHE, &area.mbid, row, SEARCH_TTL);
            }
            Some(area)
        })?;
        page.saved_at = saved_at;
        Ok(page)
    }

    pub fn cached_artist_area(&self, area_mbid: &str) -> Option<ArtistArea> {
        let id = normalized_mbid(area_mbid)?;
        embedded_country(&id).or_else(|| {
            let payload = self.store.get_provider_cache(AREA_CACHE, &id).ok()??;
            matches_area(&payload, &id)
        })
    }

    pub async fn list_artists_by_area(
        &self,
        area_mbid: &str,
        relationship: PlaceRelationship,
        genre: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<(ArtistArea, PlacePage<ArtistPlace>), PlaceError> {
        validate_page(offset, limit)?;
        let id = normalized_mbid(area_mbid).ok_or(PlaceError::Invalid)?;
        let genre = genre.map(PlaceGenre::parse).transpose()?;
        let deadline = tokio::time::Instant::now() + LOOKUP_LIMIT;
        let area = if let Some(country) = embedded_country(&id) {
            country
        } else {
            let (payload, _) = self
                .place_json(
                    &format!("area/{id}"),
                    &[("inc", "area-rels".into())],
                    (AREA_CACHE, &id, PROFILE_TTL),
                    deadline,
                )
                .await?;
            matches_area(&payload, &id).ok_or(PlaceError::InvalidResponse)?
        };
        let query = artist_place_term(&area, relationship, genre.as_ref());
        let (payload, saved_at) = self
            .place_search("artist", &query, ARTIST_SEARCH, offset, limit, deadline)
            .await?;
        let mut page = parse_page(&payload, "artists", offset, limit, |row| {
            let mut artist = parse_artist_place(
                row,
                &id,
                area.association_country_code(),
                relationship,
                genre.as_ref(),
            )?;
            for place in [&mut artist.begin_area, &mut artist.associated_area] {
                if place.as_ref().is_some_and(|place| place.mbid == id) {
                    *place = Some(area.clone());
                }
            }
            Some(artist)
        })?;
        page.saved_at = saved_at;
        Ok((area, page))
    }

    async fn place_search(
        &self,
        kind: &str,
        term: &str,
        namespace: &str,
        offset: u32,
        limit: u32,
        deadline: tokio::time::Instant,
    ) -> Result<(Value, Option<String>), PlaceError> {
        self.place_json(
            kind,
            &[
                ("query", term.to_owned()),
                ("offset", offset.to_string()),
                ("limit", limit.to_string()),
            ],
            (namespace, &format!("{term}:{offset}:{limit}"), SEARCH_TTL),
            deadline,
        )
        .await
    }

    /// One official lookup; the last successful answer stands in for a refusal.
    async fn place_json(
        &self,
        path: &str,
        query: &[(&str, String)],
        (namespace, key, ttl): (&str, &str, u64),
        deadline: tokio::time::Instant,
    ) -> Result<(Value, Option<String>), PlaceError> {
        let saved_key = format!("{namespace}:{key}");
        let fresh = matches!(self.store.get_provider_cache(namespace, key), Ok(Some(_)));
        let error = match tokio::time::timeout_at(
            deadline,
            self.musicbrainz_json(path, query, namespace, key, ttl),
        )
        .await
        {
            Ok(Ok(value)) => {
                if !fresh {
                    let saved = json!({"at": chrono::Utc::now().to_rfc3339(), "payload": value});
                    let _ = self
                        .store
                        .set_provider_cache(SAVED, &saved_key, &saved, SAVED_TTL);
                }
                return Ok((value, None));
            }
            Ok(Err(error)) => error,
            Err(_) => BUSY.into(),
        };
        if !temporary(&error) {
            return Err(PlaceError::Unavailable);
        }
        match self.store.get_provider_cache(SAVED, &saved_key) {
            Ok(Some(mut saved)) => match saved["at"].as_str().map(str::to_owned) {
                Some(at) => Ok((saved["payload"].take(), Some(at))),
                None => Err(PlaceError::Busy),
            },
            _ => Err(PlaceError::Busy),
        }
    }

    pub async fn get_artist_popularity(
        &self,
        artist_mbids: &[String],
    ) -> Result<Vec<ArtistPopularity>, PlaceError> {
        let ids = popularity_ids(artist_mbids)?;
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        let cache_key = sorted.join(",");
        if let Ok(Some(cached)) = self.store.get_provider_cache(POPULARITY_CACHE, &cache_key) {
            if let Ok(rows) = parse_popularity(&cached, &ids) {
                return Ok(rows);
            }
        }

        let value = fetch_popularity(&sorted).await?;
        let rows = parse_popularity(&value, &ids)?;
        let _ = self
            .store
            .set_provider_cache(POPULARITY_CACHE, &cache_key, &value, SEARCH_TTL);
        Ok(rows)
    }
}

fn validate_page(offset: u32, limit: u32) -> Result<(), PlaceError> {
    if offset > MAX_PLACE_OFFSET || !(1..=MAX_PLACE_PAGE).contains(&limit) {
        return Err(PlaceError::Invalid);
    }
    Ok(())
}

fn normalized_mbid(value: &str) -> Option<String> {
    valid_mbid(value).then(|| value.to_ascii_lowercase())
}

fn display_text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn iso_country(value: &str) -> Option<String> {
    (value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .then(|| value.to_ascii_uppercase())
}

fn iso_subdivision(value: &str) -> Option<String> {
    let (country, district) = value.split_once('-')?;
    let country = iso_country(country)?;
    ((1..=3).contains(&district.len()) && district.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| format!("{country}-{}", district.to_ascii_uppercase()))
}

fn area_search_term(query: &str) -> Result<String, PlaceError> {
    let query = query.trim();
    if !(2..=100).contains(&query.chars().count()) || query.chars().any(char::is_control) {
        return Err(PlaceError::Invalid);
    }
    let literal = lucene_escape(query);
    let names = format!("area:\"{literal}\" OR alias:\"{literal}\"");
    Ok(if let Some(code) = iso_country(query) {
        format!("({names} OR iso1:{code})")
    } else if let Some(code) = iso_subdivision(query) {
        format!("({names} OR iso2:\"{code}\")")
    } else {
        format!("({names})")
    })
}

fn artist_place_term(
    area: &ArtistArea,
    relationship: PlaceRelationship,
    genre: Option<&PlaceGenre>,
) -> String {
    let name = lucene_escape(&area.name);
    let begin = format!("beginarea:\"{name}\"");
    let associated = format!("area:\"{name}\"");
    let associated = match area.association_country_code() {
        Some(code) => format!("{associated} OR country:{code}"),
        None => associated,
    };
    let location = match relationship {
        PlaceRelationship::Any => format!("{begin} OR {associated}"),
        PlaceRelationship::Begin => begin,
        PlaceRelationship::Associated => associated,
    };
    match genre {
        Some(genre) => format!("({location}) AND tag:\"{}\"", lucene_escape(&genre.label)),
        None if matches!(relationship, PlaceRelationship::Begin) => location,
        None => format!("({location})"),
    }
}

fn matches_area(value: &Value, id: &str) -> Option<ArtistArea> {
    parse_area(value).filter(|area| area.mbid == id)
}

pub(super) fn parse_area(value: &Value) -> Option<ArtistArea> {
    let parents = value["relations"].as_array().into_iter().flatten().chain(
        value["relation-list"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|group| group["relations"].as_array().into_iter().flatten()),
    );
    let parent = parents
        .filter(|relation| {
            relation["type"].as_str() == Some("part of")
                && relation["direction"].as_str() == Some("backward")
                && relation["area"]["id"].as_str().is_some_and(valid_mbid)
        })
        .find_map(|relation| display_text(&relation["area"]["name"]));
    let code = |key: &str, validate: fn(&str) -> Option<String>| {
        value[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(validate)
    };
    Some(ArtistArea {
        mbid: normalized_mbid(value["id"].as_str()?)?,
        name: display_text(&value["name"])?,
        area_type: display_text(&value["type"]),
        disambiguation: display_text(&value["disambiguation"]),
        parent,
        country_code: code("iso-3166-1-codes", iso_country),
        subdivision_code: code("iso-3166-2-codes", iso_subdivision),
    })
}

fn reported_genres(value: &Value, genre: Option<&PlaceGenre>) -> Vec<String> {
    let genres = value["genres"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            // The explicit MusicBrainz genre list can carry a name without a score.
            if row
                .get("count")
                .is_some_and(|count| count.as_i64().unwrap_or_default() <= 0)
            {
                return None;
            }
            display_text(row).or_else(|| display_text(&row["name"]))
        });
    let tags = value["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            if row["count"].as_i64()? <= 0 {
                return None;
            }
            display_text(&row["name"])
        });
    let mut seen = HashSet::new();
    genres
        .chain(tags)
        .filter(|label| {
            let words = matching::normalize(label);
            !words.is_empty()
                && genre.is_none_or(|genre| genre.matches(&words))
                && seen.insert(words)
        })
        .take(MAX_REPORTED_GENRES)
        .collect()
}

/// Match only the reported place evidence and, when requested, an explicit genre.
pub fn parse_artist_place(
    value: &Value,
    area_mbid: &str,
    country_code: Option<&str>,
    relationship: PlaceRelationship,
    genre: Option<&PlaceGenre>,
) -> Option<ArtistPlace> {
    let begin_area = parse_area(&value["begin-area"]);
    let associated_area = parse_area(&value["area"]);
    let associated_country_code = value["country"].as_str().and_then(iso_country);
    let is_selected = |area: &ArtistArea| area.mbid.eq_ignore_ascii_case(area_mbid);
    let matched_begin = begin_area.as_ref().is_some_and(is_selected);
    let matched_associated = associated_area.as_ref().is_some_and(is_selected)
        || country_code.is_some_and(|code| {
            associated_country_code
                .as_deref()
                .is_some_and(|country| country.eq_ignore_ascii_case(code))
        });
    let matches = match relationship {
        PlaceRelationship::Any => matched_begin || matched_associated,
        PlaceRelationship::Begin => matched_begin,
        PlaceRelationship::Associated => matched_associated,
    };
    if !matches {
        return None;
    }
    let genres = reported_genres(value, genre);
    if genre.is_some() && genres.is_empty() {
        return None;
    }
    Some(ArtistPlace {
        artist: ArtistRef {
            provider: "musicbrainz".into(),
            id: normalized_mbid(value["id"].as_str()?)?,
        },
        name: display_text(&value["name"])?,
        artist_type: display_text(&value["type"]),
        disambiguation: display_text(&value["disambiguation"]),
        begin_area,
        associated_area,
        associated_country_code,
        begin_date: display_text(&value["life-span"]["begin"]),
        end_date: display_text(&value["life-span"]["end"]),
        genres,
        matched_begin,
        matched_associated,
    })
}

fn parse_page<T>(
    value: &Value,
    field: &str,
    offset: u32,
    limit: u32,
    filter: impl FnMut(&Value) -> Option<T>,
) -> Result<PlacePage<T>, PlaceError> {
    let source_total = value["count"]
        .as_u64()
        .and_then(|count| u32::try_from(count).ok())
        .ok_or(PlaceError::InvalidResponse)?;
    let rows = value[field].as_array().ok_or(PlaceError::InvalidResponse)?;
    if value["offset"].as_u64() != Some(u64::from(offset)) || rows.len() > limit as usize {
        return Err(PlaceError::InvalidResponse);
    }
    // A filtered page still consumes every candidate the provider returned.
    let next = offset
        + if rows.is_empty() {
            limit
        } else {
            rows.len() as u32
        };
    Ok(PlacePage {
        items: rows.iter().filter_map(filter).collect(),
        next_offset: (next < source_total && next <= MAX_PLACE_OFFSET).then_some(next),
        source_total,
        saved_at: None,
    })
}

fn popularity_ids(artist_mbids: &[String]) -> Result<Vec<String>, PlaceError> {
    if !(1..=MAX_POPULARITY_ARTISTS).contains(&artist_mbids.len()) {
        return Err(PlaceError::Invalid);
    }
    let mut distinct = HashSet::new();
    let mut ids = Vec::new();
    for id in artist_mbids {
        let id = normalized_mbid(id).ok_or(PlaceError::Invalid)?;
        if distinct.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

async fn fetch_popularity(ids: &[String]) -> Result<Value, PlaceError> {
    let mut response = public_client()?
        .post(POPULARITY_URL)
        .header(header::ACCEPT, "application/json")
        .json(&json!({"artist_mbids": ids}))
        .send()
        .await
        .map_err(|_| PlaceError::Unavailable)?
        .error_for_status()
        .map_err(|_| PlaceError::Unavailable)?;
    if !response.status().is_success() {
        return Err(PlaceError::Unavailable);
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_POPULARITY_BYTES as u64)
    {
        return Err(PlaceError::InvalidResponse);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| PlaceError::Unavailable)?
    {
        if chunk.len() > MAX_POPULARITY_BYTES.saturating_sub(body.len()) {
            return Err(PlaceError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| PlaceError::InvalidResponse)
}

fn parse_popularity(value: &Value, ids: &[String]) -> Result<Vec<ArtistPopularity>, PlaceError> {
    let rows = value.as_array().ok_or(PlaceError::InvalidResponse)?;
    let rows: HashMap<_, _> = rows
        .iter()
        .filter_map(|row| Some((normalized_mbid(row["artist_mbid"].as_str()?)?, row)))
        .collect();
    let count = |row: &Value| row.as_u64().filter(|number| *number <= (1 << 53) - 1);
    Ok(ids
        .iter()
        .map(|id| {
            let row = rows.get(id).copied().unwrap_or(&Value::Null);
            ArtistPopularity {
                mbid: id.clone(),
                listeners: count(&row["total_user_count"]),
                listens: count(&row["total_listen_count"]),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CITY: &str = "00000000-0000-4000-8000-000000000081";
    const SAME_NAME_CITY: &str = "00000000-0000-4000-8000-000000000082";
    const COUNTRY: &str = "00000000-0000-4000-8000-000000000083";
    const BAND: &str = "00000000-0000-4000-8000-000000000084";
    const PERSON: &str = "00000000-0000-4000-8000-000000000085";
    const CHILE: &str = "82d5f4d6-aed4-3ff5-81d1-5363ac6e97a7";

    #[test]
    fn country_table_has_unique_canonical_ids_and_iso_codes() {
        let countries = embedded_country_areas();
        assert_eq!(countries.len(), 249);
        let mut ids = HashSet::new();
        let mut codes = HashSet::new();
        for country in countries {
            let code = country.association_country_code().unwrap();
            assert_eq!(
                normalized_mbid(&country.mbid).as_deref(),
                Some(country.mbid.as_str())
            );
            assert_eq!(iso_country(code).as_deref(), Some(code));
            assert!(ids.insert(country.mbid.as_str()));
            assert!(codes.insert(code));
            assert!(!country.name.is_empty() && country.name == country.name.trim());
            assert!(!country.name.chars().any(char::is_control));
        }
        let chile = embedded_country(CHILE).unwrap();
        assert_eq!(chile.name, "Chile");
        assert_eq!(chile.association_country_code(), Some("CL"));
        assert!(embedded_country(CITY).is_none());
    }

    #[test]
    fn cached_artist_area_resolves_exact_countries_and_still_reads_other_cached_areas() {
        use std::sync::Arc;
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let artists = ArtistService::new(Arc::clone(&store)).unwrap();
        assert!(store
            .get_provider_cache(AREA_CACHE, CHILE)
            .unwrap()
            .is_none());
        let chile = artists
            .cached_artist_area(&CHILE.to_ascii_uppercase())
            .unwrap();
        assert_eq!(chile.mbid, CHILE);
        assert_eq!(chile.association_country_code(), Some("CL"));
        assert!(artists.cached_artist_area(CITY).is_none());
        assert!(artists.cached_artist_area("Chile").is_none());

        store
            .set_provider_cache(
                AREA_CACHE,
                CITY,
                &json!({
                    "id":CITY,"name":"Chile","type":"City","iso-3166-1-codes":["CL"]
                }),
                SEARCH_TTL,
            )
            .unwrap();
        let city = artists.cached_artist_area(CITY).unwrap();
        assert_eq!(city.mbid, CITY);
        assert_eq!(city.name, "Chile");
        assert_eq!(city.association_country_code(), None);
    }

    #[tokio::test]
    async fn known_country_lists_artists_while_area_lookup_is_unavailable() {
        use axum::{extract::OriginalUri, http::StatusCode, routing::get, Json, Router};
        use std::sync::Arc;

        let app = Router::new()
            .route("/ws/2/artist", get(|OriginalUri(uri): OriginalUri| async move {
                let url = reqwest::Url::parse(&format!("http://localhost{uri}")).unwrap();
                assert_eq!(url.query_pairs().find(|(key, _)| key == "query").unwrap().1,
                    "(beginarea:\"Chile\" OR area:\"Chile\" OR country:CL)");
                Json(json!({"offset":0,"count":2,"artists":[
                    {"id":BAND,"name":"Fixture group","country":"CL", "begin-area":{"id":CITY,"name":"Other city"}},
                    {"id":PERSON,"name":"Same-name decoy","country":"AR","area":{"id":SAME_NAME_CITY,"name":"Chile","type":"City"}}
                ]}))
            }))
            .fallback(|| async { StatusCode::SERVICE_UNAVAILABLE });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut artists = ArtistService::new(store).unwrap();
        artists.use_artist_fixture_endpoints(&origin);

        let (area, page) = artists
            .list_artists_by_area(CHILE, PlaceRelationship::Any, None, 0, 25)
            .await
            .unwrap();
        assert_eq!(area.mbid, CHILE);
        assert_eq!(page.source_total, 2);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].artist.id, BAND);
        assert!(page.items[0].matched_associated);
        assert!(!page.items[0].matched_begin);
        assert!(page.items[0].associated_area.is_none());
        assert!(matches!(
            artists
                .list_artists_by_area(CITY, PlaceRelationship::Any, None, 0, 25)
                .await,
            Err(PlaceError::Busy)
        ));
        server.abort();
    }

    #[test]
    fn areas_use_only_verified_parent_relationships_and_literal_searches() {
        let row = json!({
            "id": CITY, "name": "Springfield", "type": "City",
            "relation-list": [{"relations":[
                {"type":"part of","direction":"forward","area":{"id":COUNTRY,"name":"Contained area"}},
                {"type":"part of","direction":"backward","area":{"id":SAME_NAME_CITY,"name":"Sample County"}}
            ]}]
        });
        let area = parse_area(&row).unwrap();
        assert_eq!(area.parent.as_deref(), Some("Sample County"));
        assert_eq!(area.association_country_code(), None);
        assert!(matches_area(&row, SAME_NAME_CITY).is_none());
        assert!(area_search_term(" us ").unwrap().contains(" OR iso1:US"));
        assert!(area_search_term("US-OR")
            .unwrap()
            .contains(" OR iso2:\"US-OR\""));
        assert_eq!(
            area_search_term("\" OR *:*").unwrap(),
            r#"(area:"\" OR \*\:\*" OR alias:"\" OR \*\:\*")"#
        );
        assert_eq!(area_search_term("a"), Err(PlaceError::Invalid));
    }

    #[test]
    fn same_named_cities_are_distinct_and_roles_remain_separate() {
        let row = json!({
            "id":BAND, "name":"Fixture Ensemble", "type":"Group", "country":"US",
            "begin-area":{"id":CITY,"name":"Springfield","type":"City"},
            "area":{"id":SAME_NAME_CITY,"name":"Springfield","type":"City"}
        });
        let origin = parse_artist_place(&row, CITY, None, PlaceRelationship::Begin, None).unwrap();
        assert!(origin.matched_begin);
        assert!(!origin.matched_associated);
        assert_eq!(origin.begin_area.unwrap().mbid, CITY);
        assert_eq!(origin.associated_area.unwrap().mbid, SAME_NAME_CITY);
        assert!(
            parse_artist_place(&row, CITY, None, PlaceRelationship::Associated, None).is_none()
        );
        let association = parse_artist_place(
            &row,
            SAME_NAME_CITY,
            None,
            PlaceRelationship::Associated,
            None,
        )
        .unwrap();
        assert!(!association.matched_begin);
        assert!(association.matched_associated);

        let country = parse_area(&json!({"id":COUNTRY, "name":"United States", "type":"Country", "iso-3166-1-codes":["US"]})).unwrap();
        let country_code = country.association_country_code();
        assert!(
            parse_artist_place(&row, COUNTRY, country_code, PlaceRelationship::Begin, None)
                .is_none()
        );
        let row = parse_artist_place(
            &row,
            COUNTRY,
            country_code,
            PlaceRelationship::Associated,
            None,
        )
        .unwrap();
        assert!(!row.matched_begin);
        assert!(row.matched_associated);
        assert_eq!(row.associated_area.unwrap().mbid, SAME_NAME_CITY);
        assert_eq!(row.associated_country_code.as_deref(), Some("US"));
        assert_eq!(
            artist_place_term(&country, PlaceRelationship::Any, None),
            "(beginarea:\"United States\" OR area:\"United States\" OR country:US)"
        );
    }

    #[test]
    fn country_and_genre_must_both_have_positive_musicbrainz_evidence() {
        let country = parse_area(
            &json!({"id":COUNTRY,"name":"Chile","type":"Country","iso-3166-1-codes":["CL"]}),
        )
        .unwrap();
        let genre = PlaceGenre::parse(" Folk ").unwrap();
        assert_eq!(
            artist_place_term(&country, PlaceRelationship::Any, Some(&genre)),
            "(beginarea:\"Chile\" OR area:\"Chile\" OR country:CL) AND tag:\"folk\""
        );
        let mut row = json!({
            "id":BAND,"name":"Fixture artist","type":"Group","country":"CL",
            "begin-area":{"id":CITY,"name":"Fixture city","type":"City"},
            "area":{"id":SAME_NAME_CITY,"name":"Fixture associated area","type":"City"},
            "tags":[{"name":"contemporary folk","count":2},{"name":"folk rock","count":1},
                {"name":"chilean folk","count":1},{"name":"Folk Rock","count":1},
                {"name":"folk punk","count":0},{"name":"progressive folk","count":-1},
                {"name":"folkre","count":4},{"name":"folklore","count":3}]
        });
        let parse = |row: &Value| {
            parse_artist_place(
                row,
                COUNTRY,
                country.association_country_code(),
                PlaceRelationship::Any,
                Some(&genre),
            )
        };
        let matched = parse(&row).unwrap();
        assert!(matched.matched_associated && !matched.matched_begin);
        assert_eq!(matched.associated_country_code.as_deref(), Some("CL"));
        assert_eq!(matched.begin_area.unwrap().mbid, CITY);
        assert_eq!(matched.associated_area.unwrap().mbid, SAME_NAME_CITY);
        assert_eq!(
            matched.genres,
            ["contemporary folk", "folk rock", "chilean folk"]
        );

        row["begin-area"] = Value::Null;
        assert!(parse(&row).unwrap().begin_area.is_none());
        row["country"] = json!("AR");
        assert!(parse(&row).is_none());
        row["country"] = json!("CL");
        row["tags"] = json!([{"name":"folklore","count":3},{"name":"folkre","count":2},
            {"name":"folk","count":0},{"name":"folk rock","count":-1},{"name":"chilean folk"}]);
        assert!(parse(&row).is_none());
        assert_eq!(
            parse_artist_place(&row, COUNTRY, Some("CL"), PlaceRelationship::Any, None)
                .unwrap()
                .genres,
            ["folklore", "folkre"]
        );
    }

    #[test]
    fn genre_query_handles_unicode_and_metacharacters_as_one_phrase() {
        let genre = PlaceGenre::parse("  CANCIO\u{301}N \"R&B\"  ").unwrap();
        let area = parse_area(&json!({"id":CITY,"name":"Montréal / Est"})).unwrap();
        let query = artist_place_term(&area, PlaceRelationship::Begin, Some(&genre));
        assert_eq!(
            query,
            r#"(beginarea:"Montréal \/ Est") AND tag:"canción \"r\&b\"""#
        );
        let store = std::sync::Arc::new(
            crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap(),
        );
        let url = ArtistService::new(store)
            .unwrap()
            .musicbrainz_url("artist", &[("query", query.clone())])
            .unwrap();
        assert!(url.query().unwrap().contains("%26"));
        assert_eq!(url.query_pairs().count(), 2);
        assert_eq!(
            url.query_pairs().find(|(key, _)| key == "query").unwrap().1,
            query
        );
        let result = reported_genres(
            &json!({"genres":[{"name":"nueva canción R&B"}],
            "tags":[{"name":"R&B canción","count":2}]}),
            Some(&genre),
        );
        assert_eq!(result, ["nueva canción R&B"]);
        assert!(PlaceGenre::parse("  ").is_err());
        assert!(PlaceGenre::parse("++").is_err());
        assert!(PlaceGenre::parse("folk\nrock").is_err());
        assert!(PlaceGenre::parse(&"é".repeat(81)).is_err());
    }

    #[test]
    fn offset_follows_the_candidates_even_when_every_candidate_is_filtered() {
        let payload = json!({
            "offset":25, "count":58, "artists": [
                {"id":PERSON,"name":"Fixture Person","begin-area":{"id":SAME_NAME_CITY,"name":"Springfield"}},
                {"id":BAND,"name":"Fixture Group","area":{"id":SAME_NAME_CITY,"name":"Springfield"}}
            ]
        });
        let page = parse_page(&payload, "artists", 25, 25, |row| {
            parse_artist_place(row, CITY, None, PlaceRelationship::Any, None)
        })
        .unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.source_total, 58);
        assert_eq!(page.next_offset, Some(27));
        assert!(parse_page(&payload, "artists", 0, 25, parse_area).is_err());
        let empty = json!({"offset":25, "count":58, "artists":[]});
        assert_eq!(
            parse_page(&empty, "artists", 25, 25, parse_area)
                .unwrap()
                .next_offset,
            Some(50)
        );
        let cap = json!({"offset":1000, "count":2000, "artists":[]});
        assert_eq!(
            parse_page(&cap, "artists", 1000, 25, parse_area)
                .unwrap()
                .next_offset,
            None
        );
        assert_eq!(validate_page(1001, 25), Err(PlaceError::Invalid));
        assert_eq!(validate_page(0, 26), Err(PlaceError::Invalid));
    }

    #[test]
    fn popularity_filters_exact_ids_and_preserves_unknowns_and_zero() {
        let ids = popularity_ids(&[BAND.to_owned(), BAND.to_owned(), PERSON.to_owned()]).unwrap();
        let result = parse_popularity(
            &json!([
                {"artist_mbid":SAME_NAME_CITY,"total_user_count":2000,"total_listen_count":6000},
                {"artist_mbid":PERSON,"total_user_count":null,"total_listen_count":null},
                {"artist_mbid":BAND,"total_user_count":0,"total_listen_count":12}
            ]),
            &ids,
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].mbid, BAND);
        assert_eq!(result[0].listeners, Some(0));
        assert_eq!(result[0].listens, Some(12));
        assert_eq!(result[1].mbid, PERSON);
        assert_eq!(result[1].listeners, None);
        assert_eq!(result[1].listens, None);
        assert!(popularity_ids(&["invalid-id".into()]).is_err());
        assert!(popularity_ids(&vec![BAND.to_owned(); 51]).is_err());
        assert!(parse_popularity(&json!({"error":"busy"}), &ids).is_err());
    }
}
