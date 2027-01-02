//! Throttled enrichment of tracks in the user's own sidebar playlists.
//!
//! Imported and legacy rows often lack a duration, ISRC, album or structured
//! artist credits, which playback matching then has to do without. This job
//! looks up each such track once in public catalogs (the existing catalog
//! identity preparation, Deezer search and MusicBrainz search) and fills only
//! empty fields from an EXACT match: same title, same artist and, when the
//! saved row has one, the same runtime. Ambiguous results are skipped, manual
//! edits and existing values are never replaced, and every write records its
//! source and confidence in `provenance.playlistEnrichment`.
//!
//! Scope: playlists the user created in the sidebar. Playlists bound to an
//! online account (remote playlist bindings) and playlists created by imports
//! are excluded. The job is pausable through the restore work policy
//! (`AutomaticWorkKind::PlaylistEnrichment`) and has its own on/off setting.
use crate::{
    acquisition::AcquisitionManager,
    models::Track,
    restore_work_policy::{AutomaticWorkKind, AutomaticWorkProgress},
    storage::Store,
};
pub(crate) use burrata_core::playlist_enrichment::EnrichmentFields;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(crate) const PREFERENCE_KEY: &str = "playlistEnrichment.v1";
const OUTCOME_CACHE: &str = "library.playlist-enrichment.v1";
const DONE_TTL_SECONDS: u64 = 365 * 86_400;
const SKIPPED_TTL_SECONDS: u64 = 30 * 86_400;
const STARTUP_DELAY: Duration = Duration::from_secs(90);
/// At most one track every few seconds: each track costs 1–4 public requests.
const PER_TRACK_SPACING: Duration = Duration::from_secs(4);
const RESCAN_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const LOOKUP_BUDGET: Duration = Duration::from_secs(12);
const MAX_CANDIDATES: usize = 10;

/// What a saved track is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    pub(crate) duration: bool,
    pub(crate) isrc: bool,
    pub(crate) album: bool,
    pub(crate) credits: bool,
}

impl Needs {
    fn any_primary(&self) -> bool {
        self.duration || self.isrc || self.credits
    }
}

fn manual(track: &Track, field: &str) -> bool {
    track.provenance["manualFields"][field] == true
}

/// The enrichment a track still needs, or `None` when it is out of scope or
/// already complete. Album alone never starts a lookup.
pub(crate) fn needs(track: &Track) -> Option<Needs> {
    if track.title.trim().is_empty()
        || track.artist.trim().is_empty()
        || crate::recording_identity::placeholder_title(&track.title)
        || track.playback_range.is_some()
        || matches!(track.provider.as_str(), "radio" | "subsonic" | "jellyfin")
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    {
        return None;
    }
    let credits_present = crate::recording_identity::declared_credit_names(track).is_some()
        || track.provenance["artistCredits"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        || track.provenance["catalog"]["artists"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty());
    let needs = Needs {
        duration: track.duration_seconds.is_none()
            && track.local_path.is_none()
            && !manual(track, "durationSeconds"),
        isrc: track
            .isrc
            .as_deref()
            .is_none_or(|isrc| isrc.trim().is_empty())
            && !manual(track, "isrc"),
        album: track
            .album
            .as_deref()
            .is_none_or(|album| album.trim().is_empty())
            && !manual(track, "album"),
        credits: !credits_present && !manual(track, "artist") && !manual(track, "artistCredits"),
    };
    needs.any_primary().then_some(needs)
}

/// One catalog recording returned by a lookup.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CatalogCandidate {
    pub(crate) id: String,
    pub(crate) title: String,
    /// Complete credited artist text as the catalog renders it.
    pub(crate) artist: String,
    /// Ordered performer credits with join phrases, when known.
    pub(crate) credits: Vec<(String, Option<String>)>,
    pub(crate) duration_seconds: Option<f64>,
    pub(crate) isrc: Option<String>,
    pub(crate) album: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Found {
    pub(crate) source: &'static str,
    pub(crate) confidence: f64,
    pub(crate) matched_id: String,
    pub(crate) fields: EnrichmentFields,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    Found(Found),
    Ambiguous,
    NotFound,
}

fn title_key(value: &str) -> String {
    crate::matching::normalize(
        &crate::matching::normalize_title_ignoring_intraword_apostrophes(value),
    )
}

fn requested_title_key(track: &Track) -> String {
    match track
        .version
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(version) => title_key(&format!("{} ({version})", track.title)),
        None => title_key(&track.title),
    }
}

fn runtime_agrees(saved: f64, observed: f64) -> bool {
    (saved - observed).abs() <= 3.0_f64.max(saved.min(observed) * 0.02)
}

