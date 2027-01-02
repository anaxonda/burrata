//! Wire models shared by native playback and standalone matching.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub provider: String,
    pub provider_id: String,
    pub source_url: String,
    pub artist: String,
    pub title: String,
    pub version: Option<String>,
    pub album: Option<String>,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default)]
    pub recording_date: Option<String>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub track_total: Option<u32>,
    #[serde(default)]
    pub disc_number: Option<u32>,
    #[serde(default)]
    pub disc_total: Option<u32>,
    #[serde(default)]
    pub remixers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_range: Option<PlaybackRange>,
    pub label: Option<String>,
    pub genre: Option<String>,
    pub normalized_genre: Option<String>,
    pub duration_seconds: Option<f64>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub release_date: Option<String>,
    /// Preserve the raw legacy value: old listings may use non-string JSON here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_added: Option<serde_json::Value>,
    pub artwork_url: Option<String>,
    pub isrc: Option<String>,
    pub catalog_number: Option<String>,
    pub rank: Option<u32>,
    pub preview_url: Option<String>,
    pub favorite: bool,
    pub disposition: Option<String>,
    pub local_path: Option<String>,
    #[serde(default = "no_local_availability")]
    pub local_availability: String,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub provenance: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackRange {
    pub parent_track_id: String,
    pub chapter_id: String,
    pub source_url: String,
    pub start_time: f64,
    pub end_time: f64,
    pub parent_title: String,
    #[serde(default)]
    pub parent_duration_seconds: Option<f64>,
}

impl Track {
    /// Restore legacy download bounds without interpreting a chapter as its parent.
    pub fn hydrate_chapter_range_with(
        &mut self,
        on_mismatch: impl FnOnce(f64),
    ) -> Result<(), String> {
        const BOUNDS_TOLERANCE_SECONDS: f64 = 0.5;
        const PARENT_SLACK_SECONDS: f64 = 1.0;

        let chapter = &self.provenance["chapter"];
        let invalid = || "This chapter has no valid playback range".to_owned();
        let valid_bounds = |start: f64, end: f64, parent_duration: Option<f64>| {
            start.is_finite()
                && end.is_finite()
                && start >= 0.0
                && end > start
                && parent_duration.is_none_or(|length| {
                    length.is_finite() && length > 0.0 && end <= length + PARENT_SLACK_SECONDS
                })
        };
        let provenance_bounds = chapter["startSeconds"]
            .as_f64()
            .zip(chapter["endSeconds"].as_f64());
        if let Some(range) = self.playback_range.as_ref() {
            if self.provider != "chapter" && !chapter.is_object() {
                return Ok(());
            }
            if !valid_bounds(
                range.start_time,
                range.end_time,
                range.parent_duration_seconds,
            ) {
                return Err(invalid());
            }
            if provenance_bounds.is_some_and(|(start, end)| {
                (range.start_time - start).abs() > BOUNDS_TOLERANCE_SECONDS
                    || (range.end_time - end).abs() > BOUNDS_TOLERANCE_SECONDS
            }) {
                on_mismatch(BOUNDS_TOLERANCE_SECONDS);
            }
            self.duration_seconds = Some(range.end_time - range.start_time);
            return Ok(());
        }
        if !chapter.is_object() {
            return if self.provider == "chapter" {
                Err("This chapter has no playable range".into())
            } else {
                Ok(())
            };
        }
        let (start, end) = provenance_bounds.ok_or_else(invalid)?;
        let parent_duration = chapter["parentDurationSeconds"].as_f64();
        if !valid_bounds(start, end, parent_duration) {
            return Err(invalid());
        }
        let field = |name: &str| {
            chapter[name]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        };
        let split = self.provider_id.rsplit_once(':');
        let parent_id = field("parentTrackId")
            .or_else(|| split.map(|(parent, _)| parent))
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)?;
        let chapter_id = field("id")
            .or_else(|| split.map(|(_, id)| id))
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)?;
        if self.source_url.trim().is_empty() {
            return Err(invalid());
        }
        self.playback_range = Some(PlaybackRange {
            parent_track_id: parent_id.to_owned(),
            chapter_id: chapter_id.to_owned(),
            source_url: self.source_url.clone(),
            start_time: start,
            end_time: end,
            parent_title: field("parentTitle").unwrap_or_default().to_owned(),
            parent_duration_seconds: parent_duration,
        });
        self.duration_seconds = Some(end - start);
        Ok(())
    }
}

fn no_local_availability() -> String {
    "none".into()
}

#[cfg(test)]
mod date_added_compatibility_tests {
    use super::Track;
    use serde_json::{json, Value};

    #[test]
    fn date_added_round_trips_valid_and_invalid_legacy_json_without_string_errors() {
        let mut base = Track {
            id: "fixture:date-added".into(),
            provider: "fixture".into(),
            provider_id: "date-added".into(),
            source_url: String::new(),
            artist: "Artist".into(),
            title: "Title".into(),
            provenance: json!({"dateAdded":"2020-01-01"}),
            ..Track::default()
        };

        for value in [
            json!("2024-01-02T03:04:05Z"),
            json!(42),
            json!(false),
            json!({"legacy":"object"}),
            json!(["legacy", 1]),
        ] {
            base.date_added = Some(value.clone());
            let encoded = serde_json::to_vec(&base).unwrap();
            let decoded: Track = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(decoded.date_added, Some(value.clone()));
            let reencoded = serde_json::to_value(decoded).unwrap();
            assert_eq!(reencoded.get("dateAdded"), Some(&value));
        }
    }

    #[test]
    fn null_or_absent_date_added_stays_omitted_like_the_unknown_field_behavior() {
        let base = Track {
            id: "fixture:date-added-null".into(),
            provider: "fixture".into(),
            provider_id: "date-added-null".into(),
            source_url: String::new(),
            artist: "Artist".into(),
            title: "Title".into(),
            provenance: Value::Null,
            ..Track::default()
        };
        let mut raw = serde_json::to_value(&base).unwrap();
        raw["dateAdded"] = Value::Null;
        let decoded: Track = serde_json::from_value(raw).unwrap();
        assert_eq!(decoded.date_added, None);
        assert!(serde_json::to_value(decoded)
            .unwrap()
            .get("dateAdded")
            .is_none());
    }

