//! Display-only artist for YouTube rows without one (queue, Now Playing,
//! search results). The caption is split both ways ("Artist - Title" and
//! "Title - Artist"); a quick catalog lookup (the same MusicBrainz / YouTube
//! Music search item 54 uses) picks the reading that is a real recording, the
//! uploader's channel breaks ties, and otherwise the artist stays unknown.
//! Nothing is written to saved rows: callers overlay the result on their copy
//! and mark `provenance.artistSource = "title"`.
use crate::models::Track;
use crate::storage::Store;
use crate::youtube_enrichment::{self, Match, Strength, Subject};
use burrata_core::youtube_display_artist::{self as display, Basis, DisplayParse};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Catalogs asked for each reading (Spotify needs a connection; skipped).
const SOURCES: [&str; 2] = ["musicbrainz", "youtube-music"];
/// Minimum spacing between two lookups.
const LOOKUP_SPACING: Duration = Duration::from_secs(2);
/// How often the queue is checked for rows that still need a lookup.
const POLL: Duration = Duration::from_secs(3);
/// A lookup that found nothing is not repeated for this long.
const NEGATIVE_TTL: Duration = Duration::from_secs(3600);
const CACHE_LIMIT: usize = 1000;
/// The playing row and this many upcoming rows are resolved.
pub const AHEAD: usize = 4;

/// The part of a queue row the lookup needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolution {
    pub artist: String,
    pub title: String,
    /// Filled only from a confident catalog match.
    pub album: Option<String>,
    pub artwork_url: Option<String>,
    /// "catalog" or "channel".
    pub basis: &'static str,
}

/// Whether the row is a plain YouTube video that could use a display artist.
pub fn wants_display_artist(track: &Track) -> bool {
    track.provider == "youtube"
        && track.playback_range.is_none()
        && track.id == format!("youtube:{}", track.provider_id)
        && track.artist.trim().is_empty()
        && track.provenance["manualFields"]["artist"] != true
        && track.provenance["displayDerived"].is_null()
}

pub fn target_of(track: &Track) -> Target {
    let subject = Subject::from_track(track);
    Target {
        id: track.id.clone(),
        title: track.title.clone(),
        channel: subject.channel,
        duration_seconds: subject.duration_seconds,
    }
}

/// A match is confident when the catalog agreed on title, artist and runtime.
fn confident(found: &Match) -> bool {
    found.strength == Strength::Strong
        || ["title", "artist", "runtime"]
            .iter()
            .all(|needed| found.evidence.iter().any(|e| e == needed))
}

/// Resolve one row. `search(source, query)` is the catalog search.
pub async fn resolve_with<F, Fut>(target: &Target, search: F) -> Option<Resolution>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<(Vec<Track>, bool)>>,
{
    let parse: DisplayParse = display::parse_display(&target.title, &target.channel);
    let mut matches: Vec<Option<Match>> = Vec::new();
    for reading in &parse.readings {
        let subject = Subject {
            track_id: target.id.clone(),
            title: format!("{} - {}", reading.artist, reading.title),
            channel: target.channel.clone(),
            duration_seconds: target.duration_seconds,
            ..Subject::default()
        };
        let search = &search;
        let found = youtube_enrichment::find_match_in(&subject, &SOURCES, |source, query| {
            search(source, query)
        })
        .await
        .unwrap_or(None);
        matches.push(found.filter(confident));
    }
    let flags: Vec<bool> = matches.iter().map(Option::is_some).collect();
    let decision = display::decide(&parse, &flags)?;
    let hit = match decision.basis {
        Basis::Catalog => flags
            .iter()
            .position(|f| *f)
            .and_then(|i| matches[i].as_ref()),
        Basis::Channel => None,
    };
    Some(Resolution {
        artist: hit
            .map(|m| m.artist.clone())
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(decision.artist),
        title: decision.title,
        album: hit.and_then(|m| m.album.clone()),
        artwork_url: hit.and_then(|m| m.artwork_url.clone()),
        basis: if hit.is_some() { "catalog" } else { "channel" },
    })
}

