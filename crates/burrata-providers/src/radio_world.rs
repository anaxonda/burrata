//! Every working station that reports a position, for the world map: only its ID, name, country
//! and coordinates. The list is kept on disk and refreshed weekly; an old list stays usable.
use serde::{
    de::{SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const FILE: &str = "radio-world.v1.json";
const REFRESH_AFTER: u64 = 7 * 24 * 60 * 60;
/// The whole directory is about 31 MB; anything far beyond that is not it.
const MAX_BYTES: usize = 96 * 1024 * 1024;
const MAX_STATIONS: usize = 60_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorldStations {
    /// Seconds since the epoch.
    pub fetched_at: u64,
    /// Directory UUIDs, most listened first. A station's track ID is `rb:` and its UUID.
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub countries: Vec<String>,
    /// Latitude and longitude of each station in thousandths of a degree.
    pub points: Vec<i32>,
}

#[derive(Deserialize)]
struct Row {
    stationuuid: String,
    name: String,
    url_resolved: Option<String>,
    url: Option<String>,
    countrycode: Option<String>,
    geo_lat: Option<Value>,
    geo_long: Option<Value>,
    clickcount: Option<u64>,
}

struct Kept {
    clicks: u64,
    id: String,
    name: String,
    country: String,
    lat: i32,
    lon: i32,
}

fn thousandths(value: Option<Value>, limit: f64) -> Option<i32> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse().ok()?,
        _ => return None,
    };
    (number.is_finite() && number.abs() <= limit).then(|| (number * 1000.0).round() as i32)
}

fn keep(row: Row) -> Option<Kept> {
    if !crate::radio::is_directory_station_id(&format!("rb:{}", row.stationuuid)) {
        return None;
    }
    let url = row
        .url_resolved
        .filter(|url| !url.trim().is_empty())
        .or(row.url)?;
    if !crate::radio::listable_stream(&url) {
        return None;
    }
    let lat = thousandths(row.geo_lat, 90.0)?;
    let lon = thousandths(row.geo_long, 180.0)?;
    let name: String = row.name.trim().chars().take(80).collect();
    Some(Kept {
        clicks: row.clickcount.unwrap_or(0),
        id: row.stationuuid,
        name: if name.is_empty() {
            "Unnamed station".into()
        } else {
            name
        },
        country: row
            .countrycode
            .filter(|code| code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()))
            .unwrap_or_default()
            .to_ascii_uppercase(),
        lat,
        lon,
    })
}

/// Read the directory's array one station at a time, so the whole reply is never in memory.
pub fn parse(reader: impl Read, fetched_at: u64) -> Result<WorldStations, String> {
    struct Rows;
    impl<'de> Visitor<'de> for Rows {
        type Value = Vec<Kept>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a list of stations")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut rows: A) -> Result<Vec<Kept>, A::Error> {
            let mut kept = Vec::new();
            let mut seen = std::collections::HashSet::new();
            while let Some(value) = rows.next_element::<Value>()? {
                let Some(row) = serde_json::from_value::<Row>(value).ok().and_then(keep) else {
                    continue;
                };
                if kept.len() < MAX_STATIONS && seen.insert(row.id.clone()) {
                    kept.push(row);
                }
            }
            Ok(kept)
        }
    }
    let mut json = serde_json::Deserializer::from_reader(std::io::BufReader::new(reader));
    let mut rows = json
        .deserialize_seq(Rows)
        .and_then(|rows| json.end().map(|()| rows))
        .map_err(|_| "Radio Browser returned an unreadable station list".to_string())?;
    if rows.is_empty() {
        return Err("Radio Browser listed no stations with a position".into());
    }
    rows.sort_by(|a, b| b.clicks.cmp(&a.clicks));
    let mut world = WorldStations {
        fetched_at,
        ..Default::default()
    };
    for row in rows {
        world.ids.push(row.id);
        world.names.push(row.name);
        world.countries.push(row.country);
        world.points.extend([row.lat, row.lon]);
    }
    Ok(world)
}

struct Chunks {
    from: mpsc::Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
}