    #[test]
    fn manual_date_added_override_survives_the_hydration_serialize_merge_deserialize_shape() {
        let provider = Track {
            id: "fixture:date-added-manual".into(),
            provider: "fixture".into(),
            provider_id: "date-added-manual".into(),
            source_url: String::new(),
            artist: "Artist".into(),
            title: "Title".into(),
            date_added: Some(json!("2020-01-01")),
            provenance: json!({"dateAdded":"2019-01-01"}),
            ..Track::default()
        };

        // hydrate serializes its decoded Track, merges manual top-level fields,
        // then deserializes. The additive field must survive all three steps.
        let mut merged = serde_json::to_value(&provider).unwrap();
        merged["dateAdded"] = json!(12345);
        let hydrated: Track = serde_json::from_value(merged).unwrap();
        assert_eq!(hydrated.date_added, Some(json!(12345)));
        let api_value = serde_json::to_value(hydrated).unwrap();
        assert_eq!(api_value["dateAdded"], 12345);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormat {
    pub id: String,
    pub codec: String,
    pub extension: String,
    pub bitrate: Option<f64>,
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub bit_depth: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    pub lossless: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchHints {
    pub snippet: Option<String>,
    pub tags: Vec<String>,
    pub year: Option<String>,
    pub version: Option<String>,
    pub album: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// Bounded search hints for AI only. Never expose on the wire or save with a job.
    #[serde(skip)]
    pub search_hints: Option<Box<SearchHints>>,
    /// In-process authorization to admit a suggested Soulseek file as a job.
    #[serde(skip)]
    pub soulseek_grant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_metadata: Option<serde_json::Value>,
    pub id: String,
    pub provider: String,
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration_seconds: Option<f64>,
    pub artwork_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapters: Option<Vec<Chapter>>,
    pub formats: Vec<AudioFormat>,
    pub permission: String,
    pub confidence: String,
    pub score: f64,
    pub reasons: Vec<String>,
    pub official: bool,
    /// Typed origin metadata for sources that do not have a public HTTP URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CandidateSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub id: String,
    pub title: String,
    #[serde(rename = "startTime")]
    pub start_seconds: f64,
    #[serde(rename = "endTime")]
    pub end_seconds: f64,
    pub confidence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_track: Option<Box<Track>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion_confidence: Option<String>,
}

/// yt-dlp synthesizes these labels when a source supplies no chapter name.
/// Literal titles such as "Untitled" and "Chapter 1" remain valid names.
pub fn is_placeholder_chapter_title(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    lower
        .strip_prefix("<untitled chapter ")
        .and_then(|value| value.strip_suffix('>'))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod chapter_title_tests {
    use super::is_placeholder_chapter_title;

    #[test]
    fn rejects_only_generated_untitled_chapter_labels() {
        for title in ["<Untitled Chapter 1>", " <untitled chapter 12> "] {
            assert!(is_placeholder_chapter_title(title));
        }
        for title in [
            "Untitled",
            "Chapter 1",
            "Opening",
            "<Untitled Chapter One>",
            "Song <Untitled Chapter 1>",
        ] {
            assert!(!is_placeholder_chapter_title(title), "{title}");
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CandidateSource {
    Soulseek {
        username: String,
        filename: String,
        size_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bitrate_kbps: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        batch_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transfer_id: Option<String>,
    },
}

#[cfg(test)]
mod wire_compatibility_tests {
    use super::Candidate;
    use serde_json::Value;

    #[test]
    fn candidate_chapter_origin_round_trip() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../fixtures/candidate-wire.json")).unwrap();
        assert_eq!(cases.len(), 8);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let decoded = serde_json::from_value::<Candidate>(case["input"].clone());
            if case["expectDecode"] == false {
                assert!(decoded.is_err(), "{name}: unexpected successful decode");
                continue;
            }
            let encoded =
                serde_json::to_value(decoded.unwrap_or_else(|error| panic!("{name}: {error}")))
                    .unwrap();
            for pointer in case["absent"].as_array().unwrap() {
                let pointer = pointer.as_str().unwrap();
                assert!(encoded.pointer(pointer).is_none(), "{name}: {pointer}");
            }
            for (pointer, expected) in case["equals"].as_object().unwrap() {
                assert_eq!(
                    encoded.pointer(pointer),
                    Some(expected),
                    "{name}: {pointer}"
                );
            }

            let reread: Candidate = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(serde_json::to_value(reread).unwrap(), encoded, "{name}");
        }
    }
}

#[cfg(test)]
mod download_layout_compatibility_tests {
    use super::{DownloadJob, DownloadLayout, Settings};

    #[test]
    fn fresh_settings_are_organized_but_legacy_settings_remain_flat() {
        assert!(!Settings::default().embed_lyrics_on_download);
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("embedLyricsOnDownload");
        assert!(
            !serde_json::from_value::<Settings>(old)
                .unwrap()
                .embed_lyrics_on_download
        );
        assert_eq!(
            Settings::default().download_layout,
            DownloadLayout::LidarrJellyfin
        );
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("downloadLayout");
        let legacy: Settings = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.download_layout, DownloadLayout::Flat);
        let mut future = serde_json::to_value(Settings::default()).unwrap();
        future["downloadLayout"] = serde_json::json!("futureOrganizedLayout");
        let future = Settings::from_persisted_value(future).unwrap();
        assert_eq!(future.download_layout, DownloadLayout::Flat);
        let mut artist_album = serde_json::to_value(Settings::default()).unwrap();
        artist_album["downloadLayout"] = serde_json::json!("artistAlbum");
        let migrated = Settings::from_persisted_value(artist_album).unwrap();
        assert_eq!(migrated.download_layout, DownloadLayout::LidarrJellyfin);
        for (wire, expected) in [
            ("flat", DownloadLayout::Flat),
            ("artistAlbum", DownloadLayout::ArtistAlbum),
            ("playlist", DownloadLayout::Playlist),
            ("lidarrJellyfin", DownloadLayout::LidarrJellyfin),
        ] {
            assert_eq!(
                serde_json::from_str::<DownloadLayout>(&format!("\"{wire}\"")).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn pre_layout_download_jobs_recover_with_flat_snapshot() {
        let mut value = serde_json::json!({
            "id":"legacy", "track":{}, "candidate":{}, "state":"queued",
            "progress":0.0, "error":null, "outputPath":null, "createdAt":"",
            "outputProfile":"source"
        });
        let track = super::Track {
            provenance: serde_json::json!({"downloadMatchingLevel":"exact","opaque":[42,null]}),
            ..super::Track::default()
        };
        value["track"] = serde_json::to_value(&track).unwrap();
        value["candidate"] = serde_json::to_value(super::Candidate::default()).unwrap();
        let job: DownloadJob = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(job.download_layout, DownloadLayout::Flat);
        assert_eq!(job.track.provenance, track.provenance);
        assert_eq!(
            serde_json::to_value(&job).unwrap()["track"]["provenance"],
            track.provenance
        );
        assert!(job.playlist_context.is_none());
        value["downloadLayout"] = serde_json::json!("futureOrganizedLayout");
        let future_job: DownloadJob = serde_json::from_value(value).unwrap();
        assert_eq!(future_job.id, job.id);
        assert_eq!(future_job.state, job.state);
        assert_eq!(future_job.download_layout, DownloadLayout::Flat);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRequest {
    pub track: Track,
    pub candidate: Candidate,
    pub format_id: Option<String>,
    pub output_profile: String,
    #[serde(default)]
    pub disposition: ReplacementDisposition,
    #[serde(default)]
    pub chapter_ids: Option<Vec<String>>,
    #[serde(default)]
    pub playlist_context: Option<DownloadPlaylistContext>,
}

/// How much audio the output device is asked to buffer. Automatic keeps local
/// outputs low-latency and requests a larger buffer for network/virtual sinks
/// (AirPlay bridges, null sinks captured by another process).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum OutputBufferMode {
    #[default]
    Automatic,
    Low,
    Large,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BeatDetectionMode {
    Off,
    Light,
    /// The model with less context: about half the memory, slightly less exact.
    Balanced,
    Accurate,
}

impl BeatDetectionMode {
    /// Model frames of context for whole songs. None when the mode does not use the model.
    pub fn model_context(self) -> Option<usize> {
        match self {
            Self::Off | Self::Light => None,
            Self::Balanced => Some(600),
            Self::Accurate => Some(1000),
        }
    }
}

impl Default for BeatDetectionMode {
    /// Accurate on computers, balanced on phones.
    fn default() -> Self {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            Self::Balanced
        } else {
            Self::Accurate
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DownloadLayout {
    ArtistAlbum,
    Playlist,
    LidarrJellyfin,
    #[serde(other)]
    Flat,
}

impl Default for DownloadLayout {
    fn default() -> Self {
        Self::Flat
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPlaylistContext {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SoulseekProgress {
    pub bytes_received: u64,
    #[serde(default)]
    pub last_progress_at: Option<String>,
    pub speed_bytes_per_second: f64,
    pub queue_position: Option<u64>,
    pub queue_checked_at: Option<String>,
    pub queue_error: Option<String>,
    pub attempts: u64,
    pub next_attempt_at: Option<String>,
    pub daemon_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadJob {
    #[serde(default)]
    pub flexible_matching: crate::recording_match::FlexibleMatchingOptions,
    pub id: String,
    pub track: Track,
    pub candidate: Candidate,
    pub state: String,
    pub progress: f64,
    pub error: Option<String>,
    pub output_path: Option<String>,
    pub created_at: String,
    pub output_profile: String,
    #[serde(default)]
    pub disposition: ReplacementDisposition,
    #[serde(default)]
    pub format_id: Option<String>,
    #[serde(default)]
    pub chapter_ids: Option<Vec<String>>,
    #[serde(default)]
    pub soulseek: Option<SoulseekProgress>,
    #[serde(default)]
    pub download_layout: DownloadLayout,
    #[serde(default)]
    pub playlist_context: Option<DownloadPlaylistContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub track_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ArtistLinkingPreset {
    Strict,
    #[default]
    Balanced,
    Relaxed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ArtistLinkingSettings {
    #[serde(default)]
    pub preset: ArtistLinkingPreset,
    #[serde(default)]
    pub min_shared_releases: Option<u8>,
    #[serde(default)]
    pub min_shared_tracks: Option<u8>,
    #[serde(default)]
    pub allow_unique_name: Option<bool>,
    #[serde(default)]
    pub distinctive_min_words: Option<u8>,
    #[serde(default)]
    pub distinctive_min_letters: Option<u8>,
    #[serde(default)]
    pub auto_unlink_on_contradiction: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveArtistLinkingRules {
    pub preset: ArtistLinkingPreset,
    pub min_shared_releases: u8,
    pub min_shared_tracks: u8,
    pub allow_unique_name: bool,
    /// Link artists whose names differ (other script, no alias) by matching releases alone.
    pub allow_name_independent: bool,
    pub release_title_minima: (u8, u8),
    pub track_title_minima: (u8, u8),
    pub unique_min_words: u8,
    pub unique_min_letters: u8,
    pub auto_unlink_on_contradiction: bool,
}

impl ArtistLinkingSettings {
    pub fn for_preset(preset: ArtistLinkingPreset) -> Self {
        Self {
            preset,
            ..Self::default()
        }
    }

    pub fn effective_rules(&self) -> EffectiveArtistLinkingRules {
        let (min_releases, min_tracks, allow_unique, min_words, min_letters, unique_letters) =
            match self.preset {
                ArtistLinkingPreset::Strict => (2u8, 3u8, false, 2u8, 6u8, 8u8),
                ArtistLinkingPreset::Balanced => (1u8, 2u8, true, 2u8, 6u8, 8u8),
                ArtistLinkingPreset::Relaxed => (1u8, 2u8, true, 1u8, 1u8, 6u8),
            };
        EffectiveArtistLinkingRules {
            preset: self.preset,
            min_shared_releases: self.min_shared_releases.unwrap_or(min_releases).min(3),
            min_shared_tracks: self.min_shared_tracks.unwrap_or(min_tracks).min(5),
            allow_unique_name: self.allow_unique_name.unwrap_or(allow_unique),
            allow_name_independent: self.preset != ArtistLinkingPreset::Strict,
            release_title_minima: (
                self.distinctive_min_words.unwrap_or(min_words).clamp(1, 6),
                self.distinctive_min_letters
                    .unwrap_or(min_letters)
                    .clamp(1, 20),
            ),
            track_title_minima: (
                self.distinctive_min_words.unwrap_or(2).clamp(1, 6),
                self.distinctive_min_letters.unwrap_or(6).clamp(1, 20),
            ),
            unique_min_words: 2,
            unique_min_letters: unique_letters,
            auto_unlink_on_contradiction: self.auto_unlink_on_contradiction.unwrap_or(true),
        }
    }

    pub fn cache_signature(&self) -> String {
        let r = self.effective_rules();
        format!(
            "{:?}:r{}:t{}:u{}:rw{}:rl{}:tw{}:tl{}:ul{}:c{}",
            r.preset,
            r.min_shared_releases,
            r.min_shared_tracks,
            u8::from(r.allow_unique_name),
            r.release_title_minima.0,
            r.release_title_minima.1,
            r.track_title_minima.0,
            r.track_title_minima.1,
            r.unique_min_letters,
            u8::from(r.auto_unlink_on_contradiction)
        )
    }
}

/// "Start AI matching": when the AI is asked about a song.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AskAi {
    /// As soon as the first search results show nothing that could fit.
    #[default]
    AsNeeded,
    /// After `ask_after_seconds` without a verified match.
    AfterSeconds,
    /// Only when the rules have refused everything.
    OnlyWhenNothingMatches,
}

/// "Ask AI when a song isn't found": when the AI may be asked, and when its choice may play.
/// Seconds count from pressing play.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiMatchingSettings {
    pub enabled: bool,
    pub ask: AskAi,
    /// Counts with [`AskAi::AfterSeconds`] only.
    pub ask_after_seconds: u8,
    /// Seconds before a choice the rules cannot verify may start while the search is running.
    pub play_after_seconds: u8,
}

impl Default for AiMatchingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ask: AskAi::AsNeeded,
            ask_after_seconds: 8,
            play_after_seconds: 10,
        }
    }
}

impl AiMatchingSettings {
    /// A search ends after at most 30 seconds; an answer and the start of its song need five.
    pub const MAX_SECONDS: u8 = 25;

    pub fn validate(&self) -> Result<(), String> {
        let allowed = 1..=Self::MAX_SECONDS;
        if !allowed.contains(&self.ask_after_seconds) || !allowed.contains(&self.play_after_seconds)
        {
            return Err(format!(
                "AI matching times are whole seconds from 1 to {}",
                Self::MAX_SECONDS
            ));
        }
        if self.ask == AskAi::AfterSeconds && self.play_after_seconds < self.ask_after_seconds {
            return Err("An AI match can't play before AI matching starts".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod ai_matching_tests {
    use super::{AiMatchingSettings, AskAi};

    #[test]
    fn times_are_whole_seconds_that_can_take_effect() {
        let valid = |ask, ask_after_seconds, play_after_seconds| {
            AiMatchingSettings {
                enabled: true,
                ask,
                ask_after_seconds,
                play_after_seconds,
            }
            .validate()
            .is_ok()
        };
        assert!(AiMatchingSettings::default().validate().is_ok());
        assert!(valid(AskAi::AfterSeconds, 1, 1));
        assert!(valid(AskAi::AfterSeconds, 25, 25));
        assert!(!valid(AskAi::AfterSeconds, 0, 10));
        assert!(!valid(AskAi::AfterSeconds, 8, 26));
        assert!(!valid(AskAi::AfterSeconds, 12, 10));
        // Without a set time the second number alone counts.
        assert!(valid(AskAi::AsNeeded, 12, 3));
        assert!(valid(AskAi::OnlyWhenNothingMatches, 12, 3));
        assert!(!valid(AskAi::AsNeeded, 8, 0));
    }

    #[test]
    fn missing_times_get_their_defaults() {
        let read = |text| serde_json::from_str::<AiMatchingSettings>(text);
        assert_eq!(read("{}").unwrap(), AiMatchingSettings::default());
        let set = read(r#"{"enabled":true,"ask":"afterSeconds","askAfterSeconds":3}"#).unwrap();
        assert_eq!((set.ask, set.ask_after_seconds), (AskAi::AfterSeconds, 3));
        assert_eq!(set.play_after_seconds, 10);
        assert!(read(r#"{"askAfterSeconds":-1}"#).is_err());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub music_directory: String,
    /// Closing the desktop window leaves playing music going.
    #[serde(default)]
    pub keep_playing_when_closed: bool,
    #[serde(default)]
    pub download_layout: DownloadLayout,
    #[serde(default)]
    pub embed_lyrics_on_download: bool,
    pub auto_preview: bool,
    #[serde(default)]
    pub play_radio_on_click: bool,
    #[serde(default)]
    pub playback_diagnostics_enabled: bool,
    #[serde(default)]
    pub live_bpm_enabled: bool,
    #[serde(default)]
    pub live_key_enabled: bool,
    /// Beat analysis for pulse, beat grid and effects. Kept per device (it
    /// depends on the processor), so it is neither synced nor backed up.
    #[serde(default, deserialize_with = "deserialize_beat_detection_mode")]
    pub beat_detection_mode: BeatDetectionMode,
    /// Decode downloaded stream audio ahead of playback to build the waveform and
    /// beat grid early. Only runs while a waveform or beat view is open.
    #[serde(default = "default_analyze_streams_ahead")]
    pub analyze_streams_ahead: bool,
    #[serde(default, deserialize_with = "deserialize_radio_delay")]
    pub radio_beat_delay_seconds: u8,
    /// How often a playing station is checked while its song is unknown or due to end.
    #[serde(
        default = "default_radio_check_seconds",
        deserialize_with = "deserialize_radio_check_seconds"
    )]
    pub radio_check_seconds: u8,
    /// How long automatic song recognition stops after the service refused.
    #[serde(
        default = "default_recognition_pause_minutes",
        deserialize_with = "deserialize_recognition_pause_minutes"
    )]
    pub recognition_pause_minutes: u8,
    /// Follow synced lyrics on radio with the position from song recognition.
    #[serde(default)]
    pub radio_lyrics_timing: bool,
    /// Strict ("balanced") or Flexible. A stored "exact" from older
    /// versions loads as Strict; a profile without the key keeps Strict.
    #[serde(
        default = "default_matching_level",
        deserialize_with = "deserialize_user_matching_level"
    )]
    pub matching_level: crate::recording_match::MatchLevel,
    #[serde(default)]
    pub flexible_matching: crate::recording_match::FlexibleMatchingOptions,
    #[serde(default)]
    pub flexible_matching_notice_pending: bool,
    #[serde(default)]
    pub if_exact_recording_not_found: crate::match_policy::IfExactNotFound,
    /// Ask the connected AI service when the matching rules find no source. Off by default and
    /// kept on this device: neither synced nor backed up, because it sends data to that service.
    #[serde(default)]
    pub ai_matching: AiMatchingSettings,
    #[serde(default)]
    pub crossfade_enabled: bool,
    #[serde(default)]
    pub soft_next_enabled: bool,
    #[serde(default)]
    pub soft_track_selection_enabled: bool,
    #[serde(default = "default_crossfade_seconds")]
    pub crossfade_seconds: u8,
    /// A press on pause fades the song out first.
    #[serde(default)]
    pub fade_on_pause: bool,
    /// How long "Fade out and pause" takes.
    #[serde(default = "default_fade_pause_seconds")]
    pub fade_pause_seconds: u8,
    /// Separate consent for staged weak-metadata audio verification.
    #[serde(default)]
    pub download_audio_verification_enabled: bool,
    /// Keep older copies of mirrored playlists so a change can be undone. When off, only the
    /// newest copy of each playlist is kept.
    #[serde(default = "default_true")]
    pub playlist_snapshot_history: bool,
    /// How many copies of each mirrored playlist to keep (1-100).
    #[serde(default = "default_playlist_snapshot_keep")]
    pub playlist_snapshot_keep: u8,
    #[serde(default)]
    pub pause_on_source_open: bool,
    #[serde(default)]
    pub source_open_at_position: bool,
    /// The person's saved Now Playing display presets (JSON text, `{"v":1,"presets":[...]}`), shared by every linked device.
    /// The active preset stays per device (local storage). Parsed and validated by the UI; the engine only carries it.
    #[serde(default)]
    pub np_display_presets: String,
    pub preview_delay_ms: u32,
    #[serde(default = "default_playback_startup_timeout_seconds")]
    pub playback_startup_timeout_seconds: u32,
    /// Version of the startup-timeout default. Rows without it (0) still carry
    /// the old 20 s default; the store migrates an untouched 20 to 30 once.
    #[serde(default)]
    pub playback_startup_timeout_version: u8,
    pub theme: String,
    #[serde(default = "default_true")]
    pub show_provider_counts: bool,
    /// Library track list shows one row per duplicate group (same artist, base
    /// title and version tags), preferring rows that carry a duration.
    #[serde(default)]
    pub hide_library_duplicates: bool,
    #[serde(default = "default_true")]
    pub search_suggestions_enabled: bool,
    #[serde(default)]
    pub show_library_catalog_filter: bool,
    #[serde(default)]
    pub mark_missing_downloads: bool,
    /// Mark saved radio songs that could not be played with "Needs a source". Off by default.
    #[serde(default)]
    pub mark_unplayable_radio_songs: bool,
    #[serde(
        default = "default_true",
        deserialize_with = "deserialize_default_true"
    )]
    pub group_unspecified_release_types: bool,
    /// Preferred order of artist biography sources; the first with text wins.
    #[serde(default = "default_artist_biography_source_order")]
    pub artist_biography_source_order: Vec<String>,
    /// Preferred order of artist photo sources; the first with a photo wins.
    #[serde(default = "default_artist_image_source_order")]
    pub artist_image_source_order: Vec<String>,
    pub yt_dlp_path: String,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub js_runtime_path: String,
    #[serde(default = "default_download_source")]
    pub preferred_download_source: String,
    #[serde(default = "default_stream_source")]
    pub preferred_streaming_source: String,
    #[serde(default)]
    pub override_playlist_track_urls: bool,
    #[serde(default = "default_true")]
    pub streaming_fallback_enabled: bool,
    #[serde(default = "default_streaming_fallback_delay")]
    pub streaming_fallback_delay_ms: u32,
    #[serde(default = "default_streaming_fallbacks")]
    pub streaming_fallback_sources: Vec<String>,
    /// Distinguishes the unified ordered provider list from legacy settings,
    /// where Bandcamp had a separate enable switch.
    #[serde(default)]
    pub streaming_fallback_policy_version: u8,
    #[serde(default = "default_true")]
    pub bandcamp_fallback_enabled: bool,
    /// Use Monochrome's lossless resolver (needs a one-time human check in the
    /// desktop app). Off until the user enables it.
    #[serde(default)]
    pub monochrome_lossless_enabled: bool,
    /// Streaming quality: best, lossless max, high, data saver.
    #[serde(default)]
    pub streaming_quality: crate::audio_quality::StreamingQuality,
    /// Separate choice used on mobile data (Android); `None` means the same as `streamingQuality`.
    #[serde(default)]
    pub streaming_quality_mobile: Option<crate::audio_quality::StreamingQuality>,
    /// What to do when a source cannot deliver the wanted quality.
    #[serde(default)]
    pub streaming_quality_fallback: crate::audio_quality::QualityFallback,
    /// Largest hi-res format to request or accept.
    #[serde(default)]
    pub hi_res_cap: crate::audio_quality::HiResCap,
    /// Output buffer size policy. Device-specific: not synced or backed up.
    #[serde(default)]
    pub output_buffer: OutputBufferMode,
    /// Play the owner's library copy (local file or media server) instead of
    /// a stream or video of the same recording.
    #[serde(default = "default_true")]
    pub prefer_library_copy: bool,
    /// Quality condition for the library copy: "any", "preferLossless" or "losslessOnly".
    #[serde(default = "default_library_copy_quality")]
    pub library_copy_quality: String,
    #[serde(default = "default_true")]
    pub background_source_preparation: bool,
    /// Map a request's album once to its YouTube Music album so each track
    /// plays from its exact album-audio video without per-track matching.
    #[serde(default = "default_true")]
    pub album_youtube_music_linking: bool,
    /// How far the lengths of a YouTube playlist may be off its album.
    #[serde(default, deserialize_with = "deserialize_album_playlist_lengths")]
    pub album_playlist_lengths: crate::album_alignment::AlbumLengthTolerance,
    #[serde(default)]
    pub download_fallback_enabled: bool,
    #[serde(default = "default_download_fallbacks")]
    pub download_fallback_sources: Vec<String>,
    #[serde(default)]
    pub download_fallback_allow_lossy: bool,
    #[serde(default)]
    pub soulseek_wait_for_source: bool,
    /// Pick the best-scoring download source without asking (clients show a
    /// chooser when this is off). Used by UIs and by `auto` downloads.
    #[serde(default)]
    pub auto_pick_download_source: bool,
    #[serde(default)]
    pub soulseek_lossless_upgrades: bool,
    #[serde(default)]
    pub playlist_directories: Vec<String>,
    /// Automatically reconcile local M3U playlist, Favorites, and history mirrors.
    #[serde(default = "default_true")]
    pub playlist_mirroring_enabled: bool,
    /// Destination music root as a file URL when the files are on another machine.
    #[serde(default)]
    pub dj_xml_target_music_root: String,
    /// Show the compact playback bar in the main application shell (on by default).
    #[serde(default = "default_true")]
    pub compact_playback_bar: bool,
    /// Id of the granted folder (Android) that receives copies of the managed playlist files; empty when none.
    #[serde(default)]
    pub playlist_folder_id: String,
    /// Version of the compact-bar default. Rows without it (0) predate the
    /// on-by-default decision; the store turns the bar on for them once.
    #[serde(default)]
    pub compact_playback_bar_version: u8,
    /// Automatic artist-identity linking rules (Strict, Balanced, Relaxed).
    #[serde(default)]
    pub artist_linking: ArtistLinkingSettings,
    /// Finished downloads leave the Downloads list after this many days: 1, 7
    /// (default), 30, or 0 for never. Only the list entry goes; files and
    /// library records stay. Every device and server keeps its own.
    #[serde(default = "default_download_clear_finished_days")]
    pub download_clear_finished_days: u32,
}
/// Days a finished download stays in the list by default.
pub const DOWNLOAD_CLEAR_FINISHED_DAYS_DEFAULT: u32 = 7;
fn default_download_clear_finished_days() -> u32 {
    DOWNLOAD_CLEAR_FINISHED_DAYS_DEFAULT
}
fn default_playback_startup_timeout_seconds() -> u32 {
    30
}
/// Current version of the startup-timeout default (30 s).
pub const PLAYBACK_STARTUP_TIMEOUT_VERSION: u8 = 1;
/// Current version of the compact playback bar default (on).
pub const COMPACT_PLAYBACK_BAR_VERSION: u8 = 1;
fn default_crossfade_seconds() -> u8 {
    5
}
fn default_fade_pause_seconds() -> u8 {
    3
}
fn deserialize_radio_delay<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(match serde_json::Value::deserialize(d)?.as_u64() {
        Some(n @ (5 | 10)) => n as u8,
        _ => 0,
    })
}

fn default_radio_check_seconds() -> u8 {
    30
}
fn deserialize_radio_check_seconds<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(match serde_json::Value::deserialize(d)?.as_u64() {
        Some(n @ (8 | 15 | 30)) => n as u8,
        _ => default_radio_check_seconds(),
    })
}
fn default_recognition_pause_minutes() -> u8 {
    5
}
fn deserialize_recognition_pause_minutes<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<u8, D::Error> {
    Ok(match serde_json::Value::deserialize(d)?.as_u64() {
        Some(n @ (1 | 5 | 15 | 30)) => n as u8,
        _ => default_recognition_pause_minutes(),
    })
}

/// A mode stored by a newer version must not make every setting unreadable.
fn deserialize_beat_detection_mode<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BeatDetectionMode, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// As above: an unknown choice reads as Normal.
fn deserialize_album_playlist_lengths<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<crate::album_alignment::AlbumLengthTolerance, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

fn default_analyze_streams_ahead() -> bool {
    true
}

/// Existing profiles that never stored a level keep Strict.
fn default_matching_level() -> crate::recording_match::MatchLevel {
    crate::recording_match::MatchLevel::Balanced
}
/// New profiles start in Flexible.
fn new_profile_matching_level() -> crate::recording_match::MatchLevel {
    crate::recording_match::MatchLevel::Flexible
}
fn deserialize_user_matching_level<'de, D>(
    deserializer: D,
) -> Result<crate::recording_match::MatchLevel, D::Error>
where
    D: serde::Deserializer<'de>,
{
    crate::recording_match::MatchLevel::deserialize(deserializer).map(|level| level.user_mode())
}
impl Settings {
    /// The retention choices of the Downloads list: 0 (never), 1, 7 or 30 days.
    pub fn validate_download_clear_finished_days(&self) -> Result<(), String> {
        if matches!(self.download_clear_finished_days, 0 | 1 | 7 | 30) {
            Ok(())
        } else {
            Err("Clear finished downloads after 1, 7 or 30 days, or never".into())
        }
    }
    pub fn from_persisted_value(mut value: serde_json::Value) -> Result<Self, String> {
        inherit_live_key_setting(&mut value);
        let legacy_flexible = value.get("flexibleMatching").is_none()
            && value.get("matchingLevel").and_then(|v| v.as_str()) == Some("flexible");
        let mut settings: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if legacy_flexible {
            settings.flexible_matching_notice_pending = true;
        }
        // "Other performances by the same artist" is now
        // `if_exact_recording_not_found`, which plays one by default and only
        // after the exact search.
        settings.flexible_matching.allow_other_performances = false;
        // Migrate the legacy `"artistAlbum"` selection into `"lidarrJellyfin"`
        // (see the reader table in backup_state). Pre-0.1.66 rows that
        // omitted `downloadLayout` altogether continue defaulting to `Flat`.
        if settings.download_layout == DownloadLayout::ArtistAlbum {
            settings.download_layout = DownloadLayout::LidarrJellyfin;
        }
        Ok(settings)
    }
    /// One-time move of the old 20 s default to 30 s. An explicit 30 or 45
    /// choice is kept; returns true when the row changed.
    pub fn migrate_playback_startup_timeout(&mut self) -> bool {
        if self.playback_startup_timeout_version >= PLAYBACK_STARTUP_TIMEOUT_VERSION {
            return false;
        }
        if self.playback_startup_timeout_seconds == 20 {
            self.playback_startup_timeout_seconds = 30;
        }
        self.playback_startup_timeout_version = PLAYBACK_STARTUP_TIMEOUT_VERSION;
        true
    }
    /// One-time move to the compact playback bar default (on). A stored value
    /// cannot tell "never set" from "turned off", so rows without the version
    /// are switched on once; a later deliberate off is kept. Returns true when
    /// the row changed.
    pub fn migrate_compact_playback_bar(&mut self) -> bool {
        if self.compact_playback_bar_version >= COMPACT_PLAYBACK_BAR_VERSION {
            return false;
        }
        self.compact_playback_bar = true;
        self.compact_playback_bar_version = COMPACT_PLAYBACK_BAR_VERSION;
        true
    }
    pub fn validate_playback_preferences(&self) -> Result<(), String> {
        if !(1..=12).contains(&self.crossfade_seconds) {
            return Err("Crossfade overlap must be between 1 and 12 seconds".into());
        }
        if ![1, 3, 5, 10].contains(&self.fade_pause_seconds) {
            return Err("Pause fade must be 1, 3, 5 or 10 seconds".into());
        }
        if self.flexible_matching.version != 1 {
            return Err("Unsupported Flexible matching settings version".into());
        }
        if self.flexible_matching.max_shorter_by_seconds > 3600
            || self.flexible_matching.max_longer_by_seconds > 3600
        {
            return Err("Flexible duration limits must be between 0 and 3600 seconds".into());
        }
        self.ai_matching.validate()?;
        Ok(())
    }
    /// Old or manually edited settings must never create an unbounded deadline.
    pub fn playback_startup_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(match self.playback_startup_timeout_seconds {
            20 | 30 | 45 => self.playback_startup_timeout_seconds as u64,
            _ => default_playback_startup_timeout_seconds() as u64,
        })
    }

    pub fn validate_playback_startup_timeout(&self) -> Result<(), String> {
        if matches!(self.playback_startup_timeout_seconds, 20 | 30 | 45) {
            Ok(())
        } else {
            Err("Playback startup timeout must be 20, 30 or 45 seconds".into())
        }
    }
}
fn default_streaming_fallback_delay() -> u32 {
    1500
}
#[cfg(test)]
#[test]
fn artist_source_orders_default_and_load_from_old_settings() {
    let mut value = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(
        value["artistBiographySourceOrder"][0], "wikipedia",
        "MusicBrainz-linked Wikipedia leads the biography order"
    );
    assert_eq!(value["artistImageSourceOrder"][0], "wikimedia");
    let object = value.as_object_mut().unwrap();
    object.remove("artistBiographySourceOrder");
    object.remove("artistImageSourceOrder");
    let settings = serde_json::from_value::<Settings>(value).unwrap();
    assert_eq!(
        settings.artist_biography_source_order,
        default_artist_biography_source_order()
    );
    assert_eq!(
        settings.artist_image_source_order,
        default_artist_image_source_order()
    );
}

#[cfg(test)]
#[test]
fn unspecified_release_grouping_defaults_on_and_preserves_off() {
    let mut value = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(value["groupUnspecifiedReleaseTypes"], true);
    value["groupUnspecifiedReleaseTypes"] = false.into();
    let settings = serde_json::from_value::<Settings>(value.clone()).unwrap();
    assert!(!settings.group_unspecified_release_types);
    assert_eq!(
        serde_json::to_value(settings).unwrap()["groupUnspecifiedReleaseTypes"],
        false
    );
    value["groupUnspecifiedReleaseTypes"] = "future-mode".into();
    assert!(
        serde_json::from_value::<Settings>(value.clone())
            .unwrap()
            .group_unspecified_release_types
    );
    value
        .as_object_mut()
        .unwrap()
        .remove("groupUnspecifiedReleaseTypes");
    assert!(
        serde_json::from_value::<Settings>(value)
            .unwrap()
            .group_unspecified_release_types
    );
}

fn deserialize_default_true<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or(true))
}
fn default_true() -> bool {
    true
}
fn default_playlist_snapshot_keep() -> u8 {
    20
}
/// MusicBrainz-linked Wikipedia first, then the previous built-in order
/// (Discogs, Last.fm); single-source providers follow.
fn default_artist_biography_source_order() -> Vec<String> {
    [
        "wikipedia",
        "discogs",
        "lastfm",
        "youtube-music",
        "monochrome",
        "spotify",
    ]
    .map(String::from)
    .to_vec()
}
/// MusicBrainz-linked Wikimedia portrait first, then the previous built-in order.
fn default_artist_image_source_order() -> Vec<String> {
    [
        "wikimedia",
        "discogs",
        "lastfm",
        "youtube-music",
        "monochrome",
        "spotify",
    ]
    .map(String::from)
    .to_vec()
}
fn default_streaming_fallbacks() -> Vec<String> {
    // Legacy serde default; policy v0 migration adds Bandcamp only when its
    // separate pre-unification switch was enabled.
    vec!["youtube".into(), "soundcloud".into()]
}
fn default_streaming_fallbacks_v1() -> Vec<String> {
    vec!["youtube".into(), "soundcloud".into(), "bandcamp".into()]
}
fn default_download_fallbacks() -> Vec<String> {
    vec![
        "monochrome".into(),
        "slskd".into(),
        "youtube".into(),
        "soundcloud".into(),
        "bandcamp".into(),
    ]
}
#[cfg(test)]
#[test]
fn bandcamp_defaults_to_last_download_fallback_and_preserves_saved_overrides() {
    let settings = Settings::default();
    assert_eq!(
        settings
            .download_fallback_sources
            .last()
            .map(String::as_str),
        Some("bandcamp")
    );
    assert!(!settings.download_fallback_enabled);
    assert!(!settings.download_fallback_allow_lossy);

    let mut saved = serde_json::to_value(&settings).unwrap();
    saved
        .as_object_mut()
        .unwrap()
        .remove("downloadFallbackSources");
    let legacy = serde_json::from_value::<Settings>(saved.clone()).unwrap();
    assert_eq!(
        legacy.download_fallback_sources,
        settings.download_fallback_sources
    );

    saved["preferredDownloadSource"] = serde_json::json!("bandcamp");
    saved["downloadFallbackSources"] = serde_json::json!(["slskd", "monochrome"]);
    let restored = serde_json::from_value::<Settings>(saved).unwrap();
    assert_eq!(restored.preferred_download_source, "bandcamp");
    assert_eq!(restored.download_fallback_sources, ["slskd", "monochrome"]);
}
fn default_download_source() -> String {
    "youtube".into()
}
fn default_library_copy_quality() -> String {
    "any".into()
}

fn default_stream_source() -> String {
    "youtube".into()
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            music_directory: String::new(),
            keep_playing_when_closed: false,
            download_layout: DownloadLayout::LidarrJellyfin,
            embed_lyrics_on_download: false,
            auto_preview: false,
            play_radio_on_click: false,
            playback_diagnostics_enabled: false,
            live_bpm_enabled: false,
            live_key_enabled: false,
            beat_detection_mode: Default::default(),
            analyze_streams_ahead: true,
            radio_beat_delay_seconds: 0,
            radio_check_seconds: default_radio_check_seconds(),
            recognition_pause_minutes: default_recognition_pause_minutes(),
            radio_lyrics_timing: false,
            matching_level: new_profile_matching_level(),
            flexible_matching: Default::default(),
            flexible_matching_notice_pending: false,
            if_exact_recording_not_found: Default::default(),
            ai_matching: AiMatchingSettings::default(),
            crossfade_enabled: false,
            soft_next_enabled: false,
            soft_track_selection_enabled: false,
            crossfade_seconds: default_crossfade_seconds(),
            fade_on_pause: false,
            fade_pause_seconds: default_fade_pause_seconds(),
            download_audio_verification_enabled: false,
            playlist_snapshot_history: true,
            playlist_snapshot_keep: default_playlist_snapshot_keep(),
            pause_on_source_open: false,
            source_open_at_position: false,
            np_display_presets: String::new(),
            preview_delay_ms: 250,
            playback_startup_timeout_seconds: default_playback_startup_timeout_seconds(),
            download_clear_finished_days: DOWNLOAD_CLEAR_FINISHED_DAYS_DEFAULT,
            playback_startup_timeout_version: PLAYBACK_STARTUP_TIMEOUT_VERSION,
            theme: "dark".into(),
            show_provider_counts: true,
            hide_library_duplicates: false,
            search_suggestions_enabled: true,
            show_library_catalog_filter: false,
            mark_missing_downloads: false,
            mark_unplayable_radio_songs: false,
            group_unspecified_release_types: true,
            artist_biography_source_order: default_artist_biography_source_order(),
            artist_image_source_order: default_artist_image_source_order(),
            yt_dlp_path: "yt-dlp".into(),
            ffmpeg_path: "ffmpeg".into(),
            ffprobe_path: "ffprobe".into(),
            js_runtime_path: "node".into(),
            preferred_download_source: default_download_source(),
            preferred_streaming_source: default_stream_source(),
            override_playlist_track_urls: false,
            streaming_fallback_enabled: true,
            streaming_fallback_delay_ms: default_streaming_fallback_delay(),
            streaming_fallback_sources: default_streaming_fallbacks_v1(),
            streaming_fallback_policy_version: 1,
            bandcamp_fallback_enabled: true,
            monochrome_lossless_enabled: false,
            output_buffer: OutputBufferMode::Automatic,
            streaming_quality: Default::default(),
            streaming_quality_mobile: None,
            streaming_quality_fallback: Default::default(),
            hi_res_cap: Default::default(),
            background_source_preparation: true,
            prefer_library_copy: true,
            library_copy_quality: default_library_copy_quality(),
            album_youtube_music_linking: true,
            album_playlist_lengths: Default::default(),
            download_fallback_enabled: false,
            download_fallback_sources: default_download_fallbacks(),
            download_fallback_allow_lossy: false,
            soulseek_wait_for_source: false,
            auto_pick_download_source: false,
            soulseek_lossless_upgrades: false,
            playlist_directories: Vec::new(),
            playlist_mirroring_enabled: true,
            dj_xml_target_music_root: String::new(),
            compact_playback_bar: true,
            compact_playback_bar_version: COMPACT_PLAYBACK_BAR_VERSION,
            playlist_folder_id: String::new(),
            artist_linking: Default::default(),
        }
    }
}

#[cfg(test)]
mod album_linking_settings_tests {
    use super::*;

    #[test]
    fn album_youtube_music_linking_defaults_on_and_round_trips() {
        assert!(Settings::default().album_youtube_music_linking);
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("albumYoutubeMusicLinking");
        assert!(
            serde_json::from_value::<Settings>(legacy)
                .unwrap()
                .album_youtube_music_linking
        );
        let off = Settings {
            album_youtube_music_linking: false,
            ..Settings::default()
        };
        let decoded: Settings = serde_json::from_value(serde_json::to_value(off).unwrap()).unwrap();
        assert!(!decoded.album_youtube_music_linking);
    }
}

#[cfg(test)]
mod playback_startup_settings_tests {
    use super::Settings;
    use std::time::Duration;

    #[test]
    fn legacy_settings_default_to_thirty_seconds() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("playbackStartupTimeoutSeconds");
        let settings: Settings = serde_json::from_value(legacy).unwrap();
        assert_eq!(settings.playback_startup_timeout_seconds, 30);
        assert_eq!(settings.playback_startup_timeout(), Duration::from_secs(30));
    }

    #[test]
    fn old_default_migrates_once_and_explicit_choices_survive() {
        let legacy = |seconds: u32| {
            let mut value = serde_json::to_value(Settings::default()).unwrap();
            let object = value.as_object_mut().unwrap();
            object.remove("playbackStartupTimeoutVersion");
            object.insert("playbackStartupTimeoutSeconds".into(), seconds.into());
            Settings::from_persisted_value(value).unwrap()
        };
        let mut old_default = legacy(20);
        assert!(old_default.migrate_playback_startup_timeout());
        assert_eq!(old_default.playback_startup_timeout_seconds, 30);
        // After migration a deliberate 20 is respected.
        old_default.playback_startup_timeout_seconds = 20;
        assert!(!old_default.migrate_playback_startup_timeout());
        assert_eq!(old_default.playback_startup_timeout_seconds, 20);
        let mut explicit = legacy(45);
        assert!(explicit.migrate_playback_startup_timeout());
        assert_eq!(explicit.playback_startup_timeout_seconds, 45);
        assert!(!Settings::default()
            .clone()
            .migrate_playback_startup_timeout());
    }

    #[test]
    fn provider_counts_default_to_visible_and_preserve_explicit_off() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("showProviderCounts");
        let mut settings: Settings = serde_json::from_value(legacy).unwrap();
        assert!(settings.show_provider_counts);

        settings.show_provider_counts = false;
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["showProviderCounts"], false);
        let restored: Settings = serde_json::from_value(saved).unwrap();
        assert!(!restored.show_provider_counts);
    }

    #[test]
    fn search_suggestions_default_to_enabled_and_preserve_explicit_off() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("searchSuggestionsEnabled");
        let mut settings: Settings = serde_json::from_value(legacy).unwrap();
        assert!(settings.search_suggestions_enabled);

        settings.search_suggestions_enabled = false;
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["searchSuggestionsEnabled"], false);
        let restored: Settings = serde_json::from_value(saved).unwrap();
        assert!(!restored.search_suggestions_enabled);
    }

