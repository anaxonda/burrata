//! Radio metadata/history worker attached to a playback session.
//!
//! Recognition prefers station-network metadata and falls back to SongRec on
//! the generation-scoped PCM that Burrata's output mixer actually consumes.

use crate::{
    pcm_tap::{PcmCaptureTiming, PcmTap},
    playback_history::{PlaybackHistory, PlaybackHistorySearchOptions},
    radio_checks::Checks,
    radio_song_clock::{Anchor, Outcome, Recording, SongClock},
};
use burrata_providers::radio::{self, RadioStation, RadioTrackMetadata};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// With a faster "Check for a new song" the station's own title is read more often too.
const FAST_POLL_INTERVAL: Duration = Duration::from_secs(15);
/// After a technical failure (no network, no recognizer).
const RETRY_AFTER_FAILURE: f64 = 30.0;
const HISTORY_LIMIT: usize = 100;

fn save_recognized_duration(
    store: &Store,
    station: &RadioStation,
    item: &RadioTrackMetadata,
    length: f64,
) {
    let mut song = radio::radio_song_track(station, item);
    let history_id = song.id.clone();
    radio::key_broadcast(&mut song);
    for id in [&history_id, &song.id] {
        if let Ok(Some(mut saved)) = store.get_track(id) {
            if saved.duration_seconds.is_none()
                && saved.provenance["recognitionIdentifiers"]
                    == song.provenance["recognitionIdentifiers"]
            {
                saved.duration_seconds = Some(length);
                let _ = store.cache_track(&saved);
            }
        }
    }
}

pub(crate) fn station_report(
    result: Result<radio::RadioMetadata, String>,
) -> (Option<RadioTrackMetadata>, Option<u64>, bool) {
    match result {
        Ok(response) => (
            response.now_playing,
            response.seconds_remaining,
            response.station_read_failed,
        ),
        Err(_) => (None, None, true),
    }
}

pub enum RadioEvent {
    Metadata {
        generation: u64,
        station: RadioStation,
        metadata: Option<RadioTrackMetadata>,
        history: Vec<Value>,
        poll_failed: bool,
    },
    /// Where in its song the station is, for lyrics; `Null` when that is not followed.
    SongClock { generation: u64, clock: Value },
}

