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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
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
