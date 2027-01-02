//! Releases popular now among those first released in a chosen period.
//!
//! Wikidata names candidates (dated, with country and genre), ListenBrainz ranks them by how many
//! of its users listen to them today, and MusicBrainz decides each one's date and type. With no
//! country or genre, ListenBrainz's own all-time top releases are candidates too.
//! Public data only; nothing about the library leaves the device.

use super::{places::public_client, ArtistService};
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
    time::Duration,
};

pub const MAX_PERIOD_PAGE: u32 = 50;
pub const MAX_PERIOD_OFFSET: u32 = 1000;
pub const FIRST_YEAR: u16 = 1850;

const CACHE: &str = "artists.period.popularity.v1";
const TOP: &str = "top";
/// How long a saved list is kept; an older one than `FRESH_DAYS` is shown while it is renewed.
const KEEP_SECONDS: u64 = 365 * 24 * 3600;
const FRESH_DAYS: i64 = 30;
const CANDIDATES: u32 = 400;
const DETAILS: usize = 100;
const FALLBACK_DETAILS: usize = 50;
const BODY_LIMIT: usize = 4 * 1024 * 1024;
/// The top 100 albums of each decade, made by `scripts/build_period_popularity.py` from
/// Wikidata, ListenBrainz and MusicBrainz data (all CC0).
const STARTING: &str = include_str!("period-popularity.json");
const STARTING_ROWS: usize = 100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeriodKind {
    #[default]
    Album,
    Ep,
    Single,
    All,
}