    #[test]
    fn old_settings_default_playlist_mirroring_to_enabled_and_explicit_off_roundtrips() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("playlistMirroringEnabled");
        let restored: Settings = serde_json::from_value(legacy).unwrap();
        assert!(restored.playlist_mirroring_enabled);

        let disabled = Settings {
            playlist_mirroring_enabled: false,
            ..Settings::default()
        };
        let encoded = serde_json::to_value(&disabled).unwrap();
        assert_eq!(encoded["playlistMirroringEnabled"], false);
        let decoded: Settings = serde_json::from_value(encoded).unwrap();
        assert!(!decoded.playlist_mirroring_enabled);
    }

    #[test]
    fn compact_playback_bar_defaults_on_and_old_rows_migrate_once() {
        assert!(Settings::default().compact_playback_bar);
        let legacy = |stored: Option<bool>| {
            let mut value = serde_json::to_value(Settings::default()).unwrap();
            let object = value.as_object_mut().unwrap();
            object.remove("compactPlaybackBarVersion");
            match stored {
                Some(flag) => object.insert("compactPlaybackBar".into(), flag.into()),
                None => object.remove("compactPlaybackBar"),
            };
            Settings::from_persisted_value(value).unwrap()
        };
        // Never set and previously stored false both end up on.
        for stored in [None, Some(false), Some(true)] {
            let mut row = legacy(stored);
            assert!(row.migrate_compact_playback_bar());
            assert!(row.compact_playback_bar);
            // After the migration a deliberate off is respected.
            row.compact_playback_bar = false;
            assert!(!row.migrate_compact_playback_bar());
            assert!(!row.compact_playback_bar);
        }
        let mut fresh = Settings::default();
        assert!(!fresh.migrate_compact_playback_bar());
        let encoded = serde_json::to_value(&fresh).unwrap();
        assert_eq!(encoded["compactPlaybackBar"], true);
        assert_eq!(encoded["compactPlaybackBarVersion"], 1);
    }

    #[test]
    fn supported_timeouts_round_trip_and_invalid_values_are_bounded() {
        for seconds in [20, 30, 45] {
            let settings = Settings {
                playback_startup_timeout_seconds: seconds,
                ..Settings::default()
            };
            let encoded = serde_json::to_value(&settings).unwrap();
            assert_eq!(encoded["playbackStartupTimeoutSeconds"], seconds);
            let restored: Settings = serde_json::from_value(encoded).unwrap();
            assert_eq!(
                restored.playback_startup_timeout(),
                Duration::from_secs(seconds as u64)
            );
            assert!(restored.validate_playback_startup_timeout().is_ok());
        }
        for seconds in [0, 1, 19, 21, 46, u32::MAX] {
            let settings = Settings {
                playback_startup_timeout_seconds: seconds,
                ..Settings::default()
            };
            assert_eq!(settings.playback_startup_timeout(), Duration::from_secs(30));
            assert!(settings.validate_playback_startup_timeout().is_err());
        }
    }
}