impl Read for Chunks {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.chunk.len() {
            match self.from.recv() {
                Ok(chunk) => (self.chunk, self.at) = (chunk, 0),
                Err(_) => return Ok(0),
            }
        }
        let count = out.len().min(self.chunk.len() - self.at);
        out[..count].copy_from_slice(&self.chunk[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

async fn download() -> Result<WorldStations, String> {
    let mut last = "Radio Browser servers are unavailable".to_string();
    for server in crate::radio::RADIO_BROWSER_SERVERS {
        match download_from(server).await {
            Ok(world) => return Ok(world),
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn download_from(server: &str) -> Result<WorldStations, String> {
    let failed = |_| "Could not load the station list from Radio Browser".to_string();
    let mut response = crate::radio::radio_http_client(Duration::from_secs(60))?
        .get(format!("{server}/json/stations/search"))
        .query(&[("has_geo_info", "true"), ("hidebroken", "true")])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let (chunks, from) = mpsc::sync_channel::<Vec<u8>>(4);
    let parsing = tokio::task::spawn_blocking(move || {
        parse(
            Chunks {
                from,
                chunk: Vec::new(),
                at: 0,
            },
            now(),
        )
    });
    let mut received = 0usize;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        received += chunk.len();
        if received > MAX_BYTES {
            return Err("Radio service response was too large".into());
        }
        let chunks = chunks.clone();
        let chunk = chunk.to_vec();
        // The channel is short, so a slow parser holds the download back.
        if tokio::task::spawn_blocking(move || chunks.send(chunk))
            .await
            .map_or(true, |sent| sent.is_err())
        {
            break;
        }
    }
    drop(chunks);
    parsing
        .await
        .map_err(|_| "Could not read the station list".to_string())?
}

fn load(path: &Path) -> Option<WorldStations> {
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(std::io::BufReader::new(file)).ok()
}

fn save(path: &Path, world: &WorldStations) -> Result<(), String> {
    let partial = path.with_extension("part");
    let write = || -> std::io::Result<()> {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&partial)?);
        serde_json::to_writer(&mut file, world)?;
        std::io::Write::flush(&mut file)?;
        std::fs::rename(&partial, path)
    };
    write().map_err(|_| "Could not keep the station list".into())
}

/// The kept list, or a first download. A list older than a week is returned at once and replaced
/// behind it; when that fails it simply stays.
pub async fn stations(directory: PathBuf) -> Result<Arc<WorldStations>, String> {
    static ONE_DOWNLOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let path = directory.join(FILE);
    let read = path.clone();
    let kept = tokio::task::spawn_blocking(move || load(&read))
        .await
        .map_err(|_| "Could not read the station list".to_string())?;
    if let Some(world) = kept {
        if now().saturating_sub(world.fetched_at) >= REFRESH_AFTER {
            tokio::spawn(async move {
                if let Ok(_one) = ONE_DOWNLOAD.try_lock() {
                    if let Ok(fresh) = download().await {
                        let _ = tokio::task::spawn_blocking(move || save(&path, &fresh)).await;
                    }
                }
            });
        }
        return Ok(Arc::new(world));
    }
    let _one = ONE_DOWNLOAD.lock().await;
    let read = path.clone();
    // Someone else may have downloaded it while this call waited.
    if let Ok(Some(world)) = tokio::task::spawn_blocking(move || load(&read)).await {
        return Ok(Arc::new(world));
    }
    let world = Arc::new(download().await?);
    let written = world.clone();
    let _ = tokio::task::spawn_blocking(move || save(&path, &written)).await;
    Ok(world)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(uuid: &str, clicks: u64, lat: &str, url: &str) -> Value {
        serde_json::json!({
            "stationuuid": uuid, "name": format!("Station {clicks}"), "url_resolved": url,
            "countrycode": "fi", "geo_lat": lat.parse::<f64>().ok(), "geo_long": 24.93712,
            "clickcount": clicks, "tags": "not kept"
        })
    }

    #[test]
    fn only_positions_and_names_are_kept_most_listened_first() {
        let id = |n: u8| format!("96062{n:03}-0601-11e8-ae97-52543be04c81");
        let url = "https://radio.example.com/live";
        let list = Value::Array(vec![
            row(&id(1), 5, "60.16952", url),
            row(&id(2), 9, "-33.5", url),
            row(&id(3), 7, "none", url),
            row(&id(4), 8, "10", "http://127.0.0.1/live"),
            row("not-a-uuid", 99, "10", url),
            row(&id(2), 1, "10", url),
        ])
        .to_string();
        let world = parse(list.as_bytes(), 7).unwrap();
        assert_eq!(world.ids, [id(2), id(1)]);
        assert_eq!(world.names, ["Station 9", "Station 5"]);
        assert_eq!(world.countries, ["FI", "FI"]);
        assert_eq!(world.points, [-33500, 24937, 60170, 24937]);
        assert!(parse(&b"[{\"stationuuid\":"[..], 0).is_err());
    }

    #[tokio::test]
    async fn a_kept_list_is_served_without_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let world = WorldStations {
            fetched_at: now(),
            ids: vec!["a".into()],
            names: vec!["A".into()],
            countries: vec![String::new()],
            points: vec![1, 2],
        };
        save(&dir.path().join(FILE), &world).unwrap();
        assert_eq!(*stations(dir.path().into()).await.unwrap(), world);
    }
}