fn artist_agrees(track: &Track, candidate: &CatalogCandidate) -> bool {
    let expected = crate::matching::normalize_single_artist_name(&track.artist);
    if expected.is_empty() {
        return false;
    }
    if crate::matching::normalize_single_artist_name(&candidate.artist) == expected {
        return true;
    }
    !candidate.credits.is_empty() && credit_rows(track, &candidate.credits).is_some()
}

/// Credits as `provenance.artistCredits` rows, only when they reproduce the
/// saved artist text (the rule `declared_credit_names` enforces).
fn credit_rows(track: &Track, credits: &[(String, Option<String>)]) -> Option<Vec<Value>> {
    if credits.is_empty() || credits.len() > 32 {
        return None;
    }
    let rows = credits
        .iter()
        .map(|(name, join)| {
            let mut row = json!({"name":name.trim(),"role":"artist credit","provenance":"playlistEnrichment"});
            if let Some(join) = join {
                row["joinPhrase"] = json!(join);
            }
            row
        })
        .collect::<Vec<_>>();
    let probe = Track {
        artist: track.artist.clone(),
        provenance: json!({"artistCredits": rows}),
        ..Track::default()
    };
    crate::recording_identity::declared_credit_names(&probe).map(|_| rows)
}

/// Choose the single exact match among a source's candidates.
///
/// Exact means the same title (including a saved version), the same artist
/// and, when the saved row has a runtime, the same runtime (±max(3 s, 2 %)).
/// Several exact candidates are acceptable only when their runtimes agree;
/// an ISRC or album is kept only when every exact candidate agrees on it.
pub(crate) fn pick_exact(
    track: &Track,
    source: &'static str,
    candidates: &[CatalogCandidate],
) -> Outcome {
    let title = requested_title_key(track);
    if title.is_empty() {
        return Outcome::NotFound;
    }
    let saved_runtime = track
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.);
    let exact = candidates
        .iter()
        .take(MAX_CANDIDATES)
        .filter(|candidate| title_key(&candidate.title) == title && artist_agrees(track, candidate))
        .filter(
            |candidate| match (saved_runtime, candidate.duration_seconds) {
                (Some(saved), Some(observed)) => runtime_agrees(saved, observed),
                (Some(_), None) => false,
                (None, _) => true,
            },
        )
        .collect::<Vec<_>>();
    let Some(first) = exact.first() else {
        return Outcome::NotFound;
    };
    let runtimes = exact
        .iter()
        .filter_map(|candidate| candidate.duration_seconds)
        .collect::<Vec<_>>();
    if runtimes
        .iter()
        .any(|runtime| !runtime_agrees(runtimes[0], *runtime))
    {
        return Outcome::Ambiguous;
    }
    let agreed = |value: fn(&CatalogCandidate) -> Option<String>, key: fn(&str) -> String| {
        let mut values = exact.iter().filter_map(|candidate| value(candidate));
        let first = values.next()?;
        let first_key = key(&first);
        (exact
            .iter()
            .all(|candidate| value(candidate).is_some_and(|other| key(&other) == first_key)))
        .then_some(first)
    };
    let isrc = agreed(
        |candidate| {
            candidate
                .isrc
                .as_deref()
                .and_then(crate::recording_identity::normalize_isrc)
        },
        str::to_owned,
    );
    let album = agreed(|candidate| candidate.album.clone(), title_key);
    let duration_seconds = (saved_runtime.is_none())
        .then(|| runtimes.first().copied())
        .flatten();
    let artist_credits = exact
        .iter()
        .find_map(|candidate| credit_rows(track, &candidate.credits))
        .unwrap_or_default();
    Outcome::Found(Found {
        source,
        // Title, artist and an agreeing runtime are stronger than title and
        // artist alone (a row without a saved runtime).
        confidence: if saved_runtime.is_some() { 0.95 } else { 0.85 },
        matched_id: first.id.clone(),
        fields: EnrichmentFields {
            duration_seconds,
            isrc,
            album,
            artist_credits,
        },
    })
}

/// A public catalog the job may consult.
#[async_trait::async_trait]
pub(crate) trait EnrichmentSource: Send + Sync {
    fn name(&self) -> &'static str;
    /// `Err(())` is a transient failure; the track is retried later.
    async fn lookup(&self, track: &Track, needs: Needs) -> Result<Outcome, ()>;
}