#[cfg(test)]
mod matching_level_settings_tests {
    use super::Settings;
    use crate::recording_match::MatchLevel;
    use serde_json::json;

    #[test]
    fn legacy_settings_default_to_strict_and_new_profiles_to_flexible() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("matchingLevel");

        let settings: Settings = serde_json::from_value(legacy).unwrap();
        assert_eq!(settings.matching_level, MatchLevel::Balanced);
        assert_eq!(Settings::default().matching_level, MatchLevel::Flexible);
    }

    #[test]
    fn stored_exact_matching_migrates_to_strict() {
        for (stored, expected) in [
            ("exact", MatchLevel::Balanced),
            ("balanced", MatchLevel::Balanced),
            ("strict", MatchLevel::Balanced),
            ("flexible", MatchLevel::Flexible),
        ] {
            let mut value = serde_json::to_value(Settings::default()).unwrap();
            value["matchingLevel"] = json!(stored);
            let restored = Settings::from_persisted_value(value.clone()).unwrap();
            assert_eq!(restored.matching_level, expected, "{stored}");
            let decoded: Settings = serde_json::from_value(value).unwrap();
            assert_eq!(decoded.matching_level, expected, "{stored}");
            // Strict persists as "balanced"; Exact is never written back.
            assert_ne!(
                serde_json::to_value(&restored).unwrap()["matchingLevel"],
                json!("exact")
            );
        }
        let mut invalid = serde_json::to_value(Settings::default()).unwrap();
        invalid["matchingLevel"] = json!("loose");
        assert!(Settings::from_persisted_value(invalid).is_err());
    }

    #[test]
    fn matcher_policy_facade_has_core_type_identity() {
        let settings = Settings::default();
        let level: crate::match_policy::MatchLevel = settings.matching_level;
        let options: crate::match_policy::FlexibleMatchingOptions = settings.flexible_matching;
        let policy: crate::recording_match::MatchPolicy = level.policy();

        assert_eq!(level, MatchLevel::Flexible);
        assert_eq!(
            options,
            crate::recording_match::FlexibleMatchingOptions::default()
        );
        assert_eq!(policy, crate::match_policy::MatchLevel::Flexible.policy());
    }

    #[test]
    fn matching_policy_settings_wire_keeps_legacy_notice_and_rejects_null() {
        use crate::recording_match::FlexibleMatchingOptions;
        use serde_json::{json, Value};

        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        for (stored, expected) in [
            ("exact", "balanced"),
            ("strict", "balanced"),
            ("balanced", "balanced"),
            ("flexible", "flexible"),
        ] {
            raw["matchingLevel"] = json!(stored);
            let restored = Settings::from_persisted_value(raw.clone()).unwrap();
            assert_eq!(
                serde_json::to_value(restored).unwrap()["matchingLevel"],
                json!(expected)
            );
        }
        raw.as_object_mut().unwrap().remove("matchingLevel");
        let legacy = Settings::from_persisted_value(raw.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(legacy).unwrap()["matchingLevel"],
            json!("balanced")
        );

        raw["matchingLevel"] = Value::Null;
        assert!(Settings::from_persisted_value(raw.clone()).is_err());
        raw["matchingLevel"] = json!("flexible");
        raw.as_object_mut().unwrap().remove("flexibleMatching");
        let missing = Settings::from_persisted_value(raw.clone()).unwrap();
        assert!(missing.flexible_matching_notice_pending);
        raw["flexibleMatching"] = json!({});
        let present = Settings::from_persisted_value(raw.clone()).unwrap();
        assert!(!present.flexible_matching_notice_pending);
        assert_eq!(
            present.flexible_matching,
            FlexibleMatchingOptions::default()
        );
        raw["flexibleMatching"] = Value::Null;
        assert!(Settings::from_persisted_value(raw).is_err());
    }

    #[test]
    fn staged_audio_verification_requires_explicit_separate_opt_in() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("downloadAudioVerificationEnabled");
        let restored: Settings = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!restored.download_audio_verification_enabled);
        legacy["downloadAudioVerificationEnabled"] = json!(true);
        let opted_in: Settings = serde_json::from_value(legacy).unwrap();
        assert!(opted_in.download_audio_verification_enabled);
        assert_eq!(
            serde_json::to_value(opted_in).unwrap()["downloadAudioVerificationEnabled"],
            json!(true)
        );
    }

    #[test]
    fn matching_level_serializes_and_deserializes_all_choices() {
        for (level, serialized) in [
            (MatchLevel::Balanced, "balanced"),
            (MatchLevel::Flexible, "flexible"),
        ] {
            let mut settings = Settings::default();
            settings.matching_level = level.clone();
            let mut value = serde_json::to_value(settings).unwrap();
            assert_eq!(value["matchingLevel"], json!(serialized));
            value["matchingLevel"] = json!(serialized);
            let restored: Settings = serde_json::from_value(value).unwrap();
            assert_eq!(restored.matching_level, level);
        }
    }
}

