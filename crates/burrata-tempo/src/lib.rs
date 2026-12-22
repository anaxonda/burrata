//! Pure-Rust tempo, beat-grid and key estimation shared by every platform.

pub mod fft;
pub mod key;
pub mod onset;
pub mod phase;
pub mod tempo;

pub use tempo::{analyze_tempo, TempoAnalysis, TempoSection};

pub mod trailing;