/// Overlay a resolution on a row that still has no artist. Fills album and
/// artwork only when empty and not manual. Returns whether anything changed.
pub fn apply_resolution(track: &mut Track, resolution: &Resolution) -> bool {
    if !wants_display_artist(track) {
        return false;
    }
    if !track.provenance.is_object() {
        track.provenance = json!({});
    }
    let original_title = track.title.clone();
    track.artist = resolution.artist.clone();
    // A manually edited title is the user's; only the artist is overlaid.
    if track.provenance["manualFields"]["title"] != true {
        track.title = resolution.title.clone();
    }
    track.provenance["artistSource"] = json!(display::ARTIST_SOURCE);
    track.provenance["displayDerived"] = json!({
        "basis": resolution.basis,
        "originalTitle": original_title,
    });
    let manual = |name: &str| track.provenance["manualFields"][name] == true;
    let (album_ok, art_ok) = (!manual("album"), !manual("artworkUrl"));
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    if album_ok && blank(&track.album) {
        track.album = resolution.album.clone();
    }
    if art_ok && blank(&track.artwork_url) {
        track.artwork_url = resolution.artwork_url.clone();
    }
    true
}

/// Provider-cache namespace; the key is the video id.
const NAMESPACE: &str = "youtubeDisplayArtist.v2";
/// Bump when the parsing or matching rules change; part of the cache key.
const RESOLVER_VERSION: u32 = 2;
/// A found artist is kept for 180 days; a miss is retried after an hour.
const FOUND_TTL_SECONDS: u64 = 180 * 24 * 3600;

enum Cached {
    Found(Resolution),
    Nothing(Instant),
}

static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    CACHE.get_or_init(Default::default)
}

/// Cache identity: the video id plus a stable hash of everything the lookup
/// depends on (normalized caption, channel, rounded runtime, resolver
/// version). The same id with different metadata is a different entry.
pub fn cache_key(target: &Target) -> String {
    let id = target.id.strip_prefix("youtube:").unwrap_or(&target.id);
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let input = format!(
        "v{RESOLVER_VERSION}\u{1}{}\u{1}{}\u{1}{}",
        norm(&target.title),
        norm(&target.channel),
        target.duration_seconds.map_or(-1, |d| d.round() as i64)
    );
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{id}.{hash:016x}")
}

impl Resolution {
    fn to_value(&self) -> Value {
        json!({"found":true,"artist":self.artist,"title":self.title,"album":self.album,
            "artworkUrl":self.artwork_url,"basis":self.basis})
    }
    fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        Some(Self {
            artist: text("artist").filter(|a| !a.trim().is_empty())?,
            title: text("title").filter(|t| !t.trim().is_empty())?,
            album: text("album"),
            artwork_url: text("artworkUrl").filter(|u| u.starts_with("https://")),
            basis: if value["basis"] == "catalog" {
                "catalog"
            } else {
                "channel"
            },
        })
    }
    /// The tool/API form of a resolution.
    pub fn to_api(&self) -> Value {
        let mut value = self.to_value();
        value["resolved"] = json!(true);
        value
    }
}

/// The remembered outcome: `Some(Some(_))` found, `Some(None)` recently
/// looked up without result, `None` unknown. Memory first, then the store.
fn cached(store: &Store, target: &Target) -> Option<Option<Resolution>> {
    let id = cache_key(target);
    let id = id.as_str();
    {
        let map = cache().lock().unwrap_or_else(|e| e.into_inner());
        match map.get(id) {
            Some(Cached::Found(r)) => return Some(Some(r.clone())),
            Some(Cached::Nothing(at)) if at.elapsed() < NEGATIVE_TTL => return Some(None),
            _ => {}
        }
    }
    let stored = store.get_provider_cache(NAMESPACE, id).ok()??;
    if stored["found"] == true {
        let resolution = Resolution::from_value(&stored)?;
        remember_memory(id, Some(resolution.clone()));
        Some(Some(resolution))
    } else {
        // The entry expires when the retry is due.
        remember_memory(id, None);
        Some(None)
    }
}

