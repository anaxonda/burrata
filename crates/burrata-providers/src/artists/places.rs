//! Exact MusicBrainz place evidence and optional public ListenBrainz popularity.
use super::{lucene_escape, valid_mbid, ArtistRef, ArtistService, PROFILE_TTL, SEARCH_TTL};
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
const POPULARITY_URL: &str = "https://api.listenbrainz.org/1/popularity/artist";
const POPULARITY_CACHE: &str = "artists.places.listenbrainz.popularity.v1";
const MAX_POPULARITY_BYTES: usize = 32 * 1024;
pub const MAX_PLACE_PAGE: u32 = 25;
pub const MAX_PLACE_OFFSET: u32 = 1_000;
pub const MAX_POPULARITY_ARTISTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceError {
    Invalid,
    Unavailable,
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

#[derive(Clone, Debug, Serialize)]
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
        let payload = self
            .place_search("area", &term, AREA_SEARCH, offset, limit)
            .await?;
        parse_page(&payload, "areas", offset, limit, |row| {
            let area = parse_area(row)?;
            // A country selected in the offline-library tab still has public ISO evidence.
            if area.association_country_code().is_some() {
                let _ = self
                    .store
                    .set_provider_cache(AREA_CACHE, &area.mbid, row, SEARCH_TTL);
            }
            Some(area)
        })
    }

    pub fn cached_artist_area(&self, area_mbid: &str) -> Option<ArtistArea> {
        let id = normalized_mbid(area_mbid)?;
        let payload = self.store.get_provider_cache(AREA_CACHE, &id).ok()??;
        matches_area(&payload, &id)
    }

    pub async fn list_artists_by_area(
        &self,
        area_mbid: &str,
        relationship: PlaceRelationship,
        offset: u32,
        limit: u32,
    ) -> Result<(ArtistArea, PlacePage<ArtistPlace>), PlaceError> {
        validate_page(offset, limit)?;
        let id = normalized_mbid(area_mbid).ok_or(PlaceError::Invalid)?;
        let payload = self
            .musicbrainz_json(
                &format!("area/{id}"),
                &[("inc", "area-rels".into())],
                AREA_CACHE,
                &id,
                PROFILE_TTL,
            )
            .await
            .map_err(|_| PlaceError::Unavailable)?;
        let area = matches_area(&payload, &id).ok_or(PlaceError::InvalidResponse)?;
        let query = artist_place_term(&area, relationship);
        let payload = self
            .place_search("artist", &query, ARTIST_SEARCH, offset, limit)
            .await?;
        let page = parse_page(&payload, "artists", offset, limit, |row| {
            let mut artist =
                parse_artist_place(row, &id, area.association_country_code(), relationship)?;
            for place in [&mut artist.begin_area, &mut artist.associated_area] {
                if place.as_ref().is_some_and(|place| place.mbid == id) {
                    *place = Some(area.clone());
                }
            }
            Some(artist)
        })?;
        Ok((area, page))
    }

    async fn place_search(
        &self,
        kind: &str,
        term: &str,
        namespace: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Value, PlaceError> {
        self.musicbrainz_json(
            kind,
            &[
                ("query", term.to_owned()),
                ("offset", offset.to_string()),
                ("limit", limit.to_string()),
            ],
            namespace,
            &format!("{term}:{offset}:{limit}"),
            SEARCH_TTL,
        )
        .await
        .map_err(|_| PlaceError::Unavailable)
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

fn artist_place_term(area: &ArtistArea, relationship: PlaceRelationship) -> String {
    let name = lucene_escape(&area.name);
    let begin = format!("beginarea:\"{name}\"");
    let associated = format!("area:\"{name}\"");
    let associated = match area.association_country_code() {
        Some(code) => format!("{associated} OR country:{code}"),
        None => associated,
    };
    match relationship {
        PlaceRelationship::Any => format!("({begin} OR {associated})"),
        PlaceRelationship::Begin => begin,
        PlaceRelationship::Associated => format!("({associated})"),
    }
}

fn matches_area(value: &Value, id: &str) -> Option<ArtistArea> {
    parse_area(value).filter(|area| area.mbid == id)
}

fn parse_area(value: &Value) -> Option<ArtistArea> {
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

/// Match only the recorded origin or association for the exact selected place.
pub fn parse_artist_place(
    value: &Value,
    area_mbid: &str,
    country_code: Option<&str>,
    relationship: PlaceRelationship,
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
        let origin = parse_artist_place(&row, CITY, None, PlaceRelationship::Begin).unwrap();
        assert!(origin.matched_begin);
        assert!(!origin.matched_associated);
        assert_eq!(origin.begin_area.unwrap().mbid, CITY);
        assert_eq!(origin.associated_area.unwrap().mbid, SAME_NAME_CITY);
        assert!(parse_artist_place(&row, CITY, None, PlaceRelationship::Associated).is_none());
        let association =
            parse_artist_place(&row, SAME_NAME_CITY, None, PlaceRelationship::Associated).unwrap();
        assert!(!association.matched_begin);
        assert!(association.matched_associated);

        let country = parse_area(&json!({"id":COUNTRY, "name":"United States", "type":"Country", "iso-3166-1-codes":["US"]})).unwrap();
        let country_code = country.association_country_code();
        assert!(
            parse_artist_place(&row, COUNTRY, country_code, PlaceRelationship::Begin).is_none()
        );
        let row =
            parse_artist_place(&row, COUNTRY, country_code, PlaceRelationship::Associated).unwrap();
        assert!(!row.matched_begin);
        assert!(row.matched_associated);
        assert_eq!(row.associated_area.unwrap().mbid, SAME_NAME_CITY);
        assert_eq!(row.associated_country_code.as_deref(), Some("US"));
        assert_eq!(
            artist_place_term(&country, PlaceRelationship::Any),
            "(beginarea:\"United States\" OR area:\"United States\" OR country:US)"
        );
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
            parse_artist_place(row, CITY, None, PlaceRelationship::Any)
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
