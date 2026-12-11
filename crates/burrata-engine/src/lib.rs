#![recursion_limit = "256"]
//! Tauri-free audio engine pieces (output, resampling, crossfade, PCM tap).
//! Dependency order: core, store, providers, engine, app.

pub mod analysis;
pub mod analysis_selection;
pub mod analysis_stream_selection;
pub mod autotag;
pub mod decoder_worker;
pub mod failure_log;
pub mod failure_text;
pub mod host;
pub mod key_analyzer;
pub mod live_analysis_gate;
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
pub mod opus_decoder_capability;
#[cfg(feature = "experimental-opus")]
mod opus_experiment;
pub mod output_progress;
pub mod pcm_tap;
pub mod playback;
pub mod playback_history;
pub mod playback_radio;
pub mod playing_track_identification;
pub mod queued_playback;
pub mod recognition_input;
pub mod recording_match_aliases;
pub mod recording_timing_identity;
pub mod remote_player;
pub mod restore_work_policy;
pub mod stream_analysis;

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