/// One switch used to cover live BPM and key: a stored profile without the
/// key setting keeps what it had.
pub fn inherit_live_key_setting(value: &mut serde_json::Value) {
    if let Some(map) = value.as_object_mut() {
        if !map.contains_key("liveKeyEnabled") {
            if let Some(enabled) = map.get("liveBpmEnabled").cloned() {
                map.insert("liveKeyEnabled".into(), enabled);
            }
        }
    }
}

#[cfg(test)]
mod live_bpm_settings_tests {
    use super::{BeatDetectionMode, Settings};

    #[test]
    fn the_old_combined_switch_turns_on_both_live_bpm_and_key() {
        for enabled in [true, false] {
            let mut legacy = serde_json::to_value(Settings::default()).unwrap();
            let map = legacy.as_object_mut().unwrap();
            map.remove("liveKeyEnabled");
            map.remove("beatDetectionMode");
            map.insert("liveBpmEnabled".into(), enabled.into());
            let restored = Settings::from_persisted_value(legacy).unwrap();
            assert_eq!(restored.live_bpm_enabled, enabled);
            assert_eq!(restored.live_key_enabled, enabled);
            assert_eq!(restored.beat_detection_mode, BeatDetectionMode::default());
        }
        let mut split = serde_json::to_value(Settings::default()).unwrap();
        split["liveBpmEnabled"] = true.into();
        let restored = Settings::from_persisted_value(split).unwrap();
        assert!(restored.live_bpm_enabled && !restored.live_key_enabled);
    }

