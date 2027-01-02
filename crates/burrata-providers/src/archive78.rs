//! Old 78 rpm records on archive.org (the Great 78 Project's George Blood
//! transfers) as an ordinary source. A result is one side of a record; it plays
//! from its own item and nowhere else.
//!
//! The track stores the item's identifier, never an audio address.
use crate::relisten::playback::{follow, Hop};
use burrata_core::{
    models::Track,
    record78::{record_side, RecordMetadata, RecordSide},
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use url::Url;

pub const PROVIDER: &str = "archive78";
pub const NAME: &str = "78 rpm records";

pub const BUSY: &str = "archive.org is busy. Try again in a moment.";
pub const UNREACHABLE: &str = "archive.org could not be reached. Try again later.";
pub const GONE: &str = "This record is no longer available on archive.org.";
pub const NOT_A_SOURCE: &str = "A 78 rpm record plays only from its own transfer.";
pub const WATCH_REFUSED: &str = "A 78 rpm record can't be watched for: download it directly.";

const COLLECTION: &str = "georgeblood";
const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// One JSON document from archive.org.
pub type Fetch = Arc<dyn Fn(Url) -> BoxFuture<'static, Result<Value, &'static str>> + Send + Sync>;

async fn https_json(url: Url) -> Result<Value, &'static str> {
    let addresses = crate::net_safety::resolve_public_addresses(&url)
        .await
        .map_err(|_| UNREACHABLE)?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("Burrata/", env!("CARGO_PKG_VERSION")))
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(url.host_str().ok_or(UNREACHABLE)?, &addresses)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| UNREACHABLE)?;
    let mut response = client.get(url).send().await.map_err(|_| UNREACHABLE)?;
    match response.status().as_u16() {
        200 => {}
        429 | 503 | 507 => return Err(BUSY),
        _ => return Err(UNREACHABLE),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNREACHABLE)? {
        if body.len() + chunk.len() > MAX_ANSWER {
            return Err(UNREACHABLE);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| UNREACHABLE)
}

pub fn default_fetch() -> Fetch {
    Arc::new(|url| Box::pin(https_json(url)))
}

/// archive.org answers "busy" now and then; one more try is usually enough.
async fn fetch_twice(fetch: &Fetch, url: Url) -> Result<Value, &'static str> {
    match fetch(url.clone()).await {
        Err(BUSY) => {
            tokio::time::sleep(Duration::from_millis(700)).await;
            fetch(url).await
        }
        answer => answer,
    }
}

/// The search address for the words of `query`. Only letters and digits reach
/// it, in small letters, so nothing in it can be read as a search operator.
fn search_url(query: &str, page: u32, limit: usize) -> Option<Url> {
    let words = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(12)
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    if words.is_empty() {
        return None;
    }
    search_request(&format!("({})", words.join(" AND ")), page, limit)
}

fn search_request(terms: &str, page: u32, limit: usize) -> Option<Url> {
    let mut url = Url::parse("https://archive.org/advancedsearch.php").ok()?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair(
            "q",
            &format!("collection:{COLLECTION} AND NOT access-restricted-item:true AND {terms}"),
        );
        for field in [
            "identifier",
            "title",
            "creator",
            "description",
            "publisher",
            "year",
        ] {
            pairs.append_pair("fl[]", field);
        }
        pairs
            .append_pair("rows", &limit.to_string())
            .append_pair("page", &page.to_string())
            .append_pair("output", "json");
    }
    Some(url)
}

fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text],
        Value::Array(rows) => rows.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn valid_identifier(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier.len() <= 200
        && identifier
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && !identifier.starts_with('.')
}

fn side_of(item: &Value) -> Option<(&str, RecordSide)> {
    let text = |key: &str| strings(&item[key]).first().copied().unwrap_or_default();
    let identifier = text("identifier");
    if !valid_identifier(identifier) {
        return None;
    }
    let creators = strings(&item["creator"]);
    let side = record_side(&RecordMetadata {
        identifier,
        title: text("title"),
        creators: &creators,
        description: &strings(&item["description"]).join(" "),
        publisher: text("publisher"),
        year: item["year"].as_i64().or_else(|| text("year").parse().ok()),
    });
    Some((identifier, side))
}

