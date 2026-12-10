//! Bounded persistent log of failed playback and preparation resolutions.
//!
//! Independent of the diagnostics ring buffer: it records even while
//! diagnostics are disabled, survives restarts and keeps only sanitized,
//! single-line facts (no URLs, tokens, cookies or raw extractor output).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub const FILE_NAME: &str = "playback-failures.json";
const MAX_ENTRIES: usize = 200;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_REASON_CHARS: usize = 160;
const MAX_TITLE_CHARS: usize = 120;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureEntry {
    pub track_id: String,
    pub title: String,
    pub operation_id: String,
    /// `play` for foreground playback, `preparation` for background work.
    pub kind: String,
    pub category: String,
    pub reason: String,
    pub at_unix_ms: i64,
    /// Active yt-dlp version when the failure happened, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ytdlp_version: Option<String>,
    /// Coarse extractor-failure label (never extractor text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Default)]
struct FailureLog {
    path: Option<PathBuf>,
    entries: VecDeque<FailureEntry>,
}

static LOG: OnceLock<Mutex<FailureLog>> = OnceLock::new();

fn log() -> &'static Mutex<FailureLog> {
    LOG.get_or_init(|| Mutex::new(FailureLog::default()))
}

fn clean(raw: &str, max_chars: usize) -> String {
    let line = raw.lines().next().unwrap_or_default();
    crate::failure_text::safe_failure_text(line, max_chars)
}

fn load_entries(path: &Path) -> VecDeque<FailureEntry> {
    let Ok(metadata) = std::fs::metadata(path) else {
        return VecDeque::new();
    };
    if metadata.len() > MAX_FILE_BYTES {
        return VecDeque::new();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return VecDeque::new();
    };
    let mut entries: VecDeque<FailureEntry> = serde_json::from_slice(&bytes).unwrap_or_default();
    while entries.len() > MAX_ENTRIES {
        entries.pop_front();
    }
    entries
}

fn save_entries(path: &Path, entries: &VecDeque<FailureEntry>) {
    let Ok(bytes) = serde_json::to_vec(entries) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, bytes).is_ok() && std::fs::rename(&temporary, path).is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
}

impl FailureLog {
    fn push(&mut self, entry: FailureEntry) {
        self.entries.push_back(entry);
        while self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
        if let Some(path) = &self.path {
            save_entries(path, &self.entries);
        }
    }

    fn recent(&self, limit: usize) -> Vec<FailureEntry> {
        self.entries.iter().rev().take(limit).cloned().collect()
    }
}

/// Load persisted entries from the profile directory. Entries recorded before
/// this call stay in memory and are kept after the loaded history.
pub fn initialize(dir: &Path) {
    let path = dir.join(FILE_NAME);
    let Ok(mut state) = log().lock() else {
        return;
    };
    let mut entries = load_entries(&path);
    entries.extend(state.entries.drain(..));
    while entries.len() > MAX_ENTRIES {
        entries.pop_front();
    }
    state.entries = entries;
    state.path = Some(path);
}

/// Record one terminal resolver failure. Cancellations are not failures.
pub fn record(
    track_id: &str,
    title: &str,
    operation_id: &str,
    category: burrata_core::playback_failure::FailureCategory,
    reason: &str,
) {
    if category == burrata_core::playback_failure::FailureCategory::Cancelled {
        return;
    }
    let signature =
        burrata_core::ytdlp_health::signature_label(category, reason).map(str::to_owned);
    let category = serde_json::to_value(category)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into());
    let entry = FailureEntry {
        track_id: track_id.chars().take(300).collect(),
        title: title
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_TITLE_CHARS)
            .collect(),
        operation_id: operation_id.chars().take(128).collect(),
        kind: if operation_id.starts_with("preparation:") {
            "preparation"
        } else {
            "play"
        }
        .into(),
        category,
        reason: clean(reason, MAX_REASON_CHARS),
        at_unix_ms: chrono::Utc::now().timestamp_millis(),
        ytdlp_version: signature
            .as_ref()
            .and_then(|_| burrata_core::ytdlp_health::active_version()),
        signature,
    };
    if let Ok(mut state) = log().lock() {
        state.push(entry);
    }
}

/// Newest-first failures for the `list_recent_failures` tool.
pub fn list(limit: usize) -> Value {
    let limit = limit.clamp(1, MAX_ENTRIES);
    let (rows, total) = log()
        .lock()
        .map(|state| (state.recent(limit), state.entries.len()))
        .unwrap_or_default();
    json!({"failures":rows,"returned":rows.len(),"retained":total,"capacity":MAX_ENTRIES})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: usize) -> FailureEntry {
        FailureEntry {
            track_id: format!("t{index}"),
            title: "Title".into(),
            operation_id: "op".into(),
            kind: "play".into(),
            category: "no_match".into(),
            reason: "r".into(),
            at_unix_ms: index as i64,
            ytdlp_version: None,
            signature: None,
        }
    }

    #[test]
    fn log_is_bounded_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut state = FailureLog {
            path: Some(path.clone()),
            entries: VecDeque::new(),
        };
        for index in 0..(MAX_ENTRIES + 25) {
            state.push(entry(index));
        }
        assert_eq!(state.entries.len(), MAX_ENTRIES);
        assert_eq!(
            state.recent(1)[0].track_id,
            format!("t{}", MAX_ENTRIES + 24)
        );
        let reloaded = load_entries(&path);
        assert_eq!(reloaded.len(), MAX_ENTRIES);
        assert_eq!(reloaded.front().unwrap().track_id, "t25");
    }

    #[test]
    fn corrupt_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, b"not json").unwrap();
        assert!(load_entries(&path).is_empty());
    }

    #[test]
    fn reasons_are_single_line_and_sanitized() {
        let text = clean(
            "failed https://example.test/a?token=abc&x=1 again\nstderr: secret line",
            MAX_REASON_CHARS,
        );
        assert!(!text.contains("example.test"));
        assert!(!text.contains("secret"));
        assert!(!text.contains("abc"));
        assert!(clean(&"x".repeat(500), MAX_REASON_CHARS).chars().count() <= MAX_REASON_CHARS);
    }
}
