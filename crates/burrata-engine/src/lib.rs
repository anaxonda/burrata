//! Tauri-free audio engine pieces (output, resampling, crossfade, PCM tap).
//! Dependency order: core, store, providers, engine, app.

pub mod analysis;
pub mod analysis_selection;
pub mod decoder_worker;
pub mod key_analyzer;
pub mod live_bpm;
pub mod live_key;
pub mod loudness;
pub mod loudness_analysis;
pub mod loudness_manager;
pub mod native_crossfade;
pub mod native_http;
pub mod native_resample;
pub mod native_storage_fault;
pub mod opus_decoder_capability;
pub mod output_progress;
pub mod pcm_tap;
pub mod stream_analysis;