fn remember_memory(id: &str, outcome: Option<Resolution>) {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= CACHE_LIMIT {
        map.clear();
    }
    map.insert(
        id.to_owned(),
        outcome.map_or_else(|| Cached::Nothing(Instant::now()), Cached::Found),
    );
}

fn remember(store: &Store, target: &Target, outcome: Option<Resolution>) {
    let id = cache_key(target);
    let id = id.as_str();
    let (payload, ttl) = match &outcome {
        Some(resolution) => (resolution.to_value(), FOUND_TTL_SECONDS),
        None => (json!({"found":false}), NEGATIVE_TTL.as_secs()),
    };
    let _ = store.set_provider_cache(NAMESPACE, id, &payload, ttl);
    remember_memory(id, outcome);
}

/// Upstream catalog searches one resolution may issue.
const MAX_QUERIES: usize = 6;
/// Lookups waiting for the shared budget; more are declined (retry later).
const MAX_WAITING: usize = 8;

static BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
type InFlight = HashMap<String, Arc<tokio::sync::Mutex<()>>>;
static IN_FLIGHT: OnceLock<Mutex<InFlight>> = OnceLock::new();

struct Waiting;
impl Drop for Waiting {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct LookupGate {
    key: String,
    gate: Option<Arc<tokio::sync::Mutex<()>>>,
}
impl Drop for LookupGate {
    fn drop(&mut self) {
        let mut map = IN_FLIGHT
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The registry and this guard are the only remaining owners.
        drop(self.gate.take());
        if map
            .get(&self.key)
            .is_some_and(|gate| Arc::strong_count(gate) == 1)
        {
            map.remove(&self.key);
        }
    }
}

/// Cached or freshly looked-up resolution for one row (persisted either way).
/// Shared by the background driver and the tool: identical lookups coalesce,
/// uncached lookups run one at a time, each limited to `MAX_QUERIES` searches,
/// and callers beyond `MAX_WAITING` get no result without querying.
pub async fn resolve_cached(
    store: &Arc<Store>,
    discovery: &crate::discovery::DiscoveryService,
    target: &Target,
) -> Option<Resolution> {
    resolve_cached_with(store, target, |source, query| {
        youtube_enrichment::discovery_search_once(discovery, source, query)
    })
    .await
}

async fn resolve_cached_with<F, Fut>(
    store: &Arc<Store>,
    target: &Target,
    search: F,
) -> Option<Resolution>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<(Vec<Track>, bool)>>,
{
    let lookup = |store: Arc<Store>, target: Target| async move {
        tokio::task::spawn_blocking(move || cached(&store, &target))
            .await
            .ok()
            .flatten()
    };
    if let Some(hit) = lookup(store.clone(), target.clone()).await {
        return hit;
    }
    let key = cache_key(target);
    let gate = IN_FLIGHT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.clone())
        .or_default()
        .clone();
    let guard = LookupGate {
        key,
        gate: Some(gate),
    };
    let _same_lookup = guard.gate.as_ref().unwrap().lock().await;
    // A concurrent identical lookup may have just finished.
    if let Some(hit) = lookup(store.clone(), target.clone()).await {
        return hit;
    }
    use std::sync::atomic::Ordering::SeqCst;
    let previous = WAITING.fetch_add(1, SeqCst);
    let waiting = Waiting;
    if previous >= MAX_WAITING {
        return None;
    }
    let permit = BUDGET.acquire().await;
    drop(waiting);
    let _permit = permit.ok()?;
    let used = std::sync::atomic::AtomicUsize::new(0);
    let incomplete = std::sync::atomic::AtomicBool::new(false);
    let outcome = resolve_with(target, |source, query| {
        let (used, incomplete, search) = (&used, &incomplete, &search);
        async move {
            for attempt in 0..2 {
                if used.fetch_add(1, SeqCst) >= MAX_QUERIES {
                    break;
                }
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                if let Some(page) = search(source, query.clone()).await {
                    return Some(page);
                }
            }
            incomplete.store(true, SeqCst);
            None
        }
    })
    .await;
    if incomplete.load(SeqCst) {
        return None;
    }
    let (s, t, saved) = (store.clone(), target.clone(), outcome.clone());
    let _ = tokio::task::spawn_blocking(move || remember(&s, &t, saved)).await;
    outcome
}

