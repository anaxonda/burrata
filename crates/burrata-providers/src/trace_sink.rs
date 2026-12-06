//! Narrow diagnostics seam for provider code that records playback-source
//! trace events. The app's `SourceTrace` implements it; providers never see
//! the playback resolver's state.

use burrata_core::models::Track;
use serde_json::Value;

pub trait SourceTraceSink: Send + Sync {
    fn event(&self, phase: &'static str, provider: &str, details: Value);
    fn remember_fresh_exact_catalog_track(&self, original: &Track, fresh: Track) -> bool;
    fn remember_fresh_exact_alias_track(&self, original: &Track, hydrated: Track) -> bool;
}