    #[test]
    fn an_unknown_beat_detection_mode_falls_back_without_losing_other_settings() {
        for (value, expected) in [
            ("balanced".into(), BeatDetectionMode::Balanced),
            ("fromANewerVersion".into(), BeatDetectionMode::default()),
            (7.into(), BeatDetectionMode::default()),
            (serde_json::Value::Null, BeatDetectionMode::default()),
        ] {
            let mut raw = serde_json::to_value(Settings::default()).unwrap();
            raw["beatDetectionMode"] = value;
            raw["liveBpmEnabled"] = true.into();
            let restored = Settings::from_persisted_value(raw).unwrap();
            assert_eq!(restored.beat_detection_mode, expected);
            assert!(restored.live_bpm_enabled);
        }
    }

    #[test]
    fn radio_delay_defaults_and_normalizes_persisted_values() {
        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(
            raw.as_object_mut().unwrap().remove("radioBeatDelaySeconds"),
            Some(0.into())
        );
        assert_eq!(
            Settings::from_persisted_value(raw.clone())
                .unwrap()
                .radio_beat_delay_seconds,
            0
        );
        for (value, expected) in [
            (5.into(), 5),
            (10.into(), 10),
            ((-1).into(), 0),
            (6.into(), 0),
            ("5".into(), 0),
            (serde_json::Value::Null, 0),
        ] {
            raw["radioBeatDelaySeconds"] = value;
            assert_eq!(
                Settings::from_persisted_value(raw.clone())
                    .unwrap()
                    .radio_beat_delay_seconds,
                expected
            );
        }
    }