/// Start the lazy driver. `targets()` lists the rows that want a display
/// artist (current first, then the next few); `apply(target, resolution)`
/// overlays a result on the owner's queue and returns whether it changed.
/// Results and misses persist in the provider cache, so a restart or a queue
/// rebuilt from stored manifests regains the overlay without a lookup.
pub fn start(
    store: Arc<Store>,
    discovery: Arc<crate::discovery::DiscoveryService>,
    targets: Arc<dyn Fn() -> Vec<Target> + Send + Sync>,
    apply: Arc<dyn Fn(&Target, &Resolution) -> bool + Send + Sync>,
) {
    burrata_core::rt::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            tokio::time::sleep(POLL).await;
            let mut looked_up = false;
            for target in targets() {
                let (s, t) = (store.clone(), target.clone());
                let known = tokio::task::spawn_blocking(move || cached(&s, &t))
                    .await
                    .ok()
                    .flatten();
                match known {
                    Some(Some(resolution)) => {
                        apply(&target, &resolution);
                    }
                    Some(None) => {}
                    None => {
                        while crate::search_result_preparation::foreground_loading() {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                        if let Some(resolution) = resolve_cached(&store, &discovery, &target).await
                        {
                            apply(&target, &resolution);
                        }
                        looked_up = true;
                        break;
                    }
                }
            }
            if looked_up {
                tokio::time::sleep(LOOKUP_SPACING).await;
            }
        }
    });
}

