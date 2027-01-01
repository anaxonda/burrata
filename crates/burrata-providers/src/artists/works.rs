//! Public MusicBrainz composition pages. A work and its recordings are separate entities.
use super::{valid_mbid, ArtistService, LIST_TTL};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;

pub const MAX_WORK_PAGE: u32 = 50;
pub const MAX_WORK_OFFSET: u32 = 10_000;
const MAX_RELATIONS: usize = 256;
const MAX_LABEL: usize = 512;
const PUBLIC: &str = "https://musicbrainz.org";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorksError {
    Invalid,
    Unavailable,
    InvalidResponse,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRef {
    pub mbid: String,
    pub title: String,
    pub work_type: Option<String>,
    pub disambiguation: Option<String>,
    pub url: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCredit {
    pub mbid: String,
    pub name: String,
    pub join_phrase: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPart {
    pub work: WorkRef,
    pub order: Option<u32>,
    pub attributes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogueNumber {
    pub catalogue: String,
    pub number: String,
    pub series_mbid: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSummary {
    #[serde(flatten)]
    pub work: WorkRef,
    pub composers: Vec<ArtistCredit>,
    pub parents: Vec<WorkPart>,
    pub has_parts: bool,
    pub catalogue_numbers: Vec<CatalogueNumber>,
    pub iswcs: Vec<String>,
    pub relations_truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDetails {
    #[serde(flatten)]
    pub summary: WorkSummary,
    pub parts: Vec<WorkPart>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRecording {
    pub mbid: String,
    pub title: String,
    pub url: String,
    pub artists: Vec<ArtistCredit>,
    pub performers: Vec<RecordingPerformer>,
    pub duration_seconds: Option<f64>,
    pub disambiguation: Option<String>,
    pub first_release_date: Option<String>,
    pub video: bool,
    pub performances: Vec<Performance>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordingRole {
    Ensemble,
    Conductor,
    Performer,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingPerformer {
    pub artist: ArtistCredit,
    pub role: RecordingRole,
    pub attributes: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Performance {
    pub attributes: Vec<String>,
    pub begin: Option<String>,
    pub end: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPage<T> {
    pub items: Vec<T>,
    /// MusicBrainz counts all related rows, including relationships filtered by this page.
    pub source_total: u32,
    pub has_more: bool,
    pub next_offset: Option<u32>,
}

impl ArtistService {
    pub async fn list_composer_works(
        &self,
        artist_mbid: &str,
        offset: u32,
        limit: u32,
    ) -> Result<WorkPage<WorkSummary>, WorksError> {
        let artist = checked_id(artist_mbid)?;
        self.work_browse(
            "work",
            ("artist", artist.clone()),
            "artist-rels+work-rels+series-rels",
            "artists.composed-works.musicbrainz.v1",
            offset,
            limit,
            |value| composer_work(value, &artist),
        )
        .await
    }

    pub async fn catalog_work(&self, work_mbid: &str) -> Result<WorkDetails, WorksError> {
        let id = checked_id(work_mbid)?;
        let data = self
            .musicbrainz_json(
                &format!("work/{id}"),
                &[("inc", "artist-rels+work-rels+series-rels".to_owned())],
                "artists.composition.musicbrainz.v1",
                &id,
                LIST_TTL,
            )
            .await
            .map_err(|_| WorksError::Unavailable)?;
        if data["id"].as_str() != Some(id.as_str()) {
            return Err(WorksError::InvalidResponse);
        }
        let relations = relations(&data)?;
        let parts = ordered_parts(&data, relations)?;
        let summary = summarize(&data, relations, &parts)?;
        Ok(WorkDetails { summary, parts })
    }

    pub async fn list_work_recordings(
        &self,
        work_mbid: &str,
        offset: u32,
        limit: u32,
    ) -> Result<WorkPage<WorkRecording>, WorksError> {
        let work = checked_id(work_mbid)?;
        self.work_browse(
            "recording",
            ("work", work.clone()),
            "artist-credits+work-rels+artist-rels",
            "artists.composition-recordings.musicbrainz.v2",
            offset,
            limit,
            |value| recording(value, &work),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn work_browse<T>(
        &self,
        entity: &str,
        subject: (&str, String),
        includes: &str,
        namespace: &str,
        offset: u32,
        limit: u32,
        project: impl FnMut(&Value) -> Result<Option<T>, WorksError>,
    ) -> Result<WorkPage<T>, WorksError> {
        if offset > MAX_WORK_OFFSET || !(1..=MAX_WORK_PAGE).contains(&limit) {
            return Err(WorksError::Invalid);
        }
        let key = format!("{}:{offset}:{limit}", subject.1);
        let data = self
            .musicbrainz_json(
                entity,
                &[
                    subject,
                    ("inc", includes.to_owned()),
                    ("offset", offset.to_string()),
                    ("limit", limit.to_string()),
                ],
                namespace,
                &key,
                LIST_TTL,
            )
            .await
            .map_err(|_| WorksError::Unavailable)?;
        project_page(&data, entity, offset, limit, project)
    }
}

fn composer_work(value: &Value, artist_mbid: &str) -> Result<Option<WorkSummary>, WorksError> {
    // A browse row is related to this artist. It can still lack the composer
    // role. An absent relationship payload cannot establish either outcome.
    let relations = relations(value)?;
    let mut roles = relations
        .iter()
        .take(MAX_RELATIONS)
        .filter(|relation| {
            relation["target-type"] == "artist"
                && relation["direction"] == "backward"
                && relation["artist"]["id"].as_str() == Some(artist_mbid)
        })
        .peekable();
    if roles.peek().is_none() {
        return Err(WorksError::InvalidResponse);
    }
    if !roles.any(|relation| relation["type"] == "composer") {
        return Ok(None);
    }
    let parts = ordered_parts(value, relations)?;
    summarize(value, relations, &parts).map(Some)
}

fn project_page<T>(
    data: &Value,
    entity: &str,
    offset: u32,
    limit: u32,
    mut project: impl FnMut(&Value) -> Result<Option<T>, WorksError>,
) -> Result<WorkPage<T>, WorksError> {
    let number = |suffix: &str| {
        data[format!("{entity}-{suffix}").as_str()]
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .ok_or(WorksError::InvalidResponse)
    };
    let source_total = number("count")?;
    let rows = data[format!("{entity}s").as_str()]
        .as_array()
        .ok_or(WorksError::InvalidResponse)?;
    if number("offset")? != offset
        || rows.len() > limit as usize
        || (rows.is_empty() && offset < source_total)
        || (!rows.is_empty() && offset + rows.len() as u32 > source_total)
    {
        return Err(WorksError::InvalidResponse);
    }
    let next = offset + rows.len() as u32;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(item) = project(row)? {
            items.push(item);
        }
    }
    let has_more = next < source_total && next <= MAX_WORK_OFFSET;
    Ok(WorkPage {
        items,
        source_total,
        has_more,
        next_offset: has_more.then_some(next),
    })
}

fn relations(entity: &Value) -> Result<&[Value], WorksError> {
    entity["relations"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or(WorksError::InvalidResponse)
}

fn checked_id(raw: &str) -> Result<String, WorksError> {
    valid_mbid(raw)
        .then(|| raw.to_ascii_lowercase())
        .ok_or(WorksError::Invalid)
}

fn id(value: &Value) -> Option<String> {
    value.as_str().and_then(|raw| checked_id(raw).ok())
}

fn text(value: &Value, max: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= max && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn words(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|value| text(value, MAX_LABEL))
        .collect()
}

fn endpoint(kind: &str, mbid: &str) -> String {
    format!("{PUBLIC}/{kind}/{mbid}")
}

fn artist(value: &Value, credited: &Value, join_phrase: &Value) -> Option<ArtistCredit> {
    let mbid = id(&value["id"])?;
    let name = text(credited, MAX_LABEL).or_else(|| text(&value["name"], MAX_LABEL))?;
    let join_phrase = join_phrase
        .as_str()
        .filter(|text| text.len() <= 64 && !text.chars().any(char::is_control))
        .unwrap_or_default()
        .to_owned();
    Some(ArtistCredit {
        mbid,
        name,
        join_phrase,
    })
}

fn work_ref(value: &Value) -> Option<WorkRef> {
    let mbid = id(&value["id"])?;
    Some(WorkRef {
        title: text(&value["title"], MAX_LABEL)?,
        work_type: text(&value["type"], 96),
        disambiguation: text(&value["disambiguation"], MAX_LABEL),
        url: endpoint("work", &mbid),
        mbid,
    })
}

fn part(relation: &Value, mbid: &str) -> Option<WorkPart> {
    if relation["type"] != "parts" || relation["target-type"] != "work" {
        return None;
    }
    let work = work_ref(&relation["work"])?;
    (work.mbid != mbid).then(|| WorkPart {
        work,
        order: relation["ordering-key"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok()),
        attributes: words(&relation["attributes"]),
    })
}

fn ordered_parts(entity: &Value, relations: &[Value]) -> Result<Vec<WorkPart>, WorksError> {
    let mbid = id(&entity["id"]).ok_or(WorksError::InvalidResponse)?;
    let mut parts: Vec<_> = relations
        .iter()
        .take(MAX_RELATIONS)
        .filter(|relation| relation["direction"] == "forward")
        .filter_map(|relation| part(relation, &mbid))
        .collect();
    // Explicit ordering keys identify movement order. Stable sorting keeps
    // the provider's order for ties and for parts that have no number.
    parts.sort_by_key(|part| part.order.unwrap_or(u32::MAX));
    Ok(parts)
}

fn summarize(
    value: &Value,
    relations: &[Value],
    parts: &[WorkPart],
) -> Result<WorkSummary, WorksError> {
    let work = work_ref(value).ok_or(WorksError::InvalidResponse)?;
    let mut seen = HashSet::new();
    let composers = relations
        .iter()
        .take(MAX_RELATIONS)
        .filter(|relation| {
            relation["type"] == "composer"
                && relation["target-type"] == "artist"
                && relation["direction"] == "backward"
        })
        .filter_map(|relation| {
            artist(
                &relation["artist"],
                &relation["target-credit"],
                &Value::Null,
            )
        })
        .filter(|credit| seen.insert(credit.mbid.clone()))
        .collect();
    let parents = relations
        .iter()
        .take(MAX_RELATIONS)
        .filter(|relation| relation["direction"] == "backward")
        .filter_map(|relation| part(relation, &work.mbid))
        .collect();
    Ok(WorkSummary {
        work,
        composers,
        parents,
        has_parts: !parts.is_empty(),
        catalogue_numbers: catalogue_numbers(value, relations),
        iswcs: words(&value["iswcs"]),
        relations_truncated: relations.len() > MAX_RELATIONS,
    })
}

fn catalogue_numbers(value: &Value, relations: &[Value]) -> Vec<CatalogueNumber> {
    let mut rows = Vec::new();
    for attribute in value["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
    {
        let Some(catalogue) = text(&attribute["type"], 96) else {
            continue;
        };
        let kind = catalogue.to_ascii_lowercase();
        if !["catalog", "opus", "number"]
            .iter()
            .any(|label| kind.contains(label))
        {
            continue;
        }
        if let Some(number) = text(&attribute["value"], 96) {
            rows.push(CatalogueNumber {
                number,
                catalogue,
                series_mbid: None,
            });
        }
    }
    for relation in relations.iter().take(MAX_RELATIONS) {
        if relation["target-type"] != "series" {
            continue;
        }
        let Some(catalogue) = text(&relation["series"]["name"], MAX_LABEL) else {
            continue;
        };
        let Some(number) = text(&relation["attribute-values"]["number"], 96) else {
            continue;
        };
        rows.push(CatalogueNumber {
            number,
            catalogue,
            series_mbid: id(&relation["series"]["id"]),
        });
    }
    let mut seen = HashSet::new();
    rows.retain(|row| {
        seen.insert((
            row.catalogue.clone(),
            row.number.clone(),
            row.series_mbid.clone(),
        ))
    });
    rows
}

fn recording_performers(relations: &[Value]) -> Vec<RecordingPerformer> {
    let mut performers: Vec<RecordingPerformer> = Vec::new();
    for relation in relations
        .iter()
        .filter(|relation| relation["target-type"] == "artist")
    {
        let role = match relation["type"].as_str() {
            Some("performing orchestra") => RecordingRole::Ensemble,
            Some("conductor") => RecordingRole::Conductor,
            Some("performer" | "instrument" | "vocal") => RecordingRole::Performer,
            _ => continue,
        };
        let Some(artist) = artist(
            &relation["artist"],
            &relation["target-credit"],
            &Value::Null,
        ) else {
            continue;
        };
        let attributes = words(&relation["attributes"]);
        if let Some(existing) = performers
            .iter_mut()
            .find(|performer| performer.artist.mbid == artist.mbid && performer.role == role)
        {
            for attribute in attributes {
                if existing.attributes.len() < 32 && !existing.attributes.contains(&attribute) {
                    existing.attributes.push(attribute);
                }
            }
        } else if performers.len() < 32 {
            performers.push(RecordingPerformer {
                artist,
                role,
                attributes,
            });
        }
    }
    performers
}

fn recording(value: &Value, work: &str) -> Result<Option<WorkRecording>, WorksError> {
    let relations = relations(value)?;
    let mut relevant = relations
        .iter()
        .filter(|relation| {
            relation["target-type"] == "work" && relation["work"]["id"].as_str() == Some(work)
        })
        .peekable();
    if relevant.peek().is_none() {
        return Err(WorksError::InvalidResponse);
    }
    let performances: Vec<_> = relevant
        .filter(|relation| relation["type"] == "performance" && relation["direction"] == "forward")
        .take(32)
        .map(|relation| Performance {
            attributes: words(&relation["attributes"]),
            begin: text(&relation["begin"], 32),
            end: text(&relation["end"], 32),
        })
        .collect();
    if performances.is_empty() {
        return Ok(None);
    }
    let mbid = id(&value["id"]).ok_or(WorksError::InvalidResponse)?;
    let title = text(&value["title"], MAX_LABEL).ok_or(WorksError::InvalidResponse)?;
    let artists = value["artist-credit"]
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|credit| artist(&credit["artist"], &credit["name"], &credit["joinphrase"]))
        .collect();
    Ok(Some(WorkRecording {
        title,
        url: endpoint("recording", &mbid),
        mbid,
        artists,
        performers: recording_performers(relations),
        duration_seconds: value["length"]
            .as_u64()
            .filter(|ms| *ms > 0)
            .map(|ms| ms as f64 / 1000.),
        first_release_date: text(&value["first-release-date"], 32),
        disambiguation: text(&value["disambiguation"], MAX_LABEL),
        video: value["video"] == true,
        performances,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BACH: &str = "24f1766e-9635-4d58-a4d4-9413f9f98a4c";
    const PRELUDE: &str = "b80b189d-f15e-39fe-b965-a9ba030383d0";
    const COMPOSER_PAGE: &str =
        include_str!("../../tests/fixtures/musicbrainz-works/composer-page.json");
    const SUITE: &str = include_str!("../../tests/fixtures/musicbrainz-works/suite.json");
    const RECORDINGS_PAGE: &str =
        include_str!("../../tests/fixtures/musicbrainz-works/recordings-page.json");

    #[tokio::test]
    async fn a_composer_page_uses_one_provider_request_and_reuses_the_cache() {
        use axum::{
            extract::{OriginalUri, State},
            routing::get,
            Json, Router,
        };
        use std::sync::{Arc, Mutex};

        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/ws/2/work",
                get(
                    |State(requests): State<Arc<Mutex<Vec<String>>>>,
                     OriginalUri(uri): OriginalUri| async move {
                        requests.lock().unwrap().push(uri.to_string());
                        Json(serde_json::from_str::<Value>(COMPOSER_PAGE).unwrap())
                    },
                ),
            )
            .with_state(requests.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut artists = ArtistService::new(store).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        for _ in 0..2 {
            assert_eq!(
                artists
                    .list_composer_works(BACH, 0, 2)
                    .await
                    .unwrap()
                    .items
                    .len(),
                2
            );
        }
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains(&format!("artist={BACH}")));
        assert!(requests[0].contains("inc=artist-rels%2Bwork-rels%2Bseries-rels"));
        assert!(requests[0].contains("offset=0") && requests[0].contains("limit=2"));
        server.abort();
    }

    #[test]
    fn work_browse_keeps_provider_order_and_advances_past_unrelated_roles() {
        let mut data: Value = serde_json::from_str(COMPOSER_PAGE).unwrap();
        let page = project_page(&data, "work", 0, 2, |row| composer_work(row, BACH)).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(
            Some(page.items[0].work.mbid.as_str()),
            data["works"][0]["id"].as_str()
        );
        assert_eq!(
            Some(page.items[1].work.mbid.as_str()),
            data["works"][1]["id"].as_str()
        );
        assert_eq!(page.next_offset, Some(2));
        for row in data["works"].as_array_mut().unwrap() {
            for relation in row["relations"].as_array_mut().unwrap() {
                if relation["type"] == "composer" {
                    relation["type"] = json!("lyricist");
                }
            }
        }
        let page = project_page(&data, "work", 0, 2, |row| composer_work(row, BACH)).unwrap();
        assert!(page.items.is_empty());
        assert!(page.has_more);
        assert_eq!(page.next_offset, Some(2));
        data["works"][0]
            .as_object_mut()
            .unwrap()
            .remove("relations");
        assert!(matches!(
            project_page(&data, "work", 0, 2, |row| composer_work(row, BACH)),
            Err(WorksError::InvalidResponse)
        ));
    }

    #[test]
    fn empty_composer_page_and_wrong_provider_payload_are_distinct() {
        let empty = json!({"works":[],"work-count":0,"work-offset":0});
        let page = project_page(&empty, "work", 0, 25, |row| composer_work(row, BACH)).unwrap();
        assert!(page.items.is_empty() && !page.has_more && page.next_offset.is_none());
        assert!(matches!(
            project_page(&json!({"works":[]}), "work", 0, 25, |row| composer_work(
                row, BACH
            )),
            Err(WorksError::InvalidResponse)
        ));
        assert!(matches!(
            project_page(&empty, "work", 12, 25, |row| composer_work(row, BACH)),
            Err(WorksError::InvalidResponse)
        ));
        assert_eq!(checked_id("../../recording"), Err(WorksError::Invalid));
    }

    #[test]
    fn classical_hierarchy_uses_parts_and_keeps_catalogue_numbers() {
        let mut suite: Value = serde_json::from_str(SUITE).unwrap();
        let catalogue = json!({
            "type": "part of", "target-type": "series",
            "attribute-values": {"number": "BWV 1007"},
            "series": {"id": "d977f7fd-96c9-4e3e-83b5-eb484a9e6582", "name": "Bach-Werke-Verzeichnis"}
        });
        suite["relations"]
            .as_array_mut()
            .unwrap()
            .extend([catalogue.clone(), catalogue]);
        suite["attributes"] =
            json!([{"type":"Opus number","value":"4"},{"type":"Opus number","value":"15"}]);
        suite["relations"].as_array_mut().unwrap().reverse();

        let relations = relations(&suite).unwrap();
        let parts = ordered_parts(&suite, relations).unwrap();
        let summary = summarize(&suite, relations, &parts).unwrap();
        assert!(summary.has_parts);
        assert_eq!(summary.composers[0].mbid, BACH);
        assert_eq!(
            parts
                .iter()
                .map(|part| part.order.unwrap())
                .collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert_eq!(
            parts[0].attributes.first().map(String::as_str),
            Some("movement")
        );
        assert_eq!(
            summary
                .catalogue_numbers
                .iter()
                .map(|row| row.number.as_str())
                .collect::<Vec<_>>(),
            vec!["4", "15", "BWV 1007"]
        );
        // An arrangement relationship does not become a parent work.
        assert!(summary.parents.is_empty());
    }

    #[test]
    fn only_explicit_recording_relations_supply_performer_roles() {
        let mut data: Value = serde_json::from_str(RECORDINGS_PAGE).unwrap();
        let row = &mut data["recordings"][0];
        let artist = |n: u32, name: &str| json!({"id":format!("00000000-0000-4000-8000-{n:012}"), "name":name});
        let relation = |role: &str, artist: Value, attributes: &[&str]| json!({"target-type":"artist","type":role,"artist":artist,"attributes":attributes});
        let instrumentalist = artist(3, "Fixture soloist");
        row["relations"].as_array_mut().unwrap().extend([
            relation("recording engineer", artist(1, "Fixture engineer"), &[]),
            relation("performing orchestra", artist(2, "Fixture Orchestra"), &[]),
            relation("instrument", instrumentalist.clone(), &["cello"]),
            relation("instrument", instrumentalist, &["viola"]),
            relation("conductor", artist(4, "Fixture conductor"), &[]),
        ]);
        let projected = recording(row, PRELUDE).unwrap().unwrap();
        assert_eq!(projected.performers.len(), 3);
        assert_eq!(projected.performers[0].role, RecordingRole::Ensemble);
        assert_eq!(projected.performers[1].role, RecordingRole::Performer);
        assert_eq!(
            projected.performers[1]
                .attributes
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["cello", "viola"]
        );
        assert_eq!(projected.performers[2].role, RecordingRole::Conductor);
        assert!(recording(&data["recordings"][1], PRELUDE)
            .unwrap()
            .unwrap()
            .performers
            .is_empty());
    }

    #[test]
    fn recordings_require_the_actual_work_relationship_and_keep_distinct_ids() {
        let mut data: Value = serde_json::from_str(RECORDINGS_PAGE).unwrap();
        let page = project_page(&data, "recording", 0, 2, |row| recording(row, PRELUDE)).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_ne!(page.items[0].mbid, page.items[1].mbid);
        assert!(page.items[0]
            .url
            .starts_with("https://musicbrainz.org/recording/"));
        assert_eq!(page.items[0].performances.len(), 1);
        assert_eq!(page.next_offset, Some(2));
        data["recordings"][0]["relations"][0]["work"]["id"] = json!(BACH);
        assert!(matches!(
            project_page(&data, "recording", 0, 2, |row| recording(row, PRELUDE)),
            Err(WorksError::InvalidResponse)
        ));
    }
}