fn track(identifier: &str, side: &RecordSide) -> Option<Track> {
    let title = side.title.clone()?;
    let url = format!("https://archive.org/details/{identifier}");
    // "Columbia 14451-D": what a collector calls the record.
    let record = side
        .label
        .as_ref()
        .zip(side.catalogue_number.as_ref())
        .map(|(label, number)| format!("{label} {number}"));
    Some(Track {
        id: format!("{PROVIDER}:{identifier}"),
        provider: PROVIDER.into(),
        provider_id: identifier.into(),
        source_url: url.clone(),
        artist: side
            .performer
            .clone()
            .unwrap_or_else(|| "Unknown performer".into()),
        title,
        album: record,
        label: side.label.clone(),
        catalog_number: side.catalogue_number.clone(),
        track_number: side.side.map(|side| if side == 'A' { 1 } else { 2 }),
        // The year is often the pressing's: shown only beside the label.
        release_date: side
            .year
            .filter(|_| side.label.is_some())
            .map(|year| year.to_string()),
        // The archive's small picture of the item, usually the label.
        artwork_url: Some(format!("https://archive.org/services/img/{identifier}")),
        local_availability: "none".into(),
        provenance: json!({
            // The transfer is the recording: nothing may search for another one.
            "explicitSourceLock": true,
            "playbackMode": "source",
            "record": {
                "side": side.side.map(String::from),
                "composer": side.composer,
                "matrixNumber": side.matrix_number,
                "url": url,
            },
        }),
        ..Default::default()
    })
}

/// The tracks of one search answer. Several transfers of the same side (the
/// same label, matrix number and title) are one row.
fn tracks(answer: &Value) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    answer["response"]["docs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(side_of)
        .filter(|(_, side)| match (&side.label, &side.matrix_number) {
            (Some(label), Some(matrix)) => seen.insert((
                label.to_lowercase(),
                matrix.to_lowercase(),
                side.title.as_deref().unwrap_or_default().to_lowercase(),
            )),
            _ => true,
        })
        .filter_map(|(identifier, side)| track(identifier, &side))
        .collect()
}

/// One page of matching sides, and the cursor of the next one.
pub async fn search(
    fetch: &Fetch,
    query: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(Vec<Track>, Option<String>), &'static str> {
    let page = cursor
        .and_then(|cursor| cursor.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 100);
    let Some(url) = search_url(query, page, limit) else {
        return Ok((Vec::new(), None));
    };
    let answer = fetch_twice(fetch, url).await?;
    if !answer["response"].is_object() {
        return Err(UNREACHABLE);
    }
    let found = answer["response"]["numFound"].as_u64().unwrap_or(0);
    let more = u64::from(page) * (limit as u64) < found && page < 100;
    Ok((tracks(&answer), more.then(|| (page + 1).to_string())))
}

/// The digits shared by the two sides of one disc: "…_gbia0200392a".
fn disc(identifier: &str) -> Option<&str> {
    let (_, number) = identifier.rsplit_once("_gbia")?;
    number.strip_suffix(['a', 'b'])
}

/// Where to look for the other side: the same label and catalogue number.
/// Both are quoted, and stripped of anything that could end the quote.
fn other_side_url(side: &RecordSide) -> Option<Url> {
    let quoted = |text: &str| {
        let text = text.replace(['"', '\\'], " ");
        (!text.trim().is_empty()).then(|| text.trim().to_owned())
    };
    let label = quoted(side.label.as_deref()?)?;
    let number = quoted(side.catalogue_number.as_deref()?)?;
    search_request(
        &format!("publisher:\"{label}\" AND description:\"Catalog number: {number}\""),
        1,
        50,
    )
}

/// The other side of a disc, only when there is no doubt which it is: the
/// other letter of the same disc number, or else a single song under the same
/// label and number by the same performer.
fn other_side<'a>(
    identifier: &str,
    side: &RecordSide,
    docs: &'a [Value],
) -> Option<(&'a str, RecordSide)> {
    let same = |a: &Option<String>, b: &Option<String>| {
        a.as_ref()
            .zip(b.as_ref())
            .is_some_and(|(a, b)| a.to_lowercase() == b.to_lowercase())
    };
    let own = side.side?;
    let mut found = docs
        .iter()
        .filter_map(side_of)
        .filter(|(_, other)| {
            other.side.is_some_and(|other| other != own)
                && same(&other.label, &side.label)
                && same(&other.catalogue_number, &side.catalogue_number)
        })
        .collect::<Vec<_>>();
    if let Some(at) = found
        .iter()
        .position(|(other, _)| disc(identifier).is_some() && disc(other) == disc(identifier))
    {
        return Some(found.swap_remove(at));
    }
    found.retain(|(_, other)| same(&other.performer, &side.performer));
    let (_, first) = found.first()?;
    let one_song = found.iter().all(|(_, other)| {
        same(&other.title, &first.title) && (other.matrix_number == first.matrix_number)
    });
    one_song.then(|| found.swap_remove(0))
}