#[allow(dead_code)]
fn _assert_value(_: Value) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_track(artist: &str, title: &str, secs: f64) -> Track {
        Track {
            id: "musicbrainz:rec1".into(),
            provider: "musicbrainz".into(),
            provider_id: "rec1".into(),
            source_url: "https://example.com/rec1".into(),
            artist: artist.into(),
            title: title.into(),
            album: Some("Navidad con la Sonora".into()),
            duration_seconds: Some(secs),
            release_date: Some("1958".into()),
            artwork_url: Some("https://img.example.com/a.jpg".into()),
            provenance: json!({"catalog":{"ambiguousRelease":false}}),
            ..Track::default()
        }
    }

    pub(super) fn target(title: &str, channel: &str, secs: Option<f64>) -> Target {
        Target {
            id: "youtube:WvRfnd6_bzw".into(),
            title: title.into(),
            channel: channel.into(),
            duration_seconds: secs,
        }
    }

    async fn run(t: &Target, catalog: Vec<Track>) -> Option<Resolution> {
        resolve_with(t, |_source, _query| {
            let catalog = catalog.clone();
            async move { Some((catalog, true)) }
        })
        .await
    }

    #[tokio::test]
    async fn catalog_picks_the_swapped_reading() {
        let t = target(
            "Llegaron las Navidades - La Sonora Matancera (Audio) | Discos Fuentes",
            "Discos Fuentes",
            Some(181.0),
        );
        let r = run(
            &t,
            vec![catalog_track(
                "La Sonora Matancera",
                "Llegaron las Navidades",
                180.0,
            )],
        )
        .await
        .unwrap();
        assert_eq!(r.artist, "La Sonora Matancera");
        assert_eq!(r.title, "Llegaron las Navidades");
        assert_eq!(r.basis, "catalog");
        assert_eq!(r.album.as_deref(), Some("Navidad con la Sonora"));
        assert!(r.artwork_url.is_some());
    }

    #[tokio::test]
    async fn catalog_picks_the_written_reading() {
        let t = target(
            "La Sonora Matancera - Llegaron las Navidades (Official Audio)",
            "Someone",
            Some(180.0),
        );
        let r = run(
            &t,
            vec![catalog_track(
                "La Sonora Matancera",
                "Llegaron las Navidades",
                180.0,
            )],
        )
        .await
        .unwrap();
        assert_eq!(
            (r.artist.as_str(), r.basis),
            ("La Sonora Matancera", "catalog")
        );
    }

    #[tokio::test]
    async fn no_match_and_label_channel_stays_unknown() {
        let t = target(
            "Llegaron las Navidades - La Sonora Matancera",
            "Discos Fuentes",
            Some(180.0),
        );
        assert_eq!(run(&t, vec![]).await, None);
        // Wrong runtime is not a match either.
        let far = catalog_track("La Sonora Matancera", "Llegaron las Navidades", 240.0);
        assert_eq!(run(&t, vec![far]).await, None);
        // No runtime on the row: never confident.
        let t = target(
            "Llegaron las Navidades - La Sonora Matancera",
            "Discos Fuentes",
            None,
        );
        let hit = catalog_track("La Sonora Matancera", "Llegaron las Navidades", 180.0);
        assert_eq!(run(&t, vec![hit]).await, None);
    }

    #[tokio::test]
    async fn no_match_falls_back_to_the_channel_name() {
        let t = target(
            "Llegaron las Navidades - La Sonora Matancera",
            "La Sonora Matancera",
            Some(180.0),
        );
        let r = run(&t, vec![]).await.unwrap();
        assert_eq!(
            (r.artist.as_str(), r.basis),
            ("La Sonora Matancera", "channel")
        );
        assert_eq!(r.album, None);
    }

    #[test]
    fn persisted_form_round_trips_and_rejects_empty_or_insecure_fields() {
        let r = Resolution {
            artist: "A".into(),
            title: "B".into(),
            album: Some("C".into()),
            artwork_url: Some("https://img.example.com/x.jpg".into()),
            basis: "catalog",
        };
        assert_eq!(Resolution::from_value(&r.to_value()), Some(r.clone()));
        assert_eq!(r.to_api()["resolved"], true);
        let mut v = r.to_value();
        v["artworkUrl"] = json!("http://img.example.com/x.jpg");
        assert_eq!(Resolution::from_value(&v).unwrap().artwork_url, None);
        v["artist"] = json!(" ");
        assert_eq!(Resolution::from_value(&v), None);
        assert_eq!(Resolution::from_value(&json!({"found":false})), None);
    }

    #[test]
    fn apply_marks_the_source_and_keeps_the_original() {
        let mut track = Track {
            id: "youtube:abc".into(),
            provider: "youtube".into(),
            provider_id: "abc".into(),
            title: "A - B (Audio)".into(),
            provenance: json!({"artistSource":"unknown"}),
            ..Track::default()
        };
        let r = Resolution {
            artist: "A".into(),
            title: "B".into(),
            album: Some("Alb".into()),
            artwork_url: None,
            basis: "catalog",
        };
        assert!(apply_resolution(&mut track, &r));
        assert_eq!(track.artist, "A");
        assert_eq!(track.provenance["artistSource"], "title");
        assert_eq!(
            track.provenance["displayDerived"]["originalTitle"],
            "A - B (Audio)"
        );
        assert_eq!(track.album.as_deref(), Some("Alb"));
        assert!(!apply_resolution(&mut track, &r));
        let mut manual = Track {
            provenance: json!({"manualFields":{"artist":true}}),
            ..track.clone()
        };
        manual.artist.clear();
        manual.provenance["displayDerived"] = Value::Null;
        assert!(!apply_resolution(&mut manual, &r));
    }

    #[test]
    fn manual_title_survives_the_overlay() {
        let mut track = Track {
            id: "youtube:abc".into(),
            provider: "youtube".into(),
            provider_id: "abc".into(),
            title: "My own title".into(),
            provenance: json!({"manualFields":{"title":true}}),
            ..Track::default()
        };
        let r = Resolution {
            artist: "A".into(),
            title: "B".into(),
            album: None,
            artwork_url: None,
            basis: "channel",
        };
        assert!(apply_resolution(&mut track, &r));
        assert_eq!(track.title, "My own title");
        assert_eq!(track.artist, "A");
    }

    #[test]
    fn cache_key_depends_on_input_identity() {
        let a = target("A - B", "Chan", Some(180.0));
        let same = target("  a -  b ", "chan", Some(180.2));
        assert_eq!(cache_key(&a), cache_key(&same));
        assert_ne!(
            cache_key(&a),
            cache_key(&target("B - A", "Chan", Some(180.0)))
        );
        assert_ne!(
            cache_key(&a),
            cache_key(&target("A - B", "Other", Some(180.0)))
        );
        assert_ne!(
            cache_key(&a),
            cache_key(&target("A - B", "Chan", Some(240.0)))
        );
        assert!(cache_key(&a).starts_with("WvRfnd6_bzw."));
    }

    pub(super) fn temp_store() -> (tempfile::TempDir, Arc<Store>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.db"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        (dir, Arc::new(store))
    }

    #[tokio::test]
    async fn same_id_with_different_metadata_is_not_served_from_cache() {
        let _serial = TEST_BUDGET.lock().await;
        let (_dir, store) = temp_store();
        let first = target("Foo Bar - Song One", "Foo Bar", Some(181.0));
        let other = target("Baz Qux - Song Two", "Baz Qux", Some(200.0));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let search = |_s: &'static str, _q: String| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Some((Vec::<Track>::new(), true)) }
        };
        let a = resolve_cached_with(&store, &first, search).await.unwrap();
        let b = resolve_cached_with(&store, &other, search).await.unwrap();
        assert_ne!(a.artist, b.artist);
    }

    #[tokio::test]
    async fn concurrent_identical_lookups_coalesce_and_are_query_limited() {
        let _serial = TEST_BUDGET.lock().await;
        let (_dir, store) = temp_store();
        let t = target("Coalesce - Artist Q", "Chan Q", Some(150.0));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let search = |_s: &'static str, _q: String| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_millis(30)).await;
                Some((Vec::<Track>::new(), true))
            }
        };
        let (a, b, c) = tokio::join!(
            resolve_cached_with(&store, &t, search),
            resolve_cached_with(&store, &t, search),
            resolve_cached_with(&store, &t, search)
        );
        assert_eq!(a, b);
        assert_eq!(b, c);
        let used = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert!(used > 0 && used <= MAX_QUERIES, "searches: {used}");
        // One lookup's worth only: the others hit the cache.
        let single = used;
        let again = resolve_cached_with(&store, &t, search).await;
        assert_eq!(again, a);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), single);
    }
}

