//! Tauri-free provider clients for Burrata. Depends on `burrata-core` and
//! `burrata-store`, never on the app, Tauri or axum.

pub mod diagnostic_metrics;
pub mod env;
pub mod tools;

pub use env::ProviderEnv;