/// Restrict a match to what the track actually needs.
fn needed_fields(found: &Found, needs: Needs) -> EnrichmentFields {
    EnrichmentFields {
        duration_seconds: found.fields.duration_seconds.filter(|_| needs.duration),
        isrc: found.fields.isrc.clone().filter(|_| needs.isrc),
        album: found.fields.album.clone().filter(|_| needs.album),
        artist_credits: if needs.credits {
            found.fields.artist_credits.clone()
        } else {
            Vec::new()
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TrackOutcome {
    /// Fields were written.
    Filled,
    /// An exact match added nothing new.
    Unchanged,
    Ambiguous,
    NotFound,
    /// Transient failure; not remembered.
    Failed,
    /// Out of scope or already complete.
    NotNeeded,
}

fn outcome_key(track: &Track) -> String {
    let identity = json!([
        track.id,
        crate::matching::normalize(&track.title),
        crate::matching::normalize(&track.artist),
        track.version.as_deref().map(crate::matching::normalize),
    ]);
    format!("{:x}", Sha256::digest(identity.to_string().as_bytes()))
}

fn remembered(store: &Store, track: &Track) -> Option<TrackOutcome> {
    let value = store
        .get_provider_cache(OUTCOME_CACHE, &outcome_key(track))
        .ok()
        .flatten()?;
    serde_json::from_value(value["outcome"].clone()).ok()
}

fn remember(store: &Store, track: &Track, outcome: TrackOutcome, source: Option<&str>) {
    let ttl = match outcome {
        TrackOutcome::Filled | TrackOutcome::Unchanged => DONE_TTL_SECONDS,
        TrackOutcome::Ambiguous | TrackOutcome::NotFound => SKIPPED_TTL_SECONDS,
        TrackOutcome::Failed | TrackOutcome::NotNeeded => return,
    };
    let _ = store.set_provider_cache(
        OUTCOME_CACHE,
        &outcome_key(track),
        &json!({"outcome":outcome,"source":source,"at":chrono::Utc::now().to_rfc3339()}),
        ttl,
    );
}

/// Enrich one track from the first source with an exact match.
pub(crate) async fn enrich_track(
    store: &Store,
    track: &Track,
    sources: &[Arc<dyn EnrichmentSource>],
) -> TrackOutcome {
    let Some(needs) = needs(track) else {
        return TrackOutcome::NotNeeded;
    };
    let mut ambiguous = false;
    let mut transient = false;
    for source in sources {
        let outcome = tokio::time::timeout(LOOKUP_BUDGET, source.lookup(track, needs))
            .await
            .unwrap_or(Err(()));
        match outcome {
            Ok(Outcome::Found(found)) => {
                let fields = needed_fields(&found, needs);
                let provenance = json!({
                    "schemaVersion": 1,
                    "source": found.source,
                    "confidence": found.confidence,
                    "matchedId": found.matched_id,
                    "match": "exactTitleArtistRuntime",
                    "enrichedAt": chrono::Utc::now().to_rfc3339(),
                });
                let written = store
                    .apply_playlist_enrichment(&track.id, &fields, &provenance)
                    .unwrap_or_default();
                let result = if written.is_empty() {
                    TrackOutcome::Unchanged
                } else {
                    TrackOutcome::Filled
                };
                remember(store, track, result, Some(found.source));
                return result;
            }
            Ok(Outcome::Ambiguous) => ambiguous = true,
            Ok(Outcome::NotFound) => {}
            Err(()) => transient = true,
        }
    }
    let result = if ambiguous {
        TrackOutcome::Ambiguous
    } else if transient {
        TrackOutcome::Failed
    } else {
        TrackOutcome::NotFound
    };
    remember(store, track, result, None);
    result
}

/// Songs loaded at a time while counting: the whole scope at once held
/// thousands of songs in memory.
const COUNT_BATCH: usize = 50;

/// Done / remaining / skipped over the in-scope tracks.
pub(crate) fn progress(store: &Store) -> AutomaticWorkProgress {
    count(store, &store.user_playlist_track_ids().unwrap_or_default())
}

fn count(store: &Store, ids: &[String]) -> AutomaticWorkProgress {
    let mut progress = AutomaticWorkProgress::default();
    for batch in ids.chunks(COUNT_BATCH) {
        for track in store.get_tracks(batch).unwrap_or_default() {
            match remembered(store, &track) {
                Some(TrackOutcome::Filled | TrackOutcome::Unchanged) => progress.done += 1,
                Some(TrackOutcome::Ambiguous | TrackOutcome::NotFound) => progress.skipped += 1,
                _ if needs(&track).is_some() => progress.remaining += 1,
                _ => {}
            }
        }
    }
    progress
}

pub(crate) fn enabled(store: &Store) -> bool {
    store
        .get_json_preference(PREFERENCE_KEY)
        .ok()
        .flatten()
        .is_none_or(|value| value["enabled"] != false)
}

pub(crate) fn set_enabled(store: &Store, enabled: bool) -> Result<(), String> {
    store
        .set_json_preference(PREFERENCE_KEY, &json!({"enabled": enabled}))
        .map_err(|error| error.to_string())?;
    wake();
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) enabled: bool,
    pub(crate) paused: bool,
    pub(crate) running: bool,
    pub(crate) playlists: usize,
    pub(crate) tracks: usize,
    pub(crate) done: usize,
    pub(crate) remaining: usize,
    pub(crate) skipped: usize,
}

pub(crate) fn status(store: &Store) -> Status {
    let ids = store.user_playlist_track_ids().unwrap_or_default();
    let progress = count(store, &ids);
    Status {
        enabled: enabled(store),
        paused: crate::restore_work_policy::is_paused(store, AutomaticWorkKind::PlaylistEnrichment),
        running: RUNNING.load(std::sync::atomic::Ordering::Relaxed),
        playlists: store.user_created_playlist_ids().map_or(0, |ids| ids.len()),
        tracks: ids.len(),
        done: progress.done,
        remaining: progress.remaining,
        skipped: progress.skipped,
    }
}

static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn notify() -> &'static tokio::sync::Notify {
    static NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
    NOTIFY.get_or_init(tokio::sync::Notify::new)
}

/// Re-check settings and the queue now (setting toggled, review saved).
/// Service-layer view of the status and toggle (automation tools).
pub(crate) struct ServiceHost;
impl burrata_service::PlaylistEnrichmentHost for ServiceHost {
    fn status(&self, store: &Store) -> Value {
        json!(status(store))
    }
    fn set_enabled(&self, store: &Store, enabled: bool) -> Result<Value, String> {
        set_enabled(store, enabled).map(|()| json!(status(store)))
    }
}

/// Whether songs are being worked through right now.
static PASS_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn pass_active() -> bool {
    PASS_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set by `wake`: songs refused before may be wanted again.
static CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn wake() {
    CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
    notify().notify_one();
}

fn allowed(store: &Store) -> bool {
    enabled(store)
        && !crate::restore_work_policy::is_paused(store, AutomaticWorkKind::PlaylistEnrichment)
}

/// The songs still to look at in this pass over the playlists.
type Pass = std::collections::VecDeque<(String, String)>;

/// The next unprocessed track that still needs enrichment. Each song is looked
/// at once per pass; a new pass starts when this one ends or on `wake`.
fn next_pending(store: &Store, pass: &mut Option<Pass>) -> Option<Track> {
    let failed = transient_failures()
        .lock()
        .map(|rows| rows.clone())
        .unwrap_or_default();
    if CHANGED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        *pass = None;
    }
    let songs = match pass {
        Some(songs) => songs,
        None => pass.insert(store.user_playlist_pass().ok()?),
    };
    let next = store
        .next_user_playlist_track(songs, |track| {
            !failed.contains(&track.id)
                && needs(track).is_some()
                && remembered(store, track).is_none()
        })
        .ok()
        .flatten();
    if next.is_none() {
        *pass = None;
    }
    next
}

/// Start the background job once per process.
pub(crate) fn start(acquisition: Arc<AcquisitionManager>) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(STARTUP_DELAY).await;
        let sources: Vec<Arc<dyn EnrichmentSource>> = vec![
            Arc::new(CatalogIdentitySource {
                acquisition: acquisition.clone(),
            }),
            Arc::new(DeezerSearch),
            Arc::new(MusicBrainzSearch),
        ];
        let mut pass = None;
        loop {
            let store = acquisition.alias_store();
            let next = {
                let store = store.clone();
                let mut songs = pass.take();
                let found = tokio::task::spawn_blocking(move || {
                    let next = allowed(&store)
                        .then(|| next_pending(&store, &mut songs))
                        .flatten();
                    (next, songs)
                })
                .await
                .ok();
                let (next, songs) = found.unwrap_or_default();
                pass = songs;
                next
            };
            PASS_ACTIVE.store(next.is_some(), std::sync::atomic::Ordering::Relaxed);
            let Some(track) = next else {
                let _ = tokio::time::timeout(RESCAN_INTERVAL, notify().notified()).await;
                continue;
            };
            // Never compete with a foreground source lookup.
            while crate::search_result_preparation::foreground_loading() {
                tokio::time::sleep(Duration::from_millis(750)).await;
            }
            RUNNING.store(true, std::sync::atomic::Ordering::Relaxed);
            let outcome = enrich_track(&store, &track, &sources).await;
            RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
            if outcome == TrackOutcome::Failed {
                // Transient provider failure: back off before the next track
                // and retry this one on a later scan.
                remember_transient(&track);
                tokio::time::sleep(PER_TRACK_SPACING * 8).await;
            }
            tokio::time::sleep(PER_TRACK_SPACING).await;
        }
    });
}

