//! Media validation, tagging and publication live in `burrata_providers::media`;
//! this module keeps the app-only organize commands and the native key analyzer.
pub use burrata_providers::media::*;

#[path = "media_organize.rs"]
pub(crate) mod organize;