/// A record as a release of its sides, side A first. A record whose other side
/// is not certain, or cannot be looked up, has only the side asked for.
pub async fn record(fetch: &Fetch, identifier: &str) -> Result<Vec<Track>, &'static str> {
    if !valid_identifier(identifier) {
        return Err(GONE);
    }
    let url =
        Url::parse(&format!("https://archive.org/metadata/{identifier}")).map_err(|_| GONE)?;
    let item = fetch_twice(fetch, url).await?;
    let metadata = &item["metadata"];
    if !strings(&metadata["collection"]).contains(&COLLECTION)
        || metadata["access-restricted-item"] == "true"
    {
        return Err(GONE);
    }
    let (_, side) = side_of(metadata).ok_or(GONE)?;
    let mut own = track(identifier, &side).ok_or(GONE)?;
    // This side's length comes with the answer; the other side's would take a
    // request of its own, so it is filled in when that side is first opened.
    own.duration_seconds = item["files"]
        .as_array()
        .and_then(|files| file(files, &["VBR MP3", "24bit Flac", "Flac"]))
        .and_then(|file| seconds(file["length"].as_str()?));
    let mut tracks = vec![own];
    if let Some(url) = other_side_url(&side) {
        if let Ok(answer) = fetch_twice(fetch, url).await {
            let docs = answer["response"]["docs"].as_array();
            tracks.extend(
                docs.and_then(|docs| other_side(identifier, &side, docs))
                    .and_then(|(identifier, side)| track(identifier, &side)),
            );
        }
    }
    tracks.sort_by_key(|track| track.track_number);
    Ok(tracks)
}

pub struct RecordAudio {
    pub url: Url,
    pub codec: &'static str,
    pub duration_seconds: Option<f64>,
}

/// "246.9" or "04:06".
fn seconds(length: &str) -> Option<f64> {
    length
        .split(':')
        .try_fold(0.0, |total, part| {
            part.parse::<f64>().ok().map(|part| total * 60.0 + part)
        })
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
}

/// The preferred transfer of one format. The files copied to readable names are
/// the ones the engineer chose; the others carry the item's identifier.
fn file<'a>(files: &'a [Value], formats: &[&str]) -> Option<&'a Value> {
    let named = |file: &&Value| {
        formats.contains(&file["format"].as_str().unwrap_or_default())
            && file["private"] != "true"
            && file["name"]
                .as_str()
                .is_some_and(|name| !name.is_empty() && !name.split('/').any(|part| part == ".."))
    };
    let chosen = |file: &&Value| {
        let name = file["name"].as_str().unwrap_or_default();
        !name.starts_with("78_") && !name.starts_with("_78_")
    };
    files
        .iter()
        .filter(named)
        .find(chosen)
        .or_else(|| files.iter().find(named))
}

/// The address of exactly this side's audio: FLAC for a lossless quality
/// choice, otherwise MP3.
pub async fn audio(
    fetch: &Fetch,
    hop: &Hop,
    identifier: &str,
    lossless: bool,
) -> Result<RecordAudio, &'static str> {
    if !valid_identifier(identifier) {
        return Err(GONE);
    }
    let url =
        Url::parse(&format!("https://archive.org/metadata/{identifier}")).map_err(|_| GONE)?;
    let item = fetch_twice(fetch, url).await?;
    let in_collection = strings(&item["metadata"]["collection"]).contains(&COLLECTION);
    if !in_collection || item["metadata"]["access-restricted-item"] == "true" {
        return Err(GONE);
    }
    let files = item["files"].as_array().ok_or(GONE)?;
    let flac = file(files, &["24bit Flac", "Flac"]).map(|file| (file, "flac"));
    let mp3 = file(files, &["VBR MP3"]).map(|file| (file, "mp3"));
    let (file, codec) = if lossless { flac.or(mp3) } else { mp3.or(flac) }.ok_or(GONE)?;
    let mut address = Url::parse("https://archive.org/download/").map_err(|_| GONE)?;
    address
        .path_segments_mut()
        .map_err(|_| GONE)?
        .pop_if_empty()
        .push(identifier)
        .extend(file["name"].as_str().unwrap_or_default().split('/'));
    Ok(RecordAudio {
        url: follow(address.as_str(), hop)
            .await
            .map_err(|_| UNREACHABLE)?,
        codec,
        duration_seconds: file["length"].as_str().and_then(seconds),
    })
}

#[cfg(test)]
#[path = "archive78_tests.rs"]
mod tests;