/// Start station metadata polling for one playback generation. The caller owns
/// the audible signal and must drive it from actual output state (including
/// buffering and pause), rather than from the selected station UI state.
pub fn spawn(
    generation: u64,
    station: RadioStation,
    listening_session_id: String,
    initial_metadata: Option<RadioTrackMetadata>,
    tap: Arc<PcmTap>,
    store: Arc<Store>,
    history: Arc<PlaybackHistory>,
    mut audible: watch::Receiver<bool>,
    mut cancel: watch::Receiver<bool>,
    events: mpsc::UnboundedSender<RadioEvent>,
) {
    burrata_core::rt::spawn(async move {
        let mut transitions = MetadataTransitions::default();
        transitions.seed(initial_metadata.as_ref());
        let mut live_history: Vec<Value> = Vec::new();
        let mut audible_since: Option<Instant> = None;
        let mut countdown = StationCountdown::default();
        let mut checks = Checks::default();
        let mut clock = SongClock::default();
        let mut clock_shown = Value::Null;
        // Freeze the evidence deadline at the answer. A refusal or network failure cannot renew it.
        let mut evidence_until = None;
        let started = Instant::now();
        let seconds = move |at: Instant| at.saturating_duration_since(started).as_secs_f64();
        // What the last poll or recognition said is playing, and the station's own last words.
        let mut metadata = initial_metadata;
        let mut poll_failed = false;
        let mut next_poll = Instant::now();
        // The sound stopped at least once since the last look at it.
        let mut gap = false;
        // Fetch the opening tag while the decoder fills. It describes the
        // beginning of this connection, not the end of the initial burst.
        let mut poll = (tap.radio_delay.seconds(generation) > 0)
            .then(|| ask_station(&station, generation, &tap, &store, false));
        let mut report = None;
        let mut reports = 0u32;
        // Nothing was heard yet: the opening tag stays valid.
        let mut opening = true;

        loop {
            if cancelled(&cancel) || events.is_closed() {
                break;
            }
            gap |= !opening && audible.has_changed().unwrap_or(true);
            let heard = *audible.borrow_and_update();
            if !opening && (gap || !heard) {
                // Require a fresh three seconds of continuous output after a
                // pause/buffer gap before PCM can be sampled again. A report for
                // the sound before the gap is dropped.
                audible_since = None;
                poll = None;
                report = None;
                next_poll = Instant::now();
                transitions.interrupted(&mut checks, &mut clock);
                evidence_until = None;
                let shown = !clock_shown.is_null();
                show_clock(&events, generation, &clock, &mut clock_shown, shown);
            }
            gap = false;
            if !heard {
                tokio::select! {
                    biased;
                    changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { break; },
                    changed = audible.changed() => if changed.is_err() { break; },
                }
                continue;
            }
            opening = false;
            let since = *audible_since.get_or_insert_with(Instant::now);

            let should_recognize = recognition_allowed(&store);
            let settings = store.playback_settings().unwrap_or_default();
            burrata_providers::recognition_pause::set_pause_minutes(
                settings.recognition_pause_minutes,
            );
            let follow_song = settings.radio_lyrics_timing && should_recognize;
            checks.interval = f64::from(settings.radio_check_seconds);
            checks.paused_until = burrata_providers::recognition_pause::automatic_pause()
                .map_or(0.0, |left| seconds(Instant::now() + left) + 0.1);
            checks.lyrics = follow_song && tap.radio_lyrics.wanted();
            expire_timing(&mut clock, &mut evidence_until, seconds(Instant::now()));
            show_clock(&events, generation, &clock, &mut clock_shown, follow_song);

            let mut changed_display = false;
            let mut pending_tag = None;
            if poll.is_none() && Instant::now() >= next_poll {
                poll = Some(ask_station(&station, generation, &tap, &store, true));
            }
            if let Some((result, heard_at)) = report.take() {
                poll = None;
                let now = Instant::now();
                reports += 1;
                next_poll = now + poll_interval(settings.radio_check_seconds);
                let (reported, seconds_remaining, failed) = station_report(result);
                poll_failed = failed;
                metadata = radio::reconcile_played_radio_metadata(
                    &station.id,
                    generation,
                    reported.clone(),
                );
                let title = accepted_station_title(reported.as_ref(), metadata.as_ref());
                checks.tagged = title.as_ref().is_some_and(|(artist, _)| !artist.is_empty());
                checks.counted = countdown.observe(
                    metadata.as_ref(),
                    title.as_ref().and(seconds_remaining),
                    now,
                );
                if title.is_some() {
                    pending_tag = reported;
                    if transitions.station_change(
                        metadata.as_ref(),
                        seconds(heard_at),
                        &mut checks,
                        &mut clock,
                    ) {
                        evidence_until = None;
                        show_clock(&events, generation, &clock, &mut clock_shown, follow_song);
                    }
                }
                changed_display = true;
            }

            // The station's first words say whether it counts its songs down and need no
            // fingerprint. They are not waited for longer than this.
            let ready_at = since
                + if reports == 0 && poll.is_some() && !checks.lyrics {
                    FIRST_REPORT
                } else {
                    PCM_READY
                };
            let ready = Instant::now() >= ready_at;
            let due = checks
                .due()
                .is_some_and(|due| seconds(Instant::now()) >= due);
            let mut identifiers = None;
            if due && ready && should_recognize {
                let window = checks.window();
                checks.tried(seconds(Instant::now()));
                let recognition =
                    listen(&station, generation, &tap, &store, cancel.clone(), window);
                let recognized = tokio::select! {
                    biased;
                    changed = cancel.changed() => {
                        if changed.is_err() || *cancel.borrow() { break; }
                        continue;
                    }
                    changed = audible.changed() => {
                        if changed.is_err() { break; }
                        gap = true;
                        continue;
                    }
                    result = recognition => result,
                };
                if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                    continue;
                }
                let now = Instant::now();
                checks.tried(seconds(now));
                let category = match &recognized {
                    Listened::Match { .. } => "audio_match",
                    Listened::NoMatch => "no_match",
                    Listened::Refused => "refused",
                    Listened::Failed => "unavailable",
                };
                eprintln!(
                    "burrata_radio_identification {}",
                    json!({"generation":generation,
                    "reason":if checks.tagged {"station_tag"} else {"no_station_tag"},
                    "category":category})
                );
                match recognized {
                    Listened::Match {
                        found,
                        timing,
                        captured_at,
                    } => {
                        let sample_end = timing
                            .and_then(|t| Some(t.start_position_seconds? + t.duration_seconds));
                        let anchor = timing
                            .and_then(|t| t.start_position_seconds)
                            .zip(found.reference_offset_seconds)
                            .map(|(stream, song)| Anchor { stream, song });
                        let captured = seconds(captured_at);
                        if let Some(item) = transitions.recognized(
                            &station.id,
                            generation,
                            metadata.as_ref(),
                            found.metadata,
                            captured - timing.map_or(window, |t| t.duration_seconds),
                            seconds(now),
                            anchor,
                            sample_end.map(|end| (end, seconds(now) - captured)),
                            &mut checks,
                            &mut clock,
                        ) {
                            pending_tag = None;
                            if clock.duration().is_none() {
                                identifiers = item
                                    .identifiers
                                    .clone()
                                    .map(|ids| (ids, sample_end, captured_at));
                            }
                            metadata = Some(item);
                            evidence_until = hold_name(&checks, &station, generation, seconds(now));
                            changed_display = true;
                            show_clock(&events, generation, &clock, &mut clock_shown, follow_song);
                        }
                    }
                    Listened::NoMatch => {
                        missed(&mut checks, &mut clock, seconds(now));
                        evidence_until = hold_name(&checks, &station, generation, seconds(now));
                        show_clock(&events, generation, &clock, &mut clock_shown, follow_song);
                    }
                    // The pause is the service's; it is read before every look.
                    Listened::Refused => {}
                    Listened::Failed => checks.no_answer(seconds(now), RETRY_AFTER_FAILURE),
                }
            }

            if changed_display {
                // A manual identification may have completed while this poll was
                // in flight. Reconcile again before stale station tags reach history.
                if pending_tag.is_some() {
                    metadata = radio::reconcile_played_radio_metadata(
                        &station.id,
                        generation,
                        pending_tag,
                    );
                }
                // Persist one occurrence per airing, including a later repeat.
                // The value is retained through metadata expiry so repeated poll
                // responses cannot create duplicate history entries.
                let previous = transitions.occurrence;
                if let Some(occurrence) = transitions.observe(metadata.as_ref()) {
                    if let Some(item) = metadata.as_ref() {
                        // Timestamp the moment this generation observes the song
                        // while output is audible; station program timestamps may
                        // precede the listener actually hearing it.
                        let listened_at = chrono::Utc::now().to_rfc3339();
                        let occurrence_key = format!("{}:{}", generation, occurrence);
                        // Persistence is gated by the existing user preference in
                        // record_radio_occurrence, and uses the canonical radio song
                        // Track builder there.
                        let persisted = history
                            .write_radio_occurrence(
                                &store,
                                &listening_session_id,
                                &occurrence_key,
                                &listened_at,
                                &station,
                                item,
                                occurrence == previous,
                            )
                            .unwrap_or(false);
                        let live_id = format!("radio-live:{listening_session_id}:{occurrence}");
                        live_history.retain(|entry| entry["id"] != live_id);
                        if !persisted {
                            live_history.insert(
                                0,
                                json!({
                                    "id": live_id,
                                    "track": crate::playback_history::radio_song_track(&station, item),
                                    "playedAt": listened_at,
                                    "stationName": station.name,
                                }),
                            );
                            live_history.truncate(HISTORY_LIMIT);
                        }
                    }
                }

                if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                    continue;
                }
                let mut recent_history = history_for_station(&history, &store, &station);
                for entry in live_history.iter().rev() {
                    if !recent_history
                        .iter()
                        .any(|saved| saved["id"] == entry["id"])
                    {
                        recent_history.insert(0, entry.clone());
                    }
                }
                recent_history.truncate(HISTORY_LIMIT);
                if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                    continue;
                }
                let _ = events.send(RadioEvent::Metadata {
                    generation,
                    station: station.clone(),
                    metadata: metadata.clone(),
                    history: recent_history,
                    poll_failed,
                });
            }

            // The name is on screen; now the length, which tells when the song ends and whether
            // synced lyrics fit.
            if let Some((ids, sample_end, captured_at)) = identifiers {
                let length = tokio::select! {
                    biased;
                    changed = cancel.changed() => {
                        if changed.is_err() || *cancel.borrow() { break; }
                        continue;
                    }
                    changed = audible.changed() => {
                        if changed.is_err() { break; }
                        gap = true;
                        continue;
                    }
                    length = burrata_providers::recognized_length::recognized_length(&ids) => length,
                };
                if let Some(seconds_long) = length {
                    // History and automatic playlists may already have saved the observation.
                    // Only enrich the very same recognition, without recreating a removed row.
                    if let Some(item) = metadata
                        .as_ref()
                        .filter(|m| m.identifiers.as_ref() == Some(&ids))
                    {
                        save_recognized_duration(&store, &station, item, seconds_long);
                    }
                    clock.set_duration(length);
                    let ends_in = sample_end.and_then(|end| clock.remaining(end));
                    checks.ends(ends_in.map(|left| seconds(captured_at) + left));
                    let now = seconds(Instant::now());
                    evidence_until = hold_name(&checks, &station, generation, now);
                    show_clock(&events, generation, &clock, &mut clock_shown, follow_song);
                }
            }

            // Sleep until the next poll or check, whichever comes first. A station's report
            // wakes too, when its sound is heard; it never holds up a recognition.
            let wake = match checks.due().filter(|_| should_recognize) {
                Some(due) => Some((started + Duration::from_secs_f64(due)).max(ready_at)),
                None => None,
            }
            .into_iter()
            .chain(evidence_until.map(|until| started + Duration::from_secs_f64(until)))
            .chain(poll.is_none().then_some(next_poll))
            .min()
            // Settings are read again at least this often.
            .unwrap_or_else(|| Instant::now() + POLL_INTERVAL);
            tokio::select! {
                biased;
                changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { break; },
                changed = audible.changed() => {
                    if changed.is_err() { break; }
                    gap = true;
                },
                heard = async { (&mut poll.as_mut().expect("a poll").0).await }, if poll.is_some() => {
                    match heard {
                        Ok(Some(result)) => report = Some(result),
                        // Its sound was never heard, or the task died: ask again.
                        _ => {
                            poll = None;
                            next_poll = Instant::now() + Duration::from_secs(1);
                        }
                    }
                },
                // Lyrics were opened: they want their first recognition now.
                _ = tap.radio_lyrics.started() => {},
                _ = tokio::time::sleep_until(wake.into()) => {},
            }
        }
    });
}

