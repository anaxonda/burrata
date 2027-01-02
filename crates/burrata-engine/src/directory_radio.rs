//! Native tuning of recent directory results. Only a completed host search
//! supplies addresses. A queue row is display data, never a stream grant.
use super::{PlaybackService, RadioStation, State, Store, Track};
use burrata_core::audio_source::{AudioSource, AudioSourceDecodePolicy, AudioSourceDecoderHint};
use burrata_providers::{
    playback_sources::{ResolvedSource, ResolvedSourceOrigin},
    radio::is_directory_station_id,
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MAX_RESULTS: usize = 1024;
/// One owner device's share, so that its searches cannot push another's results out.
const MAX_OWNER_RESULTS: usize = 256;
const TTL: Duration = Duration::from_secs(1800);
/// How long the owner may resume or retry a tune: a pause over lunch must not break it.
pub(super) const TUNE_LIFE: Duration = Duration::from_secs(12 * 60 * 60);
pub(super) const SEARCH_AGAIN: &str = "Search for this station again.";
const EXPIRED: &str = "This station result expired. Refresh Discover stations or search again.";

#[derive(Default)]
pub(super) struct Results(VecDeque<(Instant, String, RadioStation)>);

impl Results {
    fn remember<'a>(
        &mut self,
        owner: &str,
        rows: impl Iterator<Item = &'a RadioStation>,
        now: Instant,
    ) {
        self.0.retain(|(at, _, _)| now.duration_since(*at) < TTL);
        for row in rows {
            self.0
                .retain(|(_, user, existing)| user != owner || row.id != existing.id);
            if !is_directory_station_id(&row.id)
                || row.provider.as_deref() != Some("radio_browser")
                || row.is_custom
                || row.name.trim().is_empty()
                || row.name.contains("://")
                || row.stream_url.len() > 4096
            {
                continue;
            }
            let Ok(url) = url::Url::parse(&row.stream_url) else {
                continue;
            };
            if !crate::native_http::public_stream_url(&url) {
                continue;
            }
            // Keep only fields needed by the native reader and player.
            let station = RadioStation {
                id: row.id.clone(),
                name: row.name.clone(),
                stream_url: url.into(),
                source_url: String::new(),
                provider: row.provider.clone(),
                country: None,
                tags: None,
                homepage_url: None,
                favicon_url: None,
                bitrate_kbps: row.bitrate_kbps,
                codec: row.codec.clone(),
                language: None,
                is_custom: false,
            };
            self.0.push_back((now, owner.into(), station));
            let held = |user: &str| self.0.iter().filter(|row| row.1 == user).count();
            let over = if held(owner) > MAX_OWNER_RESULTS {
                Some(owner.to_owned())
            } else if self.0.len() > MAX_RESULTS {
                // Take from whoever holds the most.
                self.0
                    .iter()
                    .map(|row| row.1.clone())
                    .max_by_key(|user| held(user))
            } else {
                None
            };
            if let Some(at) = over.and_then(|over| self.0.iter().position(|row| row.1 == over)) {
                self.0.remove(at);
            }
        }
    }

    pub(super) fn station(
        &self,
        owner: &str,
        command: &Value,
        now: Instant,
    ) -> Result<RadioStation, String> {
        let id = command["stationId"].as_str().unwrap_or_default();
        if command["action"] != "play_directory_radio"
            || !is_directory_station_id(id)
            || command.as_object().is_none_or(|fields| fields.len() != 2)
        {
            return Err("Play a directory station by its public station ID only.".into());
        }
        self.0
            .iter()
            .rev()
            .find(|(at, user, row)| user == owner && row.id == id && now.duration_since(*at) < TTL)
            .map(|(_, _, row)| row.clone())
            .ok_or_else(|| EXPIRED.into())
    }
}

impl PlaybackService {
    pub fn remember_directory_radio<'a>(
        &self,
        owner: &str,
        rows: impl Iterator<Item = &'a RadioStation>,
    ) {
        if !burrata_store::storage::is_guest_call() {
            if let Ok(mut results) = self.inner.directory_radio.lock() {
                results.remember(owner, rows, Instant::now());
            }
        }
    }

    /// Called only by the owner branch of the playback command handler.
    pub async fn execute_directory_radio(
        &self,
        owner: String,
        command: Value,
    ) -> Result<Value, String> {
        if burrata_store::storage::is_guest_call() {
            return Err("Directory tuning requires the owner.".into());
        }
        self.execute_checked(command, None, None, None, Some(owner))
            .await
    }
}

