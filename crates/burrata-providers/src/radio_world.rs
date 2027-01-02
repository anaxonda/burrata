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

const FILE: &str = "radio-world.v2.json";
const REFRESH_AFTER: u64 = 7 * 24 * 60 * 60;
/// The whole directory is about 31 MB; anything far beyond that is not it.
const MAX_BYTES: usize = 96 * 1024 * 1024;
const MAX_STATIONS: usize = 60_000;
const MAX_NAME_CHARS: usize = 80;
/// A kept list of `MAX_STATIONS` stays well inside this; a larger file is not one of ours.
const MAX_FILE_BYTES: u64 = 24 * 1024 * 1024;

/// One string per column, so that a page holds a few strings and not an object per station. Every
/// column is in the same order, most votes first.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorldStations {
    /// Seconds since the epoch.
    pub fetched_at: u64,
    /// Directory UUIDs, 36 characters each. A station's track ID is `rb:` and its UUID.
    pub ids: String,
    /// One name to a line. Strangers wrote them: they are text and nothing else.
    pub names: String,
    /// Two letters each, two spaces where the country is not known.
    pub countries: String,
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
    votes: Option<i64>,
}

struct Kept {
    votes: i64,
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
    // One name to a line: nothing in it may start another.
    let name: String = row
        .name
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    Some(Kept {
        votes: row.votes.unwrap_or(0),
        id: row.stationuuid,
        name: if name.is_empty() {
            "Unnamed station".into()
        } else {
            name
        },
        country: row
            .countrycode
            .filter(|code| code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()))
            .map_or_else(|| "  ".into(), |code| code.to_ascii_uppercase()),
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
    rows.sort_by(|a, b| b.votes.cmp(&a.votes));
    let mut world = WorldStations {
        fetched_at,
        ..Default::default()
    };
    for (at, row) in rows.into_iter().enumerate() {
        world.ids.push_str(&row.id);
        if at > 0 {
            world.names.push('\n');
        }
        world.names.push_str(&row.name);
        world.countries.push_str(&row.country);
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

#[derive(Deserialize)]
struct Server {
    name: String,
}

/// The directory asks clients to take its current server list and choose among it at random.
/// Only names under its own domain are used; the known ones follow if the list cannot be had.
fn server_order(listed: &[Server], mut random: u128) -> Vec<String> {
    let mut found: Vec<String> = listed
        .iter()
        .filter_map(|server| {
            let host = server.name.strip_suffix(".api.radio-browser.info")?;
            (!host.is_empty()
                && host.len() <= 16
                && host.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| format!("https://{}", server.name))
        })
        .take(8)
        .collect();
    found.sort();
    found.dedup();
    let mut order = Vec::with_capacity(found.len());
    while !found.is_empty() {
        let at = (random % found.len() as u128) as usize;
        random /= found.len() as u128;
        order.push(found.remove(at));
    }
    for server in crate::radio::RADIO_BROWSER_SERVERS {
        if !order.iter().any(|known| known == server) {
            order.push((*server).to_string());
        }
    }
    order
}

async fn listed_servers() -> Option<Vec<Server>> {
    let response = crate::radio::radio_http_client(Duration::from_secs(5))
        .ok()?
        .get("https://all.api.radio-browser.info/json/servers")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    if response
        .content_length()
        .is_some_and(|size| size > 64 * 1024)
    {
        return None;
    }
    response.json().await.ok()
}

async fn download() -> Result<WorldStations, String> {
    let mut last = "Radio Browser servers are unavailable".to_string();
    let listed = listed_servers().await.unwrap_or_default();
    // Two tries are enough for a list this large.
    for server in server_order(&listed, uuid::Uuid::new_v4().as_u128())
        .iter()
        .take(2)
    {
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
        // About a fifth of the size on the wire. Asked for here alone, so no other request changes.
        .header(reqwest::header::ACCEPT_ENCODING, "gzip")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let packed = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_some_and(|encoding| encoding == "gzip");
    let (chunks, from) = mpsc::sync_channel::<Vec<u8>>(4);
    let parsing = tokio::task::spawn_blocking(move || {
        let chunks = Chunks {
            from,
            chunk: Vec::new(),
            at: 0,
        };
        parse(unpacked(chunks, packed), now())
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

/// The reply as text, still within the download limit after unpacking.
fn unpacked(reply: impl Read + 'static, packed: bool) -> Box<dyn Read> {
    if packed {
        Box::new(flate2::read::MultiGzDecoder::new(reply).take(MAX_BYTES as u64))
    } else {
        Box::new(reply)
    }
}

/// The kept list, when it is whole: every column must speak of the same stations.
fn load(path: &Path) -> Option<WorldStations> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let world: WorldStations = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
    let count = world.points.len() / 2;
    (count > 0
        && count <= MAX_STATIONS
        && world.points.len() == 2 * count
        && world.ids.is_ascii()
        && world.ids.len() == 36 * count
        && world.countries.len() == 2 * count
        && world.names.split('\n').count() == count)
        .then_some(world)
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

fn due(world: &WorldStations) -> bool {
    now().saturating_sub(world.fetched_at) >= REFRESH_AFTER
}

/// Android's own metered-network check; other devices count as unmetered.
fn unmetered() -> bool {
    #[cfg(target_os = "android")]
    return burrata_core::audio_quality::UNMETERED_NOW
        .get()
        .is_none_or(|check| check());
    #[cfg(not(target_os = "android"))]
    true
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
        // On mobile data the old list stays; it is replaced on a later visit over Wi-Fi.
        if due(&world) && unmetered() {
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
            "votes": clicks, "tags": "not kept"
        })
    }

    #[test]
    fn only_positions_and_names_are_kept_most_voted_first() {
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
        assert_eq!(world.ids, format!("{}{}", id(2), id(1)));
        assert_eq!(world.names, "Station 9\nStation 5");
        assert_eq!(world.countries, "FIFI");
        assert_eq!(world.points, [-33500, 24937, 60170, 24937]);
        assert!(parse(&b"[{\"stationuuid\":"[..], 0).is_err());
    }

    #[tokio::test]
    async fn a_kept_list_is_served_without_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let world = WorldStations {
            fetched_at: now(),
            ids: "960e57c5-0601-11e8-ae97-52543be04c81".into(),
            names: "A".into(),
            countries: "  ".into(),
            points: vec![1, 2],
        };
        save(&dir.path().join(FILE), &world).unwrap();
        assert_eq!(*stations(dir.path().into()).await.unwrap(), world);
    }

    #[test]
    fn a_name_cannot_add_a_line_and_is_cut_short() {
        let mut list = row(
            "96062001-0601-11e8-ae97-52543be04c81",
            1,
            "60",
            "https://radio.example.com/live",
        );
        list["name"] = format!("  <b>one</b>\r\ntwo\u{2028}{}", "x".repeat(200)).into();
        list["countrycode"] = "f1".into();
        let world = parse(Value::Array(vec![list]).to_string().as_bytes(), 0).unwrap();
        assert!(!world.names.contains('\n'));
        assert!(world.names.starts_with("<b>one</b> two "));
        assert_eq!(world.names.chars().count(), MAX_NAME_CHARS);
        assert_eq!(world.countries, "  ");
    }

    #[test]
    fn a_damaged_or_oversized_kept_list_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut world = WorldStations {
            fetched_at: 1,
            ids: "960e57c5-0601-11e8-ae97-52543be04c81".into(),
            names: "A".into(),
            countries: "FI".into(),
            points: vec![1, 2],
        };
        save(&path, &world).unwrap();
        assert_eq!(load(&path), Some(world.clone()));
        world.names = "A\nB".into();
        save(&path, &world).unwrap();
        assert_eq!(load(&path), None);
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert_eq!(load(&path), None);
    }

    #[test]
    fn a_list_is_due_for_replacement_after_a_week() {
        let mut world = WorldStations {
            // Older than a week; the replacement runs behind and its outcome does not matter.
            fetched_at: 1,
            ids: "960e57c5-0601-11e8-ae97-52543be04c81".into(),
            names: "A".into(),
            countries: "FI".into(),
            points: vec![1, 2],
        };
        assert!(due(&world));
        world.fetched_at = now();
        assert!(!due(&world));
    }

    #[test]
    fn a_packed_reply_is_unpacked() {
        let list = Value::Array(vec![row(
            "96062001-0601-11e8-ae97-52543be04c81",
            1,
            "60",
            "https://radio.example.com/live",
        )])
        .to_string();
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut packed, list.as_bytes()).unwrap();
        let packed = std::io::Cursor::new(packed.finish().unwrap());
        assert_eq!(parse(unpacked(packed, true), 0).unwrap().names, "Station 1");
    }

    #[test]
    fn only_the_directorys_own_servers_are_used() {
        let listed: Vec<Server> = [
            "fi1.api.radio-browser.info",
            "evil.example.com",
            "x.evil.com/.api.radio-browser.info",
            "de2.api.radio-browser.info",
        ]
        .into_iter()
        .map(|name| Server { name: name.into() })
        .collect();
        let order = server_order(&listed, 1);
        assert_eq!(
            &order[..2],
            [
                "https://fi1.api.radio-browser.info",
                "https://de2.api.radio-browser.info"
            ]
        );
        assert!(order
            .iter()
            .all(|url| url.ends_with(".api.radio-browser.info")));
        assert_eq!(server_order(&[], 7), crate::radio::RADIO_BROWSER_SERVERS);
    }
}