type StationAnswer = Result<radio::RadioMetadata, String>;

/// A question to the station on its way; dropped, it is forgotten.
struct StationPoll(tokio::task::JoinHandle<Option<(StationAnswer, Instant)>>);
impl Drop for StationPoll {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Station reports come from a separate endpoint with no PCM timestamps. Associate each request
/// with the decoder edge at dispatch, then release it only once that edge has played. The first
/// question of a connection describes its beginning and needs no edge.
fn ask_station(
    station: &RadioStation,
    generation: u64,
    tap: &Arc<PcmTap>,
    store: &Arc<Store>,
    timed: bool,
) -> StationPoll {
    let marker = timed
        .then(|| tap.radio_delay.get(generation).map(|d| (d.id, d.edge())))
        .flatten();
    let (id, tap, store) = (station.id.clone(), tap.clone(), store.clone());
    StationPoll(tokio::spawn(async move {
        let answer = async { radio::poll_radio_station(id, false, &store).await };
        released_when_heard(answer, || match marker {
            None => Some(true),
            Some((id, edge)) => tap
                .radio_delay
                .get(generation)
                .filter(|d| d.id == id)
                .map(|d| d.heard(edge)),
        })
        .await
    }))
}

/// `heard`: whether the sound the answer belongs to has played; `None` when it never will.
async fn released_when_heard<T>(
    answer: impl std::future::Future<Output = T>,
    heard: impl Fn() -> Option<bool>,
) -> Option<(T, Instant)> {
    // Timestamp the sound even when the station or the worker is slow.
    let edge = async {
        while !heard()? {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Some(Instant::now())
    };
    let (answer, at) = tokio::join!(answer, edge);
    heard()?;
    Some((answer, at?))
}

/// One recognition, for the plan and for the song clock. `sample_end`: the playback position at the
/// end of the sample, and how long ago that was.
fn take_match(
    checks: &mut Checks,
    clock: &mut SongClock,
    now: f64,
    heard: &Recording,
    anchor: Option<Anchor>,
    sample_end: Option<(f64, f64)>,
) {
    // First whose song it is: nothing of the old one may stay, even when this answer has no
    // position.
    let same_song = clock.hears(heard);
    let place = anchor.map(|anchor| clock.observe(anchor));
    let ends_in =
        sample_end.and_then(|(end, ago)| clock.remaining(end).map(|left| (left - ago).max(0.0)));
    checks.matched(now, same_song, ends_in);
    checks.place(!matches!(place, Some(Outcome::Doubtful | Outcome::Lost)));
}

enum Listened {
    Match {
        found: radio::SongRecRecognition,
        timing: Option<PcmCaptureTiming>,
        captured_at: Instant,
    },
    NoMatch,
    Refused,
    Failed,
}

pub(crate) fn recognition_allowed(store: &Store) -> bool {
    store
        .get_json_preference("radioRecognitionEnabled.v1")
        .ok()
        .flatten()
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// Recognize the last seconds that were heard.
async fn listen(
    station: &RadioStation,
    generation: u64,
    tap: &Arc<PcmTap>,
    store: &Arc<Store>,
    cancel: watch::Receiver<bool>,
    window: f64,
) -> Listened {
    let path =
        std::env::temp_dir().join(format!("burrata-played-radio-{}.wav", uuid::Uuid::new_v4()));
    let cleanup = Arc::new(TemporaryPcmFile(path.clone()));
    let captured: Arc<Mutex<Option<(PcmCaptureTiming, Instant)>>> = Default::default();
    let capture = |seconds: f64| {
        let path = path.clone();
        let cleanup = cleanup.clone();
        let captured = captured.clone();
        let tap = tap.clone();
        let mut cancel = cancel.clone();
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
            while tap.available_seconds(generation) < seconds {
                if *cancel.borrow() {
                    return Err("Audio identification was cancelled".into());
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err("Not enough current audible PCM for identification".into());
                }
                tokio::select! {
                    _ = cancel.changed() => return Err("Audio identification was cancelled".into()),
                    _ = tokio::time::sleep(Duration::from_millis(25)) => {},
                }
            }
            tokio::task::spawn_blocking(move || {
                // The worker clone owns cleanup if this async future
                // is cancelled while capture_wav is still writing.
                let _cleanup = cleanup;
                let at = Instant::now();
                let timing = tap.capture_wav_with_timing(generation, &path, seconds)?;
                *captured.lock().unwrap_or_else(|e| e.into_inner()) = Some((timing, at));
                Ok(path)
            })
            .await
            .map_err(|error| format!("PCM capture worker stopped: {error}"))?
        }
    };
    let wanted = || recognition_allowed(store);
    match radio::recognize_played_samples_once(station, window, cancel.clone(), &wanted, capture)
        .await
    {
        Ok((Some(found), _)) => {
            let captured = *captured.lock().unwrap_or_else(|e| e.into_inner());
            Listened::Match {
                found,
                timing: captured.map(|(timing, _)| timing),
                captured_at: captured.map_or_else(Instant::now, |(_, at)| at),
            }
        }
        Ok((None, None)) => Listened::NoMatch,
        // Another recognition of this station is running or has just ended.
        Ok((None, Some(_))) => Listened::Failed,
        Err(_) if burrata_providers::recognition_pause::automatic_pause().is_some() => {
            Listened::Refused
        }
        Err(_) => Listened::Failed,
    }
}

/// The audible song keeps its name until the next planned look at the stream.
fn hold_name(checks: &Checks, station: &RadioStation, generation: u64, now: f64) -> Option<f64> {
    let until = checks.name_holds_until()?;
    radio::hold_played_radio_evidence(
        &station.id,
        generation,
        Duration::from_secs_f64((until - now).max(0.0)),
    );
    Some(until)
}

fn missed(checks: &mut Checks, clock: &mut SongClock, now: f64) {
    checks.no_match(now);
    if checks.name_holds_until().is_none() {
        clock.interrupted();
    }
}

fn expire_timing(clock: &mut SongClock, until: &mut Option<f64>, now: f64) {
    if until.is_some_and(|end| now >= end) {
        *until = None;
        clock.interrupted();
    }
}

// A quarantined tag must neither supply a countdown nor interrupt the audible song.
fn accepted_station_title(
    reported: Option<&RadioTrackMetadata>,
    current: Option<&RadioTrackMetadata>,
) -> Option<(String, String)> {
    let (reported, current) = reported.zip(current)?;
    radio::same_radio_airing(reported, current).then(|| names(current))
}

fn show_clock(
    events: &mpsc::UnboundedSender<RadioEvent>,
    generation: u64,
    clock: &SongClock,
    last: &mut Value,
    wanted: bool,
) {
    let value = if wanted { clock.to_json() } else { Value::Null };
    if *last != value {
        *last = value.clone();
        let _ = events.send(RadioEvent::SongClock {
            generation,
            clock: value,
        });
    }
}

fn names(track: &RadioTrackMetadata) -> (String, String) {
    (
        track.artist.trim().to_lowercase(),
        track.title.trim().to_lowercase(),
    )
}

fn cancelled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow()
}

const PCM_READY: Duration = Duration::from_secs(3);
const FIRST_REPORT: Duration = Duration::from_secs(8);

fn poll_interval(check_seconds: u8) -> Duration {
    if u64::from(check_seconds) < POLL_INTERVAL.as_secs() {
        FAST_POLL_INTERVAL
    } else {
        POLL_INTERVAL
    }
}

/// Radio Paradise supplies a live program countdown. A decreasing countdown is
/// fresh evidence for the same song; listening every 90 seconds could replace
/// station names with SongRec's alternate credits/version and create a second
/// history occurrence for the same audible song.
#[derive(Default)]
struct StationCountdown {
    pair: Option<(String, String)>,
    seconds_remaining: Option<u64>,
    advanced_at: Option<Instant>,
}
impl StationCountdown {
    /// Whether the station counts this song down.
    fn observe(
        &mut self,
        metadata: Option<&RadioTrackMetadata>,
        seconds_remaining: Option<u64>,
        now: Instant,
    ) -> bool {
        let pair = metadata.map(names);
        if self.pair != pair {
            *self = Self {
                pair,
                ..Self::default()
            };
        }
        if self.pair.is_none() {
            return false;
        }
        match seconds_remaining {
            Some(remaining) => {
                if self
                    .seconds_remaining
                    .map_or(remaining > 0, |previous| remaining < previous)
                {
                    self.advanced_at = Some(now);
                }
                self.seconds_remaining = Some(remaining);
            }
            None => {
                self.seconds_remaining = None;
                self.advanced_at = None;
            }
        }
        self.advanced_at
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(90))
    }
}

