#![recursion_limit = "256"]
//! Tauri-free audio engine pieces (output, resampling, crossfade, PCM tap).
//! Dependency order: core, store, providers, engine, app.

#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

pub mod album_loudness;
pub mod analysis;
pub mod analysis_selection;
pub mod analysis_stream_selection;
mod audible_clock;
pub mod autotag;
pub mod backup;
pub mod backup_archive;
pub mod backup_auxiliary;
pub mod backup_frontend_preferences;
pub mod backup_manager;
pub mod backup_staging;
pub mod backup_state;
pub mod beat_detection;
pub mod beat_levels;
mod beat_reuse;
pub mod decoder_worker;
pub mod factory_reset;
pub mod failure_log;
pub mod failure_text;
pub mod host;
pub mod key_analyzer;
pub mod live_analysis_gate;
mod live_beats;
pub mod live_bpm;
pub mod live_key;
pub mod loudness;
pub mod loudness_analysis;
pub mod loudness_manager;
pub mod metadata_normalization;
pub mod native_crossfade;
pub mod native_http;
pub mod native_output;
pub mod native_resample;
pub mod native_session_migration;
pub mod native_storage_fault;
pub mod observed_analysis;
pub mod opened_format;
pub mod opus_decoder_capability;
#[cfg(feature = "experimental-opus")]
mod opus_experiment;
pub mod output_buffer;
pub mod output_delay;
pub mod output_progress;
mod output_stream;
pub mod own_networks;
mod pause_fade;
pub mod pcm_tap;
pub mod playback;
pub mod playback_history;
pub mod playback_radio;
pub mod playing_track_identification;
pub mod playlist_files;
pub mod playlist_hierarchy;
pub mod playlist_incremental;
pub mod playlist_mirror_options;
pub mod playlist_sync;
pub mod playlist_watch;
pub mod profile_lock;
pub mod queued_playback;
pub mod r128;
pub mod radio_checks;
pub mod radio_delay;
pub mod radio_song_clock;
pub mod recognition_input;
pub mod recording_match_aliases;
pub mod recording_timing_identity;
pub mod remote_player;
mod restore_files;
pub mod restore_work_policy;
pub mod storage_open;
pub mod stream_ahead;
pub mod stream_analysis;
pub(crate) mod stream_levels;
pub mod stream_loudness;
pub mod waveform_analysis;

// Facade paths used by the backup modules moved from the app crate.
pub(crate) use burrata_core::{imports, models, portable_playlist, recording_identity};
pub(crate) use burrata_providers::{
    acquisition, artists, catalog_artist_corroboration, connections, lyrics, lyrics_discovery,
    media, playing_track_detections, recording_match, recording_match_context, sidebar_layout,
    tools,
};
pub(crate) use burrata_store::{spotify_mb_crosswalk, storage};

/// Unit tests have no Tauri setup: install a shared multi-thread runtime handle
/// (idempotent) so engine spawns run off the test thread.
#[cfg(test)]
pub(crate) fn install_test_runtime() {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    });
    burrata_core::rt::set_handle(runtime.handle().clone());
}

#[cfg(test)]
pub(crate) fn test_pcm_tap() -> std::sync::Arc<pcm_tap::PcmTap> {
    install_test_runtime();
    pcm_tap::PcmTap::new()
}

/// Engine tests have no app hooks; stores open with the no-op hooks.
#[cfg(test)]
pub(crate) fn open_test_store(
    path: &std::path::Path,
) -> Result<burrata_store::storage::Store, String> {
    burrata_store::storage::Store::open(
        path,
        std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
    )
}

/// Test sink that records every emitted event in order.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RecordingEventSink {
    events: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
}

#[cfg(test)]
impl RecordingEventSink {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub(crate) fn events(&self) -> Vec<(String, serde_json::Value)> {
        self.events.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl burrata_core::event_sink::EventSink for RecordingEventSink {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        self.events
            .lock()
            .unwrap()
            .push((event.to_owned(), payload));
    }
}