/// The row left selected when `gone` rows are removed: the current one if it stays, else the
/// next one that does, else the one before. Positions are those before the removal.
pub(super) fn surviving_selection(
    len: usize,
    index: usize,
    gone: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    (index..len)
        .find(|&i| !gone(i))
        .or_else(|| (0..index.min(len)).rev().find(|&i| !gone(i)))
}

pub(super) fn temporary(track: &Track) -> bool {
    burrata_store::storage::is_temporary_station(&track.provenance)
}

/// A row that is a directory station the owner has not saved, by the station's identity, and
/// lacks the mark: a row a caller, an old file or another device wrote. The row the server made
/// for a tune carries the mark and is not one of these.
pub(super) fn unmarked_station(store: &Store, track: &Track) -> bool {
    track.id.starts_with("radio:rb:")
        && !temporary(track)
        && store.is_unsaved_station(&track.id).unwrap_or(true)
}

/// Before a queue is written out: gives such rows the mark, which every writer leaves out.
pub(super) fn mark_unsaved(store: &Store, state: &mut State) {
    let rows: Vec<usize> = (0..state.queue.len())
        .filter(|&i| unmarked_station(store, &state.queue[i]))
        .collect();
    for i in rows {
        let provenance = &mut state.queue[i].provenance;
        if !provenance.is_object() {
            *provenance = json!({});
        }
        provenance["temporaryRadio"] = json!(true);
    }
}

/// The row playback moves to when nobody pointed at it: a song ending, a failure, "pause after
/// this song" or preparing what comes next. Every such path asks here. A temporary station is
/// never moved to; only its owner's own choice starts it. Staying on the current row (repeat)
/// is not a move.
pub(super) fn next_on_its_own(state: &State, from: usize, mut ended: bool) -> Option<usize> {
    let mut at = from;
    for _ in 0..state.queue.len() {
        let next = super::queue_next(state.queue.len(), at, &state.repeat, 1, ended)?;
        if next == state.index || !state.unsaved(&state.queue[next]) {
            return Some(next);
        }
        (at, ended) = (next, false);
    }
    None
}

pub(super) fn display_track(station: &RadioStation) -> Track {
    Track {
        id: format!("radio:{}", station.id),
        provider: "radio".into(),
        provider_id: station.id.clone(),
        title: station.name.clone(),
        artist: "Internet radio".into(),
        provenance: json!({"stationId":station.id,"sourceKind":"radio","temporaryRadio":true}),
        ..Default::default()
    }
}

impl State {
    /// Whether the row is a directory station the owner has not saved: one made by a tune, or
    /// any other that is not among the saved ones now. Permission, selection, resuming and
    /// opening all ask this.
    pub(super) fn unsaved(&self, track: &Track) -> bool {
        temporary(track)
            || track.id.starts_with("radio:rb:")
                && self
                    .store
                    .as_deref()
                    // Without a store there is no telling, and silence is the safe answer.
                    .is_none_or(|store| unmarked_station(store, track))
    }

    pub(super) fn current_unsaved(&self) -> bool {
        self.track().is_some_and(|track| self.unsaved(track))
    }

    /// The owner asked to hear the current row. Called only once the command is accepted.
    pub(super) fn grant_current(&mut self) {
        self.play_intent = self.entries.get(self.index).cloned();
    }

    /// Whether the current row's source may be opened. A station that is not saved needs the
    /// owner's choice of exactly this occurrence, so a path that forgets to ask stays silent.
    pub(super) fn may_open(&mut self) -> bool {
        if !self.current_unsaved() {
            self.play_intent = None;
            return true;
        }
        self.play_intent.is_some() && self.play_intent.as_ref() == self.entries.get(self.index)
    }