struct TemporaryPcmFile(std::path::PathBuf);

impl Drop for TemporaryPcmFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn valid_track(metadata: &RadioTrackMetadata) -> bool {
    !metadata.title.trim().is_empty()
}

#[derive(Default)]
struct MetadataTransitions {
    current: Option<RadioTrackMetadata>,
    occurrence: u64,
    // A plain fingerprint can settle under the station's more specific mix title.
    fingerprint: Option<RadioTrackMetadata>,
    boundary: Option<StationChange>,
    // Keep the provisional row identity even when the crossfade window expires.
    early_tag: Option<RadioTrackMetadata>,
}

struct StationChange {
    previous: RadioTrackMetadata,
    fingerprint: Option<RadioTrackMetadata>,
    tag: RadioTrackMetadata,
    heard_at: f64,
    confirmed: bool,
}

impl MetadataTransitions {
    fn seed(&mut self, metadata: Option<&RadioTrackMetadata>) {
        self.observe(metadata);
    }

    fn interrupted(&mut self, checks: &mut Checks, clock: &mut SongClock) {
        self.boundary = None;
        self.early_tag = None;
        self.fingerprint = None;
        checks.interrupted();
        clock.interrupted();
    }

    fn station_change(
        &mut self,
        next: Option<&RadioTrackMetadata>,
        at: f64,
        checks: &mut Checks,
        clock: &mut SongClock,
    ) -> bool {
        let Some((old, next)) = self.current.as_ref().zip(next) else {
            return false;
        };
        if radio::same_radio_airing(old, next) {
            return false;
        }
        self.boundary = Some(StationChange {
            previous: old.clone(),
            fingerprint: self.fingerprint.take().map(|mut fingerprint| {
                // Include IDs learned from station polls since the match.
                fingerprint.identifiers = old.identifiers.clone();
                fingerprint
            }),
            tag: next.clone(),
            heard_at: at,
            confirmed: false,
        });
        checks.station_title_changed(at);
        *clock = SongClock::default();
        true
    }

    fn recognized(
        &mut self,
        station: &str,
        generation: u64,
        shown: Option<&RadioTrackMetadata>,
        found: RadioTrackMetadata,
        sample_start: f64,
        now: f64,
        anchor: Option<Anchor>,
        sample_end: Option<(f64, f64)>,
        checks: &mut Checks,
        clock: &mut SongClock,
    ) -> Option<RadioTrackMetadata> {
        // Keep the earlier tag through one correction, until fresh evidence expires.
        if self
            .boundary
            .as_ref()
            .is_some_and(|change| sample_start >= change.heard_at + 45.0)
        {
            self.boundary = None;
        }
        let mut established = shown;
        if let Some(change) = &mut self.boundary {
            if radio::same_radio_airing(&change.previous, &found)
                || change
                    .fingerprint
                    .as_ref()
                    .is_some_and(|previous| radio::same_radio_airing(previous, &found))
            {
                // No evidence, position or catalog lookup from the outgoing tail.
                if change.confirmed || sample_start < change.heard_at + 6.0 {
                    checks.crossfade(now);
                    return None;
                }
                if self
                    .current
                    .as_ref()
                    .is_some_and(|old| radio::same_radio_airing(old, &change.tag))
                {
                    self.early_tag = Some(change.tag.clone());
                }
                established = Some(&change.previous);
            } else if radio::same_radio_airing(&change.tag, &found) {
                if !change.confirmed {
                    established = Some(&change.tag);
                }
                change.confirmed = true;
            }
        }
        let item =
            radio::adopt_identification(station, generation, established, Some(found.clone()))?;
        // Publish the clock under the stable display names only for equivalent recordings.
        let equivalent = radio::same_radio_airing(&item, &found);
        let display = if equivalent { &item } else { &found };
        let heard = Recording {
            artist: display.artist.clone(),
            title: display.title.clone(),
            duration: None,
            identifiers: display.identifiers.clone(),
        };
        if !equivalent {
            self.fingerprint = Some(found);
        } else if !self
            .current
            .as_ref()
            .is_some_and(|old| radio::same_radio_airing(old, &item))
        {
            self.fingerprint = None;
        }
        take_match(checks, clock, now, &heard, anchor, sample_end);
        Some(item)
    }