/// Transient failures are skipped for the rest of this session.
fn remember_transient(track: &Track) {
    if let Ok(mut failed) = transient_failures().lock() {
        if failed.len() < 10_000 {
            failed.insert(track.id.clone());
        }
    }
}

fn transient_failures() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static FAILED: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    FAILED.get_or_init(Default::default)
}

// --- Sources -------------------------------------------------------------

/// The existing catalog identity preparation (Spotify catalog when signed
/// in, plus its verified public duration proofs) for rows missing a runtime.
struct CatalogIdentitySource {
    acquisition: Arc<AcquisitionManager>,
}

#[async_trait::async_trait]
impl EnrichmentSource for CatalogIdentitySource {
    fn name(&self) -> &'static str {
        "catalogIdentity"
    }
    async fn lookup(&self, track: &Track, needs: Needs) -> Result<Outcome, ()> {
        if !needs.duration {
            return Ok(Outcome::NotFound);
        }
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        let prepared = self
            .acquisition
            .prepare_catalog_duration_track(
                track,
                crate::discogs_duration_orchestration::CatalogDurationPolicy {
                    matching_level: crate::recording_match::MatchLevel::Exact,
                    flexible_options: crate::recording_match::FlexibleMatchingOptions::default(),
                },
                cancel,
                deadline,
            )
            .await
            .map_err(|_| ())?;
        let Some(prepared) = prepared else {
            return Ok(Outcome::NotFound);
        };
        let Some(duration) = prepared
            .track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.)
        else {
            return Ok(Outcome::NotFound);
        };
        Ok(Outcome::Found(Found {
            source: self.name(),
            // An independently verified catalog recording.
            confidence: 1.0,
            matched_id: prepared.track.provider_id.clone(),
            fields: EnrichmentFields {
                duration_seconds: Some(duration),
                isrc: prepared.track.isrc.clone(),
                album: None,
                artist_credits: Vec::new(),
            },
        }))
    }
}