    #[test]
    fn radio_recognition_timings_keep_only_offered_values() {
        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        for (check, pause, expected) in [
            (8.into(), 1.into(), (8, 1)),
            (15.into(), 30.into(), (15, 30)),
            (0.into(), 0.into(), (30, 5)),
            ("8".into(), serde_json::Value::Null, (30, 5)),
            (300.into(), (-1).into(), (30, 5)),
        ] {
            raw["radioCheckSeconds"] = check;
            raw["recognitionPauseMinutes"] = pause;
            let read = Settings::from_persisted_value(raw.clone()).unwrap();
            assert_eq!(
                (read.radio_check_seconds, read.recognition_pause_minutes),
                expected
            );
        }
        for key in [
            "radioCheckSeconds",
            "recognitionPauseMinutes",
            "radioLyricsTiming",
        ] {
            assert!(raw.as_object_mut().unwrap().remove(key).is_some());
        }
        let read = Settings::from_persisted_value(raw).unwrap();
        assert_eq!(
            (read.radio_check_seconds, read.recognition_pause_minutes),
            (30, 5)
        );
        assert!(!read.radio_lyrics_timing);
    }

    #[test]
    fn live_bpm_defaults_off_for_legacy_settings_and_round_trips() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("liveBpmEnabled");
        let restored: Settings = serde_json::from_value(legacy).unwrap();
        assert!(!restored.live_bpm_enabled);