    /// Returns the row to write on a transition, reusing an early tag's key. Callers
    /// skip this while paused or buffering, so silence in the observation stream
    /// does not create an artificial expiry.
    fn observe(&mut self, metadata: Option<&RadioTrackMetadata>) -> Option<u64> {
        let Some(metadata) = metadata.filter(|item| valid_track(item)) else {
            // A metadata gap does not prove a song transition. Keep the last
            // identity so A -> gap -> A remains one occurrence.
            return None;
        };
        let same = self
            .current
            .as_ref()
            .is_some_and(|old| radio::same_radio_airing(old, metadata));
        let old = self.current.replace(metadata.clone());
        if same {
            return None;
        }
        if let Some(tag) = &self.early_tag {
            if old
                .as_ref()
                .is_some_and(|old| radio::same_radio_airing(old, tag))
            {
                // Recognition restored the outgoing song. Its row already exists.
                return None;
            }
            let confirmed = radio::same_radio_airing(metadata, tag);
            self.early_tag = None;
            if confirmed {
                return Some(self.occurrence);
            }
        }
        self.occurrence = self.occurrence.saturating_add(1);
        Some(self.occurrence)
    }
}

pub fn history_for_station(
    history: &PlaybackHistory,
    store: &Store,
    station: &RadioStation,
) -> Vec<Value> {
    history
        .search(
            store,
            PlaybackHistorySearchOptions {
                provider: Some("radio".into()),
                station_id: Some(station.id.clone()),
                limit: HISTORY_LIMIT as u32,
                ..PlaybackHistorySearchOptions::default()
            },
        )
        .map(|page| page.items)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.session_id,
                "track": entry.track,
                "playedAt": entry.played_at,
                "stationName": station.name,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str) -> RadioTrackMetadata {
        RadioTrackMetadata {
            identifiers: None,
            station_id: "test".into(),
            artist: artist.into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: "https://example.test/metadata".into(),
            observed_at: None,
            metadata_confidence: "station metadata".into(),
        }
    }

    #[test]
    fn late_duration_reaches_only_the_captured_observation() {
        use burrata_providers::radio::{auto_add_played_radio_track, set_radio_playlist_option};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("radio.sqlite");
        let store = crate::open_test_store(&path).unwrap();
        let station = radio::get_radio_stations_saved(&store).unwrap().remove(0);
        let target = set_radio_playlist_option(&store, &station.id, true, None)
            .unwrap()
            .collection_id
            .unwrap();
        let mut item = track("Artist", "Song");
        item.station_id = station.id.clone();
        item.identifiers = Some(serde_json::from_value(json!({"isrc":"GBABC2600001"})).unwrap());
        auto_add_played_radio_track(&store, &station, &item).unwrap();
        let mut other = item.clone();
        other.identifiers.as_mut().unwrap().isrc = Some("GBABC2600002".into());
        auto_add_played_radio_track(&store, &station, &other).unwrap();
        save_recognized_duration(&store, &station, &item, 213.0);
        drop(store);
        let store = crate::open_test_store(&path).unwrap();
        let rows = store.list_tracks("collection", Some(&target)).unwrap();
        assert_eq!(rows.len(), 2);
        for (metadata, expected) in [(&item, Some(213.0)), (&other, None)] {
            let mut song = radio::radio_song_track(&station, metadata);
            radio::key_broadcast(&mut song);
            assert_eq!(
                rows.iter()
                    .find(|row| row.id == song.id)
                    .unwrap()
                    .duration_seconds,
                expected
            );
        }
    }

    #[derive(Default)]
    struct Replay {
        station: String,
        transitions: MetadataTransitions,
        checks: Checks,
        clock: SongClock,
        shown: Option<RadioTrackMetadata>,
        writes: Vec<(u64, bool, RadioTrackMetadata)>,
    }

    impl Replay {
        fn new() -> Self {
            let mut replay = Self::default();
            replay.station = uuid::Uuid::new_v4().to_string();
            replay.checks.lyrics = true;
            replay
        }

        fn tag(&mut self, at: f64, tag: &RadioTrackMetadata) {
            self.shown =
                radio::reconcile_played_radio_metadata(&self.station, 1, Some(tag.clone()));
            self.checks.tagged = accepted_station_title(Some(tag), self.shown.as_ref()).is_some();
            if self.checks.tagged {
                self.transitions.station_change(
                    self.shown.as_ref(),
                    at,
                    &mut self.checks,
                    &mut self.clock,
                );
            }
            self.observe();
        }

        fn observe(&mut self) {
            let previous = self.transitions.occurrence;
            if let Some(id) = self.transitions.observe(self.shown.as_ref()) {
                self.writes
                    .push((id, id == previous, self.shown.clone().unwrap()));
            }
        }

        fn sample(&mut self, start: f64, answer: f64, song: &RadioTrackMetadata) {
            self.checks.tried(answer);
            let mut found = song.clone();
            found.metadata_confidence = "SongRec".into();
            if let Some(item) = self.transitions.recognized(
                &self.station,
                1,
                self.shown.as_ref(),
                found,
                start,
                answer,
                Some(Anchor {
                    stream: start,
                    song: 10.0,
                }),
                Some((start + 3.0, answer - start - 3.0)),
                &mut self.checks,
                &mut self.clock,
            ) {
                self.shown = Some(item);
                self.observe();
            }
        }

        fn song(&self) -> &RadioTrackMetadata {
            self.shown.as_ref().unwrap()
        }
    }

    #[test]
    fn mellow_history_from_143427_has_only_two_airings() {
        let mut r = Replay::new();
        let mut lp = track("The Dream Academy", "Life In a Northern Town (LP Version)");
        lp.artwork_url = Some("lp".into());
        let mut tag = track("The Dream Academy", "Life In A Northern Town");
        tag.artwork_url = Some("other".into());
        // UTC minutes and seconds, station polls interleaved with fingerprint answers.
        for (minute, second, poll) in [
            (34, 27, false),
            (34, 53, true),
            (34, 54, false),
            (35, 35, true),
            (36, 3, false),
            (36, 17, true),
            (36, 43, false),
            (36, 59, true),
            (37, 24, false),
            (37, 42, true),
            (38, 5, false),
        ] {
            let at = f64::from(minute * 60 + second);
            if poll {
                r.tag(at, &tag);
            } else {
                r.sample(at - 4.0, at, &lp);
            }
            assert_eq!(r.transitions.occurrence, 1);
            assert_eq!(r.song().title, lp.title);
            assert_eq!(r.song().artwork_url, lp.artwork_url);
        }
        let slow = track("Aukai", "Slow Sun (w/ Richard Houghten)");
        let at = 38.0 * 60.0 + 25.0;
        r.tag(at, &slow);
        r.checks.counted = true;
        assert!(r.clock.to_json().is_null());
        assert!(radio::reconcile_played_radio_metadata(&r.station, 1, None).is_none());
        r.sample(at, at + 4.0, &lp);
        assert_eq!(r.song(), &slow);
        assert!(r.clock.to_json().is_null());
        assert_eq!(r.checks.due(), Some(at + 12.0));
        r.checks.paused_until = at + 60.0;
        assert_eq!(r.checks.due(), Some(at + 60.0));
        r.checks.paused_until = 0.0;
        r.sample(
            at + 12.0,
            at + 16.0,
            &track("Aukai & Richard Houghten", "Slow Sun"),
        );
        assert_eq!(r.song().title, slow.title);
        assert_eq!(r.clock.to_json()["artist"], slow.artist);
        assert!(r.clock.position(at + 16.0).is_some());
        assert_eq!(r.transitions.occurrence, 2);
    }

    #[test]
    fn crossfade_uses_capture_even_when_answer_is_late_and_a_repeat_is_fresh() {
        let (a, b) = (track("Artist", "A"), track("Artist", "B"));
        let mut r = Replay::new();
        r.tag(0.0, &a);
        r.sample(2.0, 6.0, &a);
        r.tag(30.0, &b);
        r.sample(29.0, 55.0, &a);
        assert_eq!(r.song(), &b);
        assert!(r.clock.to_json().is_null());
        r.sample(65.0, 69.0, &b);
        r.tag(3600.0, &a);
        assert_eq!(r.transitions.occurrence, 3);
        assert!(r.clock.to_json().is_null());
        r.sample(3601.0, 3605.0, &a);
        assert!(r.clock.position(3605.0).is_some());
    }

    #[test]
    fn outgoing_plain_fingerprint_cannot_restore_a_qualified_mix() {
        let mut r = Replay::new();
        let mut mix = track("Artist", "A (Kascade mix)");
        mix.artwork_url = Some("old".into());
        let mut plain = track("Artist", "A");
        plain.artwork_url = Some("old".into());
        plain
            .identifiers
            .get_or_insert_with(Default::default)
            .shazam_id = Some("X".into());
        let b = track("Artist", "B");
        r.tag(0.0, &mix);
        r.sample(2.0, 6.0, &plain);
        assert_eq!(r.song().title, mix.title);
        assert_eq!(r.song().identifiers, plain.identifiers);
        // A subsequent qualified match doesn't invalidate the earlier plain alias.
        r.sample(14.0, 18.0, &mix);
        r.tag(30.0, &b);
        r.sample(29.0, 35.0, &plain);
        assert_eq!(r.song(), &b);
        assert!(r.clock.to_json().is_null());
        r.tag(36.0, &b);
        assert_eq!(r.song(), &b);
        assert_eq!(r.transitions.occurrence, 2);

        plain.identifiers.as_mut().unwrap().shazam_id = Some("Y".into());
        r.sample(33.0, 43.0, &plain);
        assert_eq!(r.song().identifiers, plain.identifiers);
        assert_eq!(r.transitions.occurrence, 3);
    }

    #[test]
    fn dotted_artist_initials_cannot_restore_the_outgoing_song() {
        for (tag, recognized, title) in [
            ("REM", "R.E.M.", "Losing My Religion"),
            ("B. B. King", "B.B. King", "The Thrill Is Gone"),
            ("B.B. King", "B. B. King", "The Thrill Is Gone"),
            ("B B King", "B. B. King", "The Thrill Is Gone"),
            ("B. B. King", "B B King", "The Thrill Is Gone"),
        ] {
            let mut r = Replay::new();
            let mut old = track(tag, title);
            old.artwork_url = Some("old-cover".into());
            let next = track("Artist", "B");
            r.tag(0.0, &old);
            r.tag(30.0, &next);
            old.artist = recognized.into();
            r.sample(29.0, 33.0, &old);
            assert_eq!(r.song(), &next);
            assert!(r.clock.to_json().is_null());
            r.tag(34.0, &next);
            assert_eq!(r.song(), &next);
            assert!(r.song().artwork_url.is_none());
            assert!(r.clock.to_json().is_null());
            assert_eq!(r.transitions.occurrence, 2);
        }
    }

    #[test]
    fn distinct_station_titles_survive_cached_audio_and_reach_history() {
        let dir = tempfile::tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let station: RadioStation = serde_json::from_value(json!({
            "id":"test", "name":"Test FM", "streamUrl":"https://radio.example/stream",
            "sourceUrl":"https://radio.example/"
        }))
        .unwrap();
        let mut r = Replay::new();
        for (index, title) in [
            "Prelude in C Major",
            "Prelude in C# Major",
            "Sun Rise",
            "Sunrise",
        ]
        .into_iter()
        .enumerate()
        {
            let mut song = track("Artist", title);
            let at = index as f64 * 60.0;
            r.tag(at, &song);
            assert_eq!(r.song(), &song);
            assert_eq!(r.transitions.occurrence, index as u64 + 1);
            assert!(history
                .record_radio_occurrence(
                    &store,
                    "session",
                    &format!("1:{}", r.transitions.occurrence),
                    "2026-10-14T10:03:00Z",
                    &station,
                    r.song(),
                )
                .unwrap());
            song.artwork_url = Some("cover".into());
            r.sample(at + 1.0, at + 5.0, &song);
            assert_eq!(r.song().artwork_url, song.artwork_url);
        }
        assert_eq!(history.list(10, 0).unwrap().len(), 4);
    }

    #[test]
    fn early_tags_can_be_corrected_once_even_if_frozen() {
        let (a, b) = (track("Artist", "A"), track("Artist", "B"));
        for lead in [5.0, 15.0, 40.0] {
            let mut r = Replay::new();
            r.tag(0.0, &a);
            r.tag(30.0, &b);
            r.sample(31.0, 34.0, &a);
            assert_eq!(r.song().title, "B");
            if lead > 5.0 {
                r.sample(39.0, 42.0, &a);
                r.tag(43.0, &b);
                assert_eq!(r.song().title, "A");
                r.tag(44.0, &track("Artist", "B (Album Version)"));
                assert_eq!(r.song().title, "A");
            }
            r.sample(35.0 + lead, 39.0 + lead, &b);
            if lead == 15.0 {
                // Once B is heard, another answer for A cannot undo that confirmation.
                r.sample(58.0, 62.0, &a);
                assert_eq!(r.song().title, "B");
            }
            r.tag(50.0 + lead, &b);
            assert_eq!(r.song().title, "B");
            assert_eq!(r.transitions.occurrence, 2);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("history.sqlite");
            let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
            let station: RadioStation = serde_json::from_value(json!({
                "id":"test", "name":"Test FM", "streamUrl":"https://radio.example/stream",
                "sourceUrl":"https://radio.example/"
            }))
            .unwrap();
            let history = PlaybackHistory::open(&path).unwrap();
            for (index, (id, correction, item)) in r.writes.iter().enumerate() {
                assert!(history
                    .write_radio_occurrence(
                        &store,
                        "session",
                        &format!("1:{id}"),
                        &format!("2026-10-14T10:0{index}:00Z"),
                        &station,
                        item,
                        *correction
                    )
                    .unwrap());
            }
            drop(history);
            let rows = PlaybackHistory::open(&path).unwrap().list(10, 0).unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].track.title, "B");
            assert_eq!(rows[1].track.title, "A");
            assert!(rows[0].played_at.starts_with(if lead > 5.0 {
                "2026-10-14T10:02"
            } else {
                "2026-10-14T10:01"
            }));
        }
    }

    #[test]
    fn versions_and_reconnect_do_not_share_timing_or_crossfade_evidence() {
        let mut r = Replay::new();
        let studio = track("Artist", "Song");
        let live = track("Artist", "Song (Live)");
        r.tag(0.0, &studio);
        r.sample(1.0, 5.0, &studio);
        r.tag(30.0, &live);
        assert_eq!(r.transitions.occurrence, 2);
        assert!(r.clock.to_json().is_null());
        r.sample(30.0, 34.0, &studio);
        assert!(r.clock.to_json().is_null());
        r.transitions.interrupted(&mut r.checks, &mut r.clock);
        assert!(r.transitions.boundary.is_none());
        r.sample(35.0, 39.0, &track("Artist", "Song (Acoustic)"));
        assert_eq!(r.transitions.occurrence, 3);
        assert_eq!(r.song().title, "Song (Acoustic)");
        r.transitions.interrupted(&mut r.checks, &mut r.clock);
        assert!(r.clock.position(40.0).is_none());
    }

    #[test]
    fn quarantined_opening_tag_cannot_trigger_a_station_change() {
        let station = "delayed-opening-tag";
        let song = track("Artist", "Song");
        radio::record_played_radio_identification(station, 1, Some(&song));
        let stale = track("Artist", "Previous");
        let current = radio::reconcile_played_radio_metadata(station, 1, Some(stale.clone()));
        assert_eq!(current.as_ref().map(names), Some(names(&song)));
        assert!(accepted_station_title(Some(&stale), current.as_ref()).is_none());
        let next = track("Artist", "Next");
        let current = radio::reconcile_played_radio_metadata(station, 1, Some(next.clone()));
        assert_eq!(
            accepted_station_title(Some(&next), current.as_ref()),
            Some(names(&next))
        );
    }

    #[test]
    fn timing_needs_fresh_evidence_after_misses_expiry_or_conflicting_station_versions() {
        let mut checks = Checks::default();
        let mut clock = SongClock::default();
        let song = Recording {
            artist: "Artist".into(),
            title: "Song".into(),
            duration: Some(180.0),
            identifiers: None,
        };
        let confirm = |checks: &mut Checks, clock: &mut SongClock, now: f64| {
            checks.tried(now);
            take_match(
                checks,
                clock,
                now,
                &song,
                Some(Anchor {
                    stream: now,
                    song: now,
                }),
                Some((now, 0.0)),
            );
            assert!(clock.position(now).is_some());
        };
        confirm(&mut checks, &mut clock, 3.0);
        for now in [30.0, 40.0, 50.0] {
            checks.tried(now);
            missed(&mut checks, &mut clock, now);
            assert_eq!(clock.position(now).is_some(), now < 50.0);
        }
        confirm(&mut checks, &mut clock, 60.0);
        let mut transitions = MetadataTransitions::default();
        transitions.seed(Some(&track("Artist", "Song (Live)")));
        assert!(transitions.station_change(
            Some(&track("Artist", "Song (Radio Edit)")),
            61.0,
            &mut checks,
            &mut clock
        ));
        assert!(clock.to_json()["clock"].is_null());
        confirm(&mut checks, &mut clock, 70.0);
        let mut until = checks.name_holds_until();
        checks.paused_until = 600.0;
        let deadline = until.unwrap();
        expire_timing(&mut clock, &mut until, deadline);
        assert!(clock.to_json()["clock"].is_null());
    }

    #[test]
    fn metadata_gaps_keep_occurrence_but_a_real_song_return_starts_another() {
        let song = track("Artist", "Song");
        let other = track("Artist", "Other");
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&song)), Some(1));
        assert_eq!(transitions.observe(Some(&song)), None);
        assert_eq!(transitions.observe(None), None);
        assert_eq!(transitions.observe(Some(&song)), None);
        assert_eq!(transitions.observe(Some(&other)), Some(2));
        assert_eq!(transitions.observe(Some(&song)), Some(3));
    }

    #[test]
    fn track_change_starts_new_occurrence_but_unobserved_pause_preserves_it() {
        let first = track("Artist", "First");
        let second = track("Artist", "Second");
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&first)), Some(1));
        // While paused/buffering the worker does not call observe.
        assert_eq!(transitions.observe(Some(&first)), None);
        assert_eq!(transitions.observe(Some(&second)), Some(2));
    }

    #[test]
    fn advancing_program_countdown_avoids_duplicate_fingerprint_occurrences() {
        let now = Instant::now();
        let song = track("Robert Plant", "All The King's Horses");
        let mut countdown = StationCountdown::default();
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&song)), Some(1));
        // A healthy station countdown stays fresh even on a long track. No
        // fingerprint alternate spelling replaces its reusable song identity.
        for poll in 0..12 {
            let at = now + Duration::from_secs(poll * 30);
            assert!(countdown.observe(Some(&song), Some(360 - poll * 30), at));
            assert_eq!(transitions.observe(Some(&song)), None);
        }
        let other = track("Neil Young", "Helpless");
        assert!(countdown.observe(Some(&other), Some(300), now + Duration::from_secs(360)));
        assert_eq!(transitions.observe(Some(&other)), Some(2));
        assert!(countdown.observe(Some(&song), Some(360), now + Duration::from_secs(660)));
        assert_eq!(transitions.observe(Some(&song)), Some(3));
    }

    #[test]
    fn stalled_or_missing_countdown_still_requests_bounded_audio_validation() {
        let now = Instant::now();
        let song = track("Artist", "Song");
        let mut countdown = StationCountdown::default();
        assert!(countdown.observe(Some(&song), Some(300), now));
        assert!(countdown.observe(Some(&song), Some(300), now + Duration::from_secs(89)));
        assert!(!countdown.observe(Some(&song), Some(300), now + Duration::from_secs(90)));
        assert!(!countdown.observe(Some(&song), Some(300), now + Duration::from_secs(180)));
        assert!(countdown.observe(Some(&song), Some(240), now + Duration::from_secs(181)));
        assert!(!countdown.observe(Some(&song), None, now + Duration::from_secs(182)));
        let mut fresh = StationCountdown::default();
        assert!(!fresh.observe(Some(&song), None, now));
        assert!(!fresh.observe(Some(&song), Some(0), now));
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_waits_for_its_sound_without_holding_up_anything_else() {
        let begin = tokio::time::Instant::now();
        let since = move || begin.elapsed().as_secs_f64();
        // A slow station answer (4 s) and a 10 s radio delay.
        let slow = || async {
            tokio::time::sleep(Duration::from_secs(4)).await;
            7
        };
        let mut report = std::pin::pin!(released_when_heard(slow(), || Some(since() >= 10.0)));
        let mut looks = 0;
        let value = loop {
            tokio::select! {
                value = &mut report => break value,
                _ = tokio::time::sleep(Duration::from_secs(3)) => looks += 1,
            }
        };
        assert_eq!((value.map(|v| v.0), looks), (Some(7), 3));
        assert!((10.0..10.2).contains(&since()));
        // The delay line went away (reconnect): the answer belongs to nothing that is heard.
        assert_eq!(released_when_heard(slow(), || None).await, None);
        // Paused: the sound is not heard, and the dropped question ends its task.
        let (alive, gone) = tokio::sync::oneshot::channel::<()>();
        let poll = StationPoll(tokio::spawn(async move {
            let _alive = alive;
            released_when_heard(std::future::pending(), || Some(false)).await
        }));
        tokio::task::yield_now().await;
        drop(poll);
        assert!(gone.await.is_err());
    }

    /// 1.8 % faster, 10 s radio delay, 250 ms output delay; a pause, a reconnect and a song change.
    #[test]
    fn lyrics_on_a_delayed_fast_station_stay_within_sixty_milliseconds() {
        const SPEED: f64 = 1.018;
        const RADIO_DELAY: f64 = 10.0;
        const OUTPUT_DELAY: f64 = 0.25;
        const LENGTHS: [f64; 3] = [240.0, 200.0, 220.0];
        // What the station sends at a moment: which song, and the place in it.
        let sent = |mut moment: f64| {
            for (index, length) in LENGTHS.iter().enumerate() {
                if moment < length / SPEED {
                    return (index, moment * SPEED);
                }
                moment -= length / SPEED;
            }
            unreachable!("the run is shorter")
        };
        let recording = |index: usize| Recording {
            artist: "Artist".into(),
            title: ["First", "Second", "Third"][index].into(),
            duration: None,
            identifiers: None,
        };
        let (mut checks, mut clock) = (Checks::default(), SongClock::default());
        (checks.interval, checks.lyrics) = (8.0, true);
        // `connected`: when this connection began; `heard`: its played seconds.
        let (mut connected, mut heard, mut since, mut now) = (20.0, 0.0, 0.0, 30.0);
        // An answer on its way: when, the song, its place, and where the sample ended.
        let mut answer: Option<(f64, usize, Anchor, f64)> = None;
        let (mut settled, mut worst, mut checked, mut noise) = (0, 0.0_f64, 0, 0.008);
        const STEP: f64 = 0.05;
        const EASED: f64 = 5.0;
        while now < 600.0 {
            now += STEP;
            let paused = (150.0..170.0).contains(&now);
            let reconnects = (330.0..330.0 + STEP).contains(&now);
            if reconnects {
                (connected, heard) = (now - RADIO_DELAY - 2.0, 0.0);
            }
            if paused || reconnects {
                // The worker's gap: a fresh three seconds are needed.
                checks.interrupted();
                clock.interrupted();
                (since, answer, settled) = (now, None, 0);
                assert!(clock.to_json()["clock"].is_null());
                if paused {
                    continue;
                }
            }
            heard += STEP;
            // The pause ends where it began: the delay line kept the sound.
            let moment = connected + heard;
            if let Some((at, index, anchor, end)) = answer.filter(|a| now >= a.0) {
                answer = None;
                let _ = at;
                take_match(
                    &mut checks,
                    &mut clock,
                    now,
                    &recording(index),
                    Some(anchor),
                    Some((end, heard - end)),
                );
                clock.set_duration(Some(LENGTHS[index]));
                checks.ends(clock.remaining(end).map(|left| now - (heard - end) + left));
                settled += 1;
            }
            if answer.is_none() && now - since >= 3.0 && checks.due().is_some_and(|due| now >= due)
            {
                checks.tried(now);
                let (index, song) = sent(moment - 3.0);
                if sent(moment).0 == index {
                    noise = -noise;
                    let anchor = Anchor {
                        stream: heard - 3.0,
                        song: song + noise,
                    };
                    answer = Some((now + 0.55, index, anchor, heard));
                } else {
                    checks.no_match(now);
                }
            }
            // The screen: its position less the output delay, which is what the ear hears.
            let ear = heard - OUTPUT_DELAY;
            let shown = clock.to_json();
            let Some(line) = shown["clock"].as_object() else {
                continue;
            };
            let of = |key: &str| line[key].as_f64().unwrap();
            let passed = ear - of("position");
            let place = of("songSeconds")
                + passed * of("speed")
                + of("easeSeconds") * (1.0 - passed / of("easeOver")).clamp(0.0, 1.0);
            let (index, truth) = sent(connected + ear);
            if shown["title"] != recording(index).title {
                // Only the old song's end is past: the screen highlights nothing then.
                assert!(
                    place > LENGTHS[index.saturating_sub(1)] - 0.1,
                    "a stale line at {now}"
                );
                settled = 0;
                continue;
            }
            // Settled: the third recognition, and its correction has glided away.
            if settled >= 3 && passed > EASED {
                worst = worst.max((place - truth).abs());
                checked += 1;
            }
        }

        assert!(checked > 3000, "{checked}");
        println!("worst after settling: {:.0} ms", worst * 1000.0);
        assert!(worst <= 0.06, "{worst}");
    }
}