fn bounded(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn search_text(value: &str) -> String {
    value.replace(['"', '\\'], " ").trim().to_owned()
}

/// Parse a Deezer `search` response.
pub(crate) fn parse_deezer_search(body: &Value) -> Vec<CatalogCandidate> {
    body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_CANDIDATES)
        .filter_map(|row| {
            let id = row["id"].as_u64().filter(|id| *id > 0)?;
            Some(CatalogCandidate {
                id: format!("deezer:{id}"),
                title: bounded(&row["title"])?,
                artist: bounded(&row["artist"]["name"])?,
                credits: Vec::new(),
                duration_seconds: row["duration"]
                    .as_u64()
                    .filter(|value| (1..=21_600).contains(value))
                    .map(|value| value as f64),
                isrc: None,
                album: bounded(&row["album"]["title"]),
            })
        })
        .collect()
}

/// Deezer's public search API (no key), by artist and title. The chosen
/// exact match is read once more for its ISRC and contributors.
struct DeezerSearch;

#[async_trait::async_trait]
impl EnrichmentSource for DeezerSearch {
    fn name(&self) -> &'static str {
        "deezerSearch"
    }
    async fn lookup(&self, track: &Track, _needs: Needs) -> Result<Outcome, ()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let query = format!(
            "artist:\"{}\" track:\"{}\"",
            search_text(&track.artist),
            search_text(&track.title)
        );
        let body = crate::isrc_crosswalk::fetch_path(
            "/search",
            &[("q", query), ("limit", MAX_CANDIDATES.to_string())],
            deadline,
        )
        .await?;
        if body.get("error").is_some() {
            return Err(());
        }
        let outcome = pick_exact(track, self.name(), &parse_deezer_search(&body));
        let Outcome::Found(mut found) = outcome else {
            return Ok(outcome);
        };
        // The track endpoint adds the ISRC and ordered contributors.
        if let Some(id) = found.matched_id.strip_prefix("deezer:") {
            if let Ok(detail) =
                crate::isrc_crosswalk::fetch_path(&format!("/track/{id}"), &[], deadline).await
            {
                let returned = detail["id"].as_u64().map(|value| value.to_string());
                if returned.as_deref() == Some(id) {
                    found.fields.isrc = found.fields.isrc.or_else(|| {
                        detail["isrc"]
                            .as_str()
                            .and_then(crate::recording_identity::normalize_isrc)
                    });
                    let credits = detail["contributors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(24)
                        .filter(|row| row["role"] == "Main")
                        .filter_map(|row| bounded(&row["name"]).map(|name| (name, None)))
                        .collect::<Vec<_>>();
                    if found.fields.artist_credits.is_empty() {
                        found.fields.artist_credits =
                            credit_rows(track, &credits).unwrap_or_default();
                    }
                }
            }
        }
        Ok(Outcome::Found(found))
    }
}

