//! Tauri-free audio engine pieces (output, resampling, crossfade, PCM tap).
//! Dependency order: core, store, providers, engine, app.

pub mod decoder_worker;
pub mod live_bpm;
pub mod native_crossfade;
pub mod native_http;
pub mod native_resample;
pub mod native_storage_fault;
pub mod output_progress;
pub mod pcm_tap;
