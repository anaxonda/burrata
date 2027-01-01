//! Native tuning of recent directory results. Only a completed host search
//! supplies addresses. A queue row is display data, never a stream grant.
use super::{PlaybackService, RadioStation, State, Track};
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

pub(super) fn temporary(track: &Track) -> bool {
    burrata_store::storage::is_temporary_station(&track.provenance)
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
    /// Bind retries to this exact occurrence, even if a later search or Save
    /// returns another address for the same station ID.
    pub(super) fn directory_source(&self, track: &Track) -> Result<ResolvedSource, String> {
        let (_, station) = self
            .directory_tune
            .as_ref()
            .filter(|(entry, station)| {
                self.entries.get(self.index) == Some(entry) && track == &display_track(station)
            })
            .ok_or(EXPIRED)?;
        Ok(ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: station.stream_url.clone(),
                headers: vec![],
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

    /// Whether a playback action would start, or go on with, the owner's temporary tune.
    pub(super) fn starts_temporary(&self, action: &str, command: &Value) -> bool {
        let at = |i: Option<usize>| i.and_then(|i| self.queue.get(i)).is_some_and(temporary);
        let number = |value: &Value| value.as_u64().map(|i| i as usize);
        let step = |direction| {
            super::queue_next(self.queue.len(), self.index, &self.repeat, direction, false)
        };
        match action {
            "resume" | "seek" => at(Some(self.index)),
            "select" => at(number(&command["index"])),
            "next" => at(step(1)),
            "previous" => at(step(-1)),
            // Removing the current row starts whatever takes its place.
            "remove" => number(&command["index"]) == Some(self.index) && at(Some(self.index + 1)),
            "remove_many" => command["indices"].as_array().is_some_and(|rows| {
                let gone = |i: usize| rows.iter().any(|row| number(row) == Some(i));
                gone(self.index) && (0..self.queue.len()).any(|i| !gone(i) && at(Some(i)))
            }),
            _ => false,
        }
    }

    /// For a party: whether the action would start, pause, skip or remove a temporary tune.
    /// A party leaves the owner's station alone.
    pub(super) fn touches_temporary(&self, action: &str, command: &Value) -> bool {
        let at = |i: usize| self.queue.get(i).is_some_and(temporary);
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