        let enabled = Settings {
            live_bpm_enabled: true,
            ..Settings::default()
        };
        let encoded = serde_json::to_value(&enabled).unwrap();
        assert_eq!(encoded["liveBpmEnabled"], true);
        let round_trip: Settings = serde_json::from_value(encoded).unwrap();
        assert!(round_trip.live_bpm_enabled);
        // Look-ahead analysis defaults on for profiles that never saved the key.
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("analyzeStreamsAhead");
        assert!(
            Settings::from_persisted_value(legacy)
                .unwrap()
                .analyze_streams_ahead
        );
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAsset {
    pub id: String,
    pub recording_id: String,
    pub path: String,
    pub hash: String,
    pub source_codec: String,
    pub final_codec: String,
    pub source_bitrate: Option<f64>,
    pub final_bitrate: Option<f64>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub bit_depth: Option<u32>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    /// `stream`, `format`, or `file-size-estimate`; estimated values are not codec metadata.
    #[serde(default)]
    pub bitrate_origin: Option<String>,
    pub processing: String,
    pub track: Track,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AudioFacts {
    pub codec: String,
    pub bitrate_kbps: Option<f64>,
    pub bitrate_origin: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub bit_depth: Option<u32>,
    pub duration_seconds: Option<f64>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ReplacementDisposition {
    Keep,
    Replace {
        target_asset_id: String,
        expected_hash: String,
    },
}

impl Default for ReplacementDisposition {
    fn default() -> Self {
        Self::Keep
    }
}

#[cfg(test)]
mod flexible_crossfade_settings_tests {
    use super::*;
    #[test]
    fn radio_station_click_opens_details_by_default_and_preserves_playback_opt_in() {
        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        raw.as_object_mut().unwrap().remove("playRadioOnClick");
        assert!(
            !Settings::from_persisted_value(raw.clone())
                .unwrap()
                .play_radio_on_click
        );
        raw["playRadioOnClick"] = serde_json::json!(true);
        assert!(
            Settings::from_persisted_value(raw)
                .unwrap()
                .play_radio_on_click
        );
    }

    #[test]
    fn old_flexible_settings_migrate_to_clear_safe_defaults() {
        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        raw.as_object_mut().unwrap().remove("flexibleMatching");
        raw.as_object_mut().unwrap().remove("softNextEnabled");
        raw.as_object_mut()
            .unwrap()
            .remove("softTrackSelectionEnabled");
        raw["matchingLevel"] = serde_json::json!("flexible");
        let migrated = Settings::from_persisted_value(raw).unwrap();
        assert!(migrated.flexible_matching_notice_pending);
        assert!(migrated.flexible_matching.allow_other_releases);
        assert!(!migrated.flexible_matching.allow_other_artists);
        assert!(!migrated.crossfade_enabled);
        assert!(!migrated.soft_next_enabled);
        assert!(!migrated.soft_track_selection_enabled);
        let again =
            Settings::from_persisted_value(serde_json::to_value(migrated).unwrap()).unwrap();
        assert_eq!(again.crossfade_seconds, 5);
    }
    #[test]
    fn crossfade_overlap_validation_and_toggle_are_independent() {
        for seconds in [0, 13, 255] {
            let settings = Settings {
                crossfade_seconds: seconds,
                ..Settings::default()
            };
            assert!(settings.validate_playback_preferences().is_err());
        }
        for seconds in 1..=12 {
            let settings = Settings {
                crossfade_seconds: seconds,
                ..Settings::default()
            };
            assert!(settings.validate_playback_preferences().is_ok());
        }
        let default = Settings::default();
        assert!(!default.crossfade_enabled);
        assert!(default.validate_playback_preferences().is_ok());
    }

    #[test]
    fn old_flexible_length_boolean_keeps_bounded_defaults() {
        let mut raw = serde_json::to_value(Settings::default()).unwrap();
        raw["flexibleMatching"] = serde_json::json!({
            "version": 1,
            "allowDifferentLengths": true
        });
        let migrated = Settings::from_persisted_value(raw).unwrap();
        assert!(migrated.flexible_matching.allow_different_lengths);
        assert_eq!(migrated.flexible_matching.max_shorter_by_seconds, 30);
        assert_eq!(migrated.flexible_matching.max_longer_by_seconds, 30);
    }

    #[test]
    fn flexible_duration_limits_are_bounded() {
        for seconds in [0, 1, 3600, 3601] {
            let settings = Settings {
                flexible_matching: crate::recording_match::FlexibleMatchingOptions {
                    max_shorter_by_seconds: seconds,
                    ..Default::default()
                },
                ..Settings::default()
            };
            assert_eq!(
                settings.validate_playback_preferences().is_ok(),
                seconds <= 3600
            );
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Genre {
    pub id: String,
    pub name: String,
    pub chart_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chart {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub source_url: String,
    pub fetched_at: String,
    pub tracks: Vec<Track>,
    pub stale: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartMembership {
    pub provider: String,
    pub title: String,
    pub source_url: String,
    pub rank: Option<u32>,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub kind: String,
    pub url: String,
    pub can_seek: bool,
    pub can_volume: bool,
    pub can_autoplay: bool,
    pub is_excerpt: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dependency {
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
    pub message: String,
}

#[cfg(test)]
mod if_exact_not_found_tests {
    use super::Settings;
    use crate::match_policy::IfExactNotFound;

    #[test]
    fn the_old_flexible_option_becomes_the_one_setting_and_playing_is_the_default() {
        for old in [true, false] {
            let mut stored = serde_json::to_value(Settings::default()).unwrap();
            stored
                .as_object_mut()
                .unwrap()
                .remove("ifExactRecordingNotFound");
            stored["flexibleMatching"]["allowOtherPerformances"] = old.into();
            let settings = Settings::from_persisted_value(stored).unwrap();
            assert_eq!(settings.if_exact_recording_not_found, IfExactNotFound::Play);
            assert!(!settings.flexible_matching.allow_other_performances);
        }
        let mut stored = serde_json::to_value(Settings::default()).unwrap();
        stored["ifExactRecordingNotFound"] = "offer".into();
        let settings = Settings::from_persisted_value(stored).unwrap();
        assert_eq!(
            settings.if_exact_recording_not_found,
            IfExactNotFound::Offer
        );
    }
}