impl PeriodKind {
    fn admits(self, kind: &str) -> bool {
        match self {
            Self::Album => kind == "album",
            Self::Ep => kind == "ep",
            Self::Single => kind == "single",
            Self::All => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PeriodQuery {
    pub from_year: u16,
    pub to_year: u16,
    pub country_code: Option<String>,
    pub genre: Option<String>,
    pub kind: PeriodKind,
    pub include_compilations: bool,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodRelease {
    pub rank: u32,
    pub release_group_mbid: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist_mbid: Option<String>,
    pub first_released: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// ListenBrainz users who have listened to it.
    pub listeners: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodPage {
    pub items: Vec<PeriodRelease>,
    pub next_offset: Option<u32>,
    /// When the ranking was made.
    pub as_of: String,
    /// Compilations and live albums passed over up to the end of this page.
    pub left_out: u32,
    /// Recent favourites may still be missing: the all-time top list is being fetched.
    pub incomplete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodError {
    Invalid,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Detail {
    title: String,
    artist: String,
    artist_mbid: Option<String>,
    date: String,
    kind: String,
    compilation_or_live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Candidate {
    id: String,
    listeners: u64,
    /// Wikidata calls it a compilation or a live album.
    #[serde(default)]
    flagged: bool,
    #[serde(default)]
    detail: Option<Detail>,
    /// Asked for and not known to MusicBrainz.
    #[serde(default)]
    missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    at: String,
    rows: Vec<Candidate>,
}

impl Saved {
    fn stale(&self) -> bool {
        DateTime::parse_from_rfc3339(&self.at).map_or(true, |at| {
            (Utc::now() - at.to_utc()).num_days() >= FRESH_DAYS
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    from: u16,
    to: u16,
    country: Option<String>,
    genre: Option<String>,
}

impl Scope {
    fn world(&self) -> bool {
        self.country.is_none() && self.genre.is_none()
    }

    fn key(&self) -> String {
        format!(
            "{}-{}:{}:{}",
            self.from,
            self.to,
            self.country.as_deref().unwrap_or(""),
            self.genre.as_deref().unwrap_or("")
        )
    }

    fn holds(&self, date: &str) -> bool {
        date.get(..4)
            .and_then(|year| year.parse::<u16>().ok())
            .is_some_and(|year| (self.from..=self.to).contains(&year))
    }
}

fn scope(query: &PeriodQuery) -> Result<Scope, PeriodError> {
    let last = u16::try_from(Utc::now().year() + 10).unwrap_or(2100);
    if query.from_year < FIRST_YEAR
        || query.to_year > last
        || query.from_year > query.to_year
        || !(1..=MAX_PERIOD_PAGE).contains(&query.limit)
        || query.offset > MAX_PERIOD_OFFSET
    {
        return Err(PeriodError::Invalid);
    }
    let country = match query.country_code.as_deref() {
        None => None,
        Some(code) if code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Some(code.to_ascii_uppercase())
        }
        Some(_) => return Err(PeriodError::Invalid),
    };
    let genre = match query.genre.as_deref().map(str::trim) {
        None | Some("") => None,
        // The word goes into a query: letters, digits and the marks genre names use.
        Some(genre)
            if genre.chars().count() <= 60
                && genre
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -&'+/".contains(c)) =>
        {
            Some(genre.to_lowercase())
        }
        Some(_) => return Err(PeriodError::Invalid),
    };
    Ok(Scope {
        from: query.from_year,
        to: query.to_year,
        country,
        genre,
    })
}

/// Wikidata's question for the most written-about releases of a period.
fn wikidata_query(scope: &Scope) -> String {
    let mut wanted = format!(
        "?rg wdt:P436 ?mbid; wdt:P577 ?date; wikibase:sitelinks ?n. \
         OPTIONAL {{ ?rg wdt:P31 ?kind. VALUES ?kind {{ wd:Q222910 wd:Q209939 }} }} \
         FILTER(?date >= \"{:04}-01-01T00:00:00Z\"^^xsd:dateTime && \
         ?date <= \"{:04}-12-31T00:00:00Z\"^^xsd:dateTime)",
        scope.from, scope.to
    );
    if let Some(country) = &scope.country {
        wanted.push_str(&format!(
            " ?c wdt:P297 \"{country}\". {{ ?rg wdt:P495 ?c }} UNION \
             {{ ?rg wdt:P175 ?who. {{ ?who wdt:P495 ?c }} UNION {{ ?who wdt:P27 ?c }} }}"
        ));
    }
    if let Some(genre) = &scope.genre {
        wanted.push_str(&format!(
            " VALUES ?label {{ \"{genre}\"@en \"{genre} music\"@en }} ?named rdfs:label ?label. \
             ?rg wdt:P136 ?g. ?g wdt:P279* ?named."
        ));
    }
    format!(
        "SELECT DISTINCT ?mbid ?date ?n ?kind WHERE {{ {wanted} }} \
         ORDER BY DESC(?n) LIMIT {CANDIDATES}"
    )
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn mbid(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|id| super::valid_mbid(id))
        .map(str::to_ascii_lowercase)
}

/// (release group, whether Wikidata calls it a compilation or live album), each once.
fn parse_wikidata(value: &Value) -> Option<Vec<(String, bool)>> {
    let mut rows: Vec<(String, bool)> = Vec::new();
    let mut places = HashMap::new();
    for row in value["results"]["bindings"].as_array()? {
        let Some(id) = mbid(&row["mbid"]["value"]) else {
            continue;
        };
        let flagged = row["kind"]["value"].is_string();
        match places.get(&id) {
            Some(&place) => {
                let row: &mut (String, bool) = &mut rows[place];
                row.1 |= flagged;
            }
            None => {
                places.insert(id.clone(), rows.len());
                rows.push((id, flagged));
            }
        }
    }
    Some(rows)
}

fn parse_musicbrainz(value: &Value) -> Option<HashMap<String, Detail>> {
    Some(
        value["release-groups"]
            .as_array()?
            .iter()
            .filter_map(|group| {
                let credits = group["artist-credit"].as_array()?;
                let artist: String = credits
                    .iter()
                    .map(|credit| {
                        format!(
                            "{}{}",
                            credit["name"].as_str().unwrap_or_default(),
                            credit["joinphrase"].as_str().unwrap_or_default()
                        )
                    })
                    .collect();
                let secondary = group["secondary-types"].as_array();
                Some((
                    mbid(&group["id"])?,
                    Detail {
                        title: text(&group["title"])?,
                        artist: text(&json!(artist))?,
                        artist_mbid: credits.first().and_then(|c| mbid(&c["artist"]["id"])),
                        date: text(&group["first-release-date"])?,
                        kind: group["primary-type"]
                            .as_str()
                            .unwrap_or("other")
                            .to_ascii_lowercase(),
                        compilation_or_live: secondary
                            .into_iter()
                            .flatten()
                            .any(|kind| matches!(kind.as_str(), Some("Compilation" | "Live"))),
                    },
                ))
            })
            .collect(),
    )
}

/// ListenBrainz's copy of the same MusicBrainz facts, without the compilation and live marks.
fn parse_listenbrainz(value: &Value) -> Option<HashMap<String, Detail>> {
    Some(
        value
            .as_object()?
            .iter()
            .filter_map(|(id, row)| {
                let group = &row["release_group"];
                Some((
                    mbid(&json!(id))?,
                    Detail {
                        title: text(&group["name"])?,
                        artist: text(&row["artist"]["name"])?,
                        artist_mbid: mbid(&row["artist"]["artists"][0]["artist_mbid"]),
                        date: text(&group["date"])?,
                        kind: group["type"]
                            .as_str()
                            .unwrap_or("other")
                            .to_ascii_lowercase(),
                        compilation_or_live: false,
                    },
                ))
            })
            .collect(),
    )
}

fn starting_rows(scope: &Scope) -> Option<(String, Vec<PeriodRelease>, u32)> {
    static FILE: OnceLock<Value> = OnceLock::new();
    let file = FILE.get_or_init(|| serde_json::from_str(STARTING).unwrap_or_default());
    if !scope.world() || scope.from % 10 != 0 || scope.to != scope.from + 9 {
        return None;
    }
    let decade = &file["decades"][scope.from.to_string()];
    let rows = decade["rows"]
        .as_array()?
        .iter()
        .zip(1..)
        .filter_map(|(row, rank)| {
            Some(PeriodRelease {
                rank,
                release_group_mbid: mbid(&row[0])?,
                title: text(&row[1])?,
                artist: text(&row[2])?,
                artist_mbid: None,
                first_released: text(&row[3])?,
                kind: "album".into(),
                listeners: row[4].as_u64()?,
            })
        })
        .collect::<Vec<_>>();
    let left_out = u32::try_from(decade["leftOut"].as_u64().unwrap_or(0)).unwrap_or(0);
    (!rows.is_empty()).then(|| (file["at"].as_str().unwrap_or("").to_owned(), rows, left_out))
}

impl ArtistService {
    pub async fn period_popularity(&self, query: &PeriodQuery) -> Result<PeriodPage, PeriodError> {
        let scope = scope(query)?;
        let key = scope.key();
        let (offset, limit) = (query.offset as usize, query.limit as usize);
        let end = offset + limit;
        let saved = self.saved_period(&key);

        // The usual choice answers at once from the file that came with the app.
        if saved.is_none()
            && query.kind == PeriodKind::Album
            && !query.include_compilations
            && end <= STARTING_ROWS
        {
            if let Some((as_of, rows, left_out)) = starting_rows(&scope) {
                let file = Saved {
                    at: as_of.clone(),
                    rows: Vec::new(),
                };
                if file.stale() {
                    self.renew_period(scope.clone());
                }
                let more = end < rows.len() || rows.len() == STARTING_ROWS;
                return Ok(PeriodPage {
                    items: rows.into_iter().skip(offset).take(limit).collect(),
                    next_offset: more.then_some(query.offset + query.limit),
                    as_of,
                    left_out,
                    incomplete: false,
                });
            }
        }

        let mut saved = match saved {
            Some(saved) => {
                if saved.stale() {
                    self.renew_period(scope.clone());
                }
                saved
            }
            None => {
                let saved = self.fetch_candidates(&scope).await?;
                self.save_period(&key, &saved);
                saved
            }
        };

        let mut rows = saved.rows.clone();
        let mut incomplete = false;
        if scope.world() {
            let top = self.saved_period(TOP);
            if top.as_ref().is_none_or(Saved::stale) {
                self.renew_top();
            }
            match top {
                Some(top) => merge(&mut rows, top.rows, &scope),
                None => incomplete = true,
            }
        }
        rows.sort_by(|a, b| b.listeners.cmp(&a.listeners).then(a.id.cmp(&b.id)));

        let mut items = Vec::new();
        let (mut matched, mut left_out, mut asked, mut changed) = (0, 0, false, false);
        let mut next_offset = None;
        let mut place = 0;
        while place < rows.len() {
            if rows[place].detail.is_none() && !rows[place].missing {
                let wanted: Vec<String> = rows[place..]
                    .iter()
                    .filter(|row| row.detail.is_none() && !row.missing)
                    .take(DETAILS)
                    .map(|row| row.id.clone())
                    .collect();
                match self.release_details(&wanted).await {
                    Ok(found) => {
                        fill(&mut rows, &wanted, &found);
                        fill(&mut saved.rows, &wanted, &found);
                        (asked, changed) = (true, true);
                    }
                    // A page already under way is better than none.
                    Err(error) if items.is_empty() && !asked => return Err(error),
                    Err(_) => {
                        next_offset = Some(query.offset + items.len() as u32);
                        break;
                    }
                }
                continue;
            }
            let row = &rows[place];
            place += 1;
            let Some(detail) = &row.detail else { continue };
            if !scope.holds(&detail.date) || !query.kind.admits(&detail.kind) {
                continue;
            }
            if !query.include_compilations && (row.flagged || detail.compilation_or_live) {
                if matched < end {
                    left_out += 1;
                }
                continue;
            }
            if matched == end {
                next_offset = Some(query.offset + query.limit);
                break;
            }
            if matched >= offset {
                items.push(PeriodRelease {
                    rank: matched as u32 + 1,
                    release_group_mbid: row.id.clone(),
                    title: detail.title.clone(),
                    artist: detail.artist.clone(),
                    artist_mbid: detail.artist_mbid.clone(),
                    first_released: detail.date.clone(),
                    kind: detail.kind.clone(),
                    listeners: row.listeners,
                });
            }
            matched += 1;
        }
        if changed {
            self.save_period(&key, &saved);
        }
        Ok(PeriodPage {
            items,
            next_offset,
            as_of: saved.at,
            left_out,
            incomplete,
        })
    }

    fn saved_period(&self, key: &str) -> Option<Saved> {
        let value = self.store.get_provider_cache(CACHE, key).ok()??;
        serde_json::from_value(value).ok()
    }

    fn save_period(&self, key: &str, saved: &Saved) {
        if let Ok(value) = serde_json::to_value(saved) {
            let _ = self
                .store
                .set_provider_cache(CACHE, key, &value, KEEP_SECONDS);
        }
    }

    /// Renew an old list behind the answer that showed it. Nothing runs unless a list is opened.
    fn renew_period(&self, scope: Scope) {
        let service = self.clone();
        once(scope.key(), async move {
            if let Ok(mut saved) = service.fetch_candidates(&scope).await {
                let first: Vec<String> = saved
                    .rows
                    .iter()
                    .take(DETAILS)
                    .map(|row| row.id.clone())
                    .collect();
                if let Ok(found) = service.release_details(&first).await {
                    fill(&mut saved.rows, &first, &found);
                }
                service.save_period(&scope.key(), &saved);
            }
        });
    }

    fn renew_top(&self) {
        let service = self.clone();
        once(TOP.into(), async move {
            if let Ok(saved) = service.fetch_top().await {
                service.save_period(TOP, &saved);
            }
        });
    }

    async fn fetch_candidates(&self, scope: &Scope) -> Result<Saved, PeriodError> {
        let request = public_client()
            .map_err(|_| PeriodError::Unavailable)?
            .get(&self.endpoints.wikidata)
            .query(&[
                ("format", "json"),
                ("query", wikidata_query(scope).as_str()),
            ])
            .timeout(Duration::from_secs(45));
        let found = parse_wikidata(&read_json(request).await?).ok_or(PeriodError::Unavailable)?;
        let listeners = self
            .release_listeners(&found.iter().map(|row| row.0.clone()).collect::<Vec<_>>())
            .await?;
        Ok(Saved {
            at: Utc::now().to_rfc3339(),
            rows: found
                .into_iter()
                .filter_map(|(id, flagged)| {
                    Some(Candidate {
                        listeners: *listeners.get(&id)?,
                        id,
                        flagged,
                        detail: None,
                        missing: false,
                    })
                })
                .collect(),
        })
    }

    /// ListenBrainz's all-time top releases, dated once and reused for every period.
    async fn fetch_top(&self) -> Result<Saved, PeriodError> {
        let request = public_client()
            .map_err(|_| PeriodError::Unavailable)?
            .get(format!(
                "{}/stats/sitewide/release-groups",
                self.endpoints.listenbrainz
            ))
            .query(&[("range", "all_time"), ("count", "1000")]);
        let value = read_json(request).await?;
        let ids: Vec<String> = value["payload"]["release_groups"]
            .as_array()
            .ok_or(PeriodError::Unavailable)?
            .iter()
            .filter_map(|row| mbid(&row["release_group_mbid"]))
            .collect();
        let listeners = self.release_listeners(&ids).await?;
        let mut rows: Vec<Candidate> = ids
            .into_iter()
            .filter_map(|id| {
                Some(Candidate {
                    listeners: *listeners.get(&id)?,
                    id,
                    flagged: false,
                    detail: None,
                    missing: false,
                })
            })
            .collect();
        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        for wanted in ids.chunks(DETAILS) {
            let found = self.release_details(wanted).await?;
            fill(&mut rows, wanted, &found);
        }
        Ok(Saved {
            at: Utc::now().to_rfc3339(),
            rows,
        })
    }

    /// Listener counts; releases nobody has listened to are left out.
    async fn release_listeners(&self, ids: &[String]) -> Result<HashMap<String, u64>, PeriodError> {
        let mut listeners = HashMap::new();
        for ids in ids.chunks(500) {
            let request = public_client()
                .map_err(|_| PeriodError::Unavailable)?
                .post(format!(
                    "{}/popularity/release-group",
                    self.endpoints.listenbrainz
                ))
                .json(&json!({"release_group_mbids": ids}));
            let value = read_json(request).await?;
            for row in value.as_array().ok_or(PeriodError::Unavailable)? {
                if let (Some(id), Some(count @ 1..)) = (
                    mbid(&row["release_group_mbid"]),
                    row["total_user_count"].as_u64(),
                ) {
                    listeners.insert(id, count);
                }
            }
        }
        Ok(listeners)
    }

    /// Title, artist, first release date and type of up to `DETAILS` releases: from MusicBrainz,
    /// or from ListenBrainz's copy of it when MusicBrainz is busy.
    async fn release_details(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, Detail>, PeriodError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let url = self
            .musicbrainz_url(
                "release-group",
                &[
                    ("query", format!("rgid:({})", ids.join(" OR "))),
                    ("limit", DETAILS.to_string()),
                ],
            )
            .map_err(|_| PeriodError::Unavailable)?;
        if let Ok(value) = self
            .send_json_with_status(Some("musicbrainz"), url, false, None)
            .await
        {
            if let Some(found) = parse_musicbrainz(&value) {
                return Ok(found);
            }
        }
        let mut found = HashMap::new();
        for ids in ids.chunks(FALLBACK_DETAILS) {
            let request = public_client()
                .map_err(|_| PeriodError::Unavailable)?
                .get(format!(
                    "{}/metadata/release_group/",
                    self.endpoints.listenbrainz
                ))
                .query(&[
                    ("release_group_mbids", ids.join(",").as_str()),
                    ("inc", "artist"),
                ]);
            found.extend(
                parse_listenbrainz(&read_json(request).await?).ok_or(PeriodError::Unavailable)?,
            );
        }
        Ok(found)
    }
}

fn fill(rows: &mut [Candidate], asked: &[String], found: &HashMap<String, Detail>) {
    let asked: HashSet<&String> = asked.iter().collect();
    for row in rows.iter_mut().filter(|row| asked.contains(&row.id)) {
        row.detail = found.get(&row.id).cloned();
        row.missing = row.detail.is_none();
    }
}

/// Add the top releases of the period that Wikidata's order passed over.
fn merge(rows: &mut Vec<Candidate>, top: Vec<Candidate>, scope: &Scope) {
    let places: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(place, row)| (row.id.clone(), place))
        .collect();
    for row in top {
        if !row.detail.as_ref().is_some_and(|d| scope.holds(&d.date)) {
            continue;
        }
        match places.get(&row.id) {
            Some(&place) => {
                if rows[place].detail.is_none() {
                    rows[place].detail = row.detail;
                }
            }
            None => rows.push(row),
        }
    }
}

/// One renewal of a list at a time.
fn once(key: String, task: impl std::future::Future<Output = ()> + Send + 'static) {
    static RUNNING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let running = RUNNING.get_or_init(Default::default);
    if !running.lock().is_ok_and(|mut set| set.insert(key.clone())) {
        return;
    }
    tokio::spawn(async move {
        task.await;
        if let Ok(mut set) = running.lock() {
            set.remove(&key);
        }
    });
}

async fn read_json(request: reqwest::RequestBuilder) -> Result<Value, PeriodError> {
    let mut response = request.send().await.map_err(|_| PeriodError::Unavailable)?;
    if !response.status().is_success() {
        return Err(PeriodError::Unavailable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| PeriodError::Unavailable)?
    {
        if chunk.len() > BODY_LIMIT - body.len() {
            return Err(PeriodError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| PeriodError::Unavailable)
}

#[cfg(test)]
#[path = "period_tests.rs"]
mod tests;