#[cfg(test)]
static TEST_BUDGET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[cfg(test)]
mod regressions {
    use super::tests::{target, temp_store};
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    #[tokio::test]
    async fn rr6_cancel_waiter() {
        let _serial = TEST_BUDGET.lock().await;
        let (_dir, store) = temp_store();
        let t = target("Waiter - Cancel", "Waiter", Some(127.0));
        let permit = BUDGET.acquire().await.unwrap();
        let search = |_, _| async { Some((vec![], true)) };
        let future = resolve_cached_with(&store, &t, search);
        {
            let mut lookup = Box::pin(future);
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    tokio::select! {
                        _=&mut lookup=>panic!("unexpected completion"),
                        _=tokio::task::yield_now()=>{}
                    }
                    if WAITING.load(SeqCst) > 0
                        && IN_FLIGHT
                            .get()
                            .is_some_and(|m| m.lock().unwrap().contains_key(&cache_key(&t)))
                    {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        assert!(!IN_FLIGHT
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .contains_key(&cache_key(&t)));
        assert_eq!(WAITING.load(SeqCst), 0);
        drop(permit);
        assert!(resolve_cached_with(&store, &t, search).await.is_some());
    }
    #[tokio::test]
    async fn rr6_failed_attempts_are_retried_within_budget_and_uncached() {
        let _serial = TEST_BUDGET.lock().await;
        let (_dir, store) = temp_store();
        let t = target("Retry Band - Lost Song", "Retry Band", Some(125.0));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let result = resolve_cached_with(&store, &t, |_, _| {
            calls.fetch_add(1, SeqCst);
            async { None }
        })
        .await;
        assert!(result.is_none());
        assert!(cached(&store, &t).is_none());
        assert_eq!(calls.load(SeqCst), MAX_QUERIES);
    }
}