    /// Bind retries to this exact occurrence, even if a later search or Save
    /// returns another address for the same station ID.
    pub(super) fn directory_source(
        &self,
        track: &Track,
        recovering: bool,
    ) -> Result<ResolvedSource, String> {
        let (_, station, expires) = self
            .directory_tune
            .as_ref()
            .filter(|(entry, station, _)| {
                self.entries.get(self.index) == Some(entry) && track == &display_track(station)
            })
            .ok_or(EXPIRED)?;
        if !recovering && Instant::now() >= *expires {
            return Err(SEARCH_AGAIN.into());
        }
        Ok(ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: station.stream_url.clone(),
                headers: vec![],
                // Its public-only rule is PublicDirectoryRadio, set below.
                transport: Default::default(),
                ffmpeg: Default::default(),
                cenc: None,
                decoder_hint: Some(AudioSourceDecoderHint {
                    decode_policy: AudioSourceDecodePolicy::PublicDirectoryRadio,
                    codec: None,
                    mime_type: None,
                    duration_seconds: None,
                    content_length: None,
                    has_video: false,
                    decoder_fingerprint: None,
                }),
            },
            candidate: None,
            quality: json!({"codec":station.codec,"bitrateKbps":station.bitrate_kbps}),
            station: Some(station.clone()),
            duration: None,
        })
    }

    /// The queue position, counted before the change, that a playback action starts, goes on
    /// with or, removing the current row, moves the selection to. The permission check and the
    /// action both ask here, so they cannot answer differently.
    pub(super) fn selection_after(&self, action: &str, command: &Value) -> Option<usize> {
        let number = |value: &Value| value.as_u64().map(|i| i as usize);
        let (len, index) = (self.queue.len(), self.index);
        let step = |direction| super::queue_next(len, index, &self.repeat, direction, false);
        let replaced = |gone: &dyn Fn(usize) -> bool| {
            gone(index)
                .then(|| surviving_selection(len, index, gone))
                .flatten()
        };
        match action {
            "resume" | "seek" => Some(index),
            "select" => number(&command["index"]),
            "next" => step(1),
            "previous" => step(-1),
            "remove" => replaced(&|i| number(&command["index"]) == Some(i)),
            "remove_many" => command["indices"]
                .as_array()
                .and_then(|rows| replaced(&|i| rows.iter().any(|row| number(row) == Some(i)))),
            _ => None,
        }
    }

    /// Whether the action would take up the owner's tune after its time. The station that is
    /// playing now has not been left.
    pub(super) fn tune_expired(&self, action: &str, command: &Value) -> bool {
        let Some((entry, _, expires)) = &self.directory_tune else {
            return false;
        };
        self.selection_after(action, command).is_some_and(|target| {
            self.entries.get(target) == Some(entry)
                && !(target == self.index && self.status == "playing")
                && Instant::now() >= *expires
        })
    }

    /// Whether a playback action would start, or go on with, the owner's temporary tune.
    pub(super) fn starts_temporary(&self, action: &str, command: &Value) -> bool {
        self.selection_after(action, command)
            .and_then(|i| self.queue.get(i))
            .is_some_and(|row| self.unsaved(row))
    }

    /// For a party: whether the action would start, pause, skip or remove a temporary tune.
    /// A party leaves the owner's station alone.
    pub(super) fn touches_temporary(&self, action: &str, command: &Value) -> bool {
        let at = |i: usize| self.queue.get(i).is_some_and(|row| self.unsaved(row));
        let number = |value: &Value| value.as_u64().map(|i| i as usize);
        self.starts_temporary(action, command)
            || match action {
                "pause" | "next" | "previous" | "stop" => at(self.index),
                "remove" => number(&command["index"]).is_some_and(at),
                "remove_many" => command["indices"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().filter_map(number).any(at)),
                _ => false,
            }
    }

    pub(super) fn checkpoint_session(&self) -> Value {
        // Occurrence IDs, not indexes, control restore. If a temporary tune is
        // selected, restore any remaining queue at the beginning, paused.
        let transient = self.track().is_some_and(temporary);
        let index = if transient {
            self.queue.iter().position(|row| !temporary(row))
        } else {
            Some(self.index)
        };
        json!({
            "index": if transient {0} else {self.index},
            "currentEntryId": index.and_then(|i| self.entries.get(i)),
            "queueRevision":self.queue_revision,"position":if transient {0.} else {self.position},
            "volume":self.volume,"repeat":self.repeat,"shuffle":self.shuffle,"finished":self.status=="ended",
        })
    }
}

#[cfg(test)]
#[path = "directory_radio_tests.rs"]
mod tests;