/// Parse a MusicBrainz `recording` search response.
pub(crate) fn parse_musicbrainz_search(body: &Value) -> Vec<CatalogCandidate> {
    body["recordings"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_CANDIDATES)
        .filter_map(|row| {
            let id = bounded(&row["id"]).filter(|id| id.len() == 36)?;
            let credits = row["artist-credit"]
                .as_array()?
                .iter()
                .take(32)
                .map(|credit| {
                    Some((
                        bounded(&credit["name"]).or_else(|| bounded(&credit["artist"]["name"]))?,
                        credit["joinphrase"].as_str().map(str::to_owned),
                    ))
                })
                .collect::<Option<Vec<_>>>()?;
            let artist = credits
                .iter()
                .map(|(name, join)| format!("{name}{}", join.as_deref().unwrap_or_default()))
                .collect::<String>();
            let isrcs = row["isrcs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(crate::recording_identity::normalize_isrc)
                .collect::<std::collections::BTreeSet<_>>();
            let releases = row["releases"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|release| bounded(&release["title"]))
                .map(|title| (title_key(&title), title))
                .collect::<std::collections::BTreeMap<_, _>>();
            Some(CatalogCandidate {
                id: format!("musicbrainz:{id}"),
                title: bounded(&row["title"])?,
                artist,
                credits,
                duration_seconds: row["length"]
                    .as_u64()
                    .filter(|value| (1_000..=21_600_000).contains(value))
                    .map(|value| value as f64 / 1000.),
                isrc: (isrcs.len() == 1)
                    .then(|| isrcs.into_iter().next())
                    .flatten(),
                album: (releases.len() == 1)
                    .then(|| releases.into_values().next())
                    .flatten(),
            })
        })
        .collect()
}

/// MusicBrainz recording search (shared 1 request/s pacing and 429 cooldown).
struct MusicBrainzSearch;

#[async_trait::async_trait]
impl EnrichmentSource for MusicBrainzSearch {
    fn name(&self) -> &'static str {
        "musicbrainzSearch"
    }
    async fn lookup(&self, track: &Track, _needs: Needs) -> Result<Outcome, ()> {
        let query = format!(
            "recording:\"{}\" AND artist:\"{}\"",
            search_text(&track.title),
            search_text(&track.artist)
        );
        let body = crate::artist_alias_discovery::fetch(
            "https://musicbrainz.org/ws/2/recording/",
            &[
                ("fmt", "json".into()),
                ("query", query),
                ("limit", MAX_CANDIDATES.to_string()),
            ],
        )
        .await
        .map_err(|_| ())?;
        Ok(pick_exact(
            track,
            self.name(),
            &parse_musicbrainz_search(&body),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("library.db")).unwrap();
        (directory, store)
    }

    fn row(title: &str, artist: &str) -> Track {
        Track {
            id: format!("import:{}", title.to_lowercase().replace(' ', "-")),
            provider: "import".into(),
            provider_id: title.to_lowercase().replace(' ', "-"),
            source_url: format!(
                "https://example.test/{}",
                title.to_lowercase().replace(' ', "-")
            ),
            title: title.into(),
            artist: artist.into(),
            provenance: json!({}),
            ..Track::default()
        }
    }

    fn candidate(id: &str, title: &str, artist: &str, duration: f64) -> CatalogCandidate {
        CatalogCandidate {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            duration_seconds: Some(duration),
            ..CatalogCandidate::default()
        }
    }

    struct Fixed(
        &'static str,
        Result<Outcome, ()>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    );

    #[async_trait::async_trait]
    impl EnrichmentSource for Fixed {
        fn name(&self) -> &'static str {
            self.0
        }
        async fn lookup(&self, _track: &Track, _needs: Needs) -> Result<Outcome, ()> {
            self.2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.1.clone()
        }
    }

    fn source(
        name: &'static str,
        outcome: Result<Outcome, ()>,
    ) -> (
        Arc<dyn EnrichmentSource>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (Arc::new(Fixed(name, outcome, calls.clone())), calls)
    }

    fn create_playlist(store: &Store, name: &str, tracks: &[Track]) -> String {
        let collection = store.create_collection(name).unwrap();
        let saved = tracks
            .iter()
            .map(|track| store.save_track(track).unwrap())
            .collect::<Vec<_>>();
        store.add_to_collection(&collection.id, &saved).unwrap();
        collection.id
    }

    #[test]
    fn exact_match_requires_title_artist_and_runtime_and_rejects_disagreement() {
        let mut track = row("Teardrop", "Massive Attack");
        let found = pick_exact(
            &track,
            "deezerSearch",
            &[
                candidate("deezer:1", "Teardrop (Live)", "Massive Attack", 330.),
                candidate("deezer:2", "Teardrop", "Elizabeth Fraser", 330.),
                CatalogCandidate {
                    album: Some("Mezzanine".into()),
                    isrc: Some("GBAAA9800322".into()),
                    ..candidate("deezer:3", "Teardrop", "Massive Attack", 330.)
                },
            ],
        );
        let Outcome::Found(found) = found else {
            panic!("{found:?}")
        };
        assert_eq!(found.matched_id, "deezer:3");
        assert_eq!(found.fields.duration_seconds, Some(330.));
        assert_eq!(found.fields.isrc.as_deref(), Some("GBAAA9800322"));
        assert_eq!(found.fields.album.as_deref(), Some("Mezzanine"));
        // Two exact rows with different runtimes are ambiguous.
        assert_eq!(
            pick_exact(
                &track,
                "deezerSearch",
                &[
                    candidate("deezer:4", "Teardrop", "Massive Attack", 330.),
                    candidate("deezer:5", "Teardrop", "Massive Attack", 410.),
                ]
            ),
            Outcome::Ambiguous
        );
        // A saved runtime must agree.
        track.duration_seconds = Some(200.);
        assert_eq!(
            pick_exact(
                &track,
                "deezerSearch",
                &[candidate("deezer:6", "Teardrop", "Massive Attack", 330.)]
            ),
            Outcome::NotFound
        );
        // Agreeing runtimes keep the match but the saved runtime is not replaced.
        track.duration_seconds = Some(331.);
        let Outcome::Found(found) = pick_exact(
            &track,
            "deezerSearch",
            &[candidate("deezer:7", "Teardrop", "Massive Attack", 330.)],
        ) else {
            panic!()
        };
        assert_eq!(found.fields.duration_seconds, None);
        assert!(found.confidence > 0.9);
    }

    #[test]
    fn musicbrainz_credits_are_kept_only_when_they_render_the_saved_artist() {
        let body = json!({"recordings":[{
            "id":"b3dee0fe-7ba2-43ad-b8a4-4d8e3703c681","title":"Clandestino","length":148000,
            "artist-credit":[{"name":"Manu Chao","joinphrase":" & "},{"name":"Radio Bemba","joinphrase":""}],
            "isrcs":["FRZ039800212"],"releases":[{"title":"Clandestino"}]
        }]});
        let candidates = parse_musicbrainz_search(&body);
        assert_eq!(candidates[0].artist, "Manu Chao & Radio Bemba");
        let track = row("Clandestino", "Manu Chao & Radio Bemba");
        let Outcome::Found(found) = pick_exact(&track, "musicbrainzSearch", &candidates) else {
            panic!()
        };
        assert_eq!(found.fields.artist_credits.len(), 2);
        assert_eq!(found.fields.artist_credits[0]["joinPhrase"], " & ");
        assert_eq!(found.fields.duration_seconds, Some(148.));
        // The same recording does not match a different saved artist.
        assert_eq!(
            pick_exact(
                &row("Clandestino", "Manu Chao"),
                "musicbrainzSearch",
                &candidates
            ),
            Outcome::NotFound
        );
        let deezer = parse_deezer_search(
            &json!({"data":[{"id":3135556,"title":"Clandestino","duration":148,"artist":{"name":"Manu Chao"},"album":{"title":"Clandestino"}}]}),
        );
        assert_eq!(deezer[0].id, "deezer:3135556");
        assert_eq!(deezer[0].duration_seconds, Some(148.));
    }

    #[tokio::test]
    async fn exact_match_fills_only_empty_fields_and_records_provenance() {
        let (_directory, store) = store();
        let track = row("Sodade", "Cesária Évora");
        create_playlist(&store, "Mine", std::slice::from_ref(&track));
        let saved = store.get_track(&track.id).unwrap().unwrap();
        assert!(needs(&saved).is_some());
        let (deezer, _) = source(
            "deezerSearch",
            Ok(Outcome::Found(Found {
                source: "deezerSearch",
                confidence: 0.85,
                matched_id: "deezer:1".into(),
                fields: EnrichmentFields {
                    duration_seconds: Some(275.),
                    isrc: Some("FR6V80300017".into()),
                    album: Some("Miss Perfumado".into()),
                    artist_credits: vec![
                        json!({"name":"Cesária Évora","role":"artist credit","provenance":"playlistEnrichment"}),
                    ],
                },
            })),
        );
        assert_eq!(
            enrich_track(&store, &saved, &[deezer]).await,
            TrackOutcome::Filled
        );
        let enriched = store.get_track(&track.id).unwrap().unwrap();
        assert_eq!(enriched.duration_seconds, Some(275.));
        assert_eq!(enriched.isrc.as_deref(), Some("FR6V80300017"));
        assert_eq!(enriched.album.as_deref(), Some("Miss Perfumado"));
        assert_eq!(
            enriched.provenance["artistCredits"][0]["name"],
            "Cesária Évora"
        );
        let record = &enriched.provenance["playlistEnrichment"];
        assert_eq!(record["source"], "deezerSearch");
        assert_eq!(record["confidence"], 0.85);
        assert_eq!(
            record["fields"],
            json!(["durationSeconds", "isrc", "album", "artistCredits"])
        );
        assert!(needs(&enriched).is_none());
        let progress = progress(&store);
        assert_eq!(
            (progress.done, progress.remaining, progress.skipped),
            (1, 0, 0)
        );
    }

    #[tokio::test]
    async fn manual_edits_and_existing_values_are_never_replaced() {
        let (_directory, store) = store();
        let mut track = row("Bongo Bong", "Manu Chao");
        track.album = Some("Clandestino".into());
        create_playlist(&store, "Mine", std::slice::from_ref(&track));
        // The user typed the runtime and the ISRC themselves.
        let mut edited = store.get_track(&track.id).unwrap().unwrap();
        edited.duration_seconds = Some(158.);
        edited.isrc = Some("FRZ039800999".into());
        store.update_track(&edited).unwrap();
        let saved = store.get_track(&track.id).unwrap().unwrap();
        let found = EnrichmentFields {
            duration_seconds: Some(200.),
            isrc: Some("FRZ039800212".into()),
            album: Some("Other Album".into()),
            artist_credits: vec![json!({"name":"Manu Chao","role":"artist credit"})],
        };
        let written = store
            .apply_playlist_enrichment(&saved.id, &found, &json!({"source":"test"}))
            .unwrap();
        assert_eq!(written, vec!["artistCredits"]);
        let after = store.get_track(&track.id).unwrap().unwrap();
        assert_eq!(after.duration_seconds, Some(158.));
        assert_eq!(after.isrc.as_deref(), Some("FRZ039800999"));
        assert_eq!(after.album.as_deref(), Some("Clandestino"));
    }

    #[tokio::test]
    async fn ambiguous_results_are_skipped_and_not_found_falls_through() {
        let (_directory, store) = store();
        let track = row("Rumba", "Gipsy Kings");
        create_playlist(&store, "Mine", std::slice::from_ref(&track));
        let saved = store.get_track(&track.id).unwrap().unwrap();
        let (first, first_calls) = source("catalogIdentity", Ok(Outcome::NotFound));
        let (second, second_calls) = source("deezerSearch", Ok(Outcome::Ambiguous));
        let (third, _) = source("musicbrainzSearch", Ok(Outcome::NotFound));
        assert_eq!(
            enrich_track(&store, &saved, &[first, second, third]).await,
            TrackOutcome::Ambiguous
        );
        assert_eq!(first_calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(second_calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        let after = store.get_track(&track.id).unwrap().unwrap();
        assert!(after.duration_seconds.is_none());
        assert!(after.provenance["playlistEnrichment"].is_null());
        let progress = progress(&store);
        assert_eq!(
            (progress.done, progress.remaining, progress.skipped),
            (0, 0, 1)
        );
        assert!(
            next_pending(&store, &mut None).is_none(),
            "a skipped track is not retried this month"
        );
        // A transient failure is not remembered.
        let other = row("Bamboleo", "Gipsy Kings");
        create_playlist(&store, "Second", std::slice::from_ref(&other));
        let saved = store.get_track(&other.id).unwrap().unwrap();
        let (failing, _) = source("deezerSearch", Err(()));
        assert_eq!(
            enrich_track(&store, &saved, &[failing]).await,
            TrackOutcome::Failed
        );
        assert_eq!(
            next_pending(&store, &mut None).map(|track| track.id),
            Some(other.id)
        );
    }

    #[test]
    fn only_user_created_playlists_are_in_scope() {
        let (_directory, store) = store();
        let mine = row("Mine Song", "Artist");
        let remote = row("Remote Song", "Artist");
        let imported = row("Imported Song", "Artist");
        let own = create_playlist(&store, "Mine", std::slice::from_ref(&mine));
        let bound = create_playlist(&store, "Spotify mirror", std::slice::from_ref(&remote));
        let chart = create_playlist(&store, "Imported chart", std::slice::from_ref(&imported));
        store
            .set_json_preference(
                "remotePlaylists.v1",
                &json!({"bindings":[{"id":"b1","provider":"spotify","localCollectionId":bound}]}),
            )
            .unwrap();
        store
            .insert_test_browser_import_payload(&json!({"collectionId": chart}))
            .unwrap();
        assert_eq!(store.user_created_playlist_ids().unwrap(), vec![own]);
        let ids = store.user_playlist_track_ids().unwrap();
        assert_eq!(ids, vec![mine.id]);
        assert_eq!(progress(&store).remaining, 1);
    }

    #[test]
    fn disabled_setting_stops_the_job() {
        let (_directory, store) = store();
        assert!(enabled(&store), "on by default");
        assert!(allowed(&store));
        set_enabled(&store, false).unwrap();
        assert!(!allowed(&store));
        set_enabled(&store, true).unwrap();
        crate::restore_work_policy::pause_all_after_restore(&store, "snapshot").unwrap();
        assert!(!allowed(&store), "restore review pauses it");
    }
}
