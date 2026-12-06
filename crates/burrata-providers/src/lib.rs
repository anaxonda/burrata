//! Tauri-free provider clients for Burrata. Depends on `burrata-core` and
//! `burrata-store`, never on the app, Tauri or axum.

pub mod browser_snapshot;
pub mod diagnostic_metrics;
pub mod env;
pub mod tools;
pub mod trace_sink;
pub mod traxsource_clock;

pub use env::ProviderEnv;
pub mod google_lyrics;
pub mod import_metadata;
pub mod isrc_crosswalk;
pub mod jellyfin_client;
pub mod lidarr_metadata;
pub mod monochrome_resolver;
pub mod net_safety;
pub mod playback_util;
pub mod preview_audio;
pub mod provider_read_requests;
pub mod provider_transport;
pub mod providers;
pub mod recording_match;
pub mod spotify_auth_cache;
pub mod spotify_auth_refresh_process;
pub mod spotify_role_diagnostics;
pub mod subsonic_cache;
pub mod subsonic_client;
pub mod subsonic_login;
pub mod youtube_download_recovery;
pub mod youtube_web_search;

pub mod artist_alias_discovery;
pub mod artist_credit_aliases;
pub mod artists;
pub mod bandcamp;
pub mod bandcamp_artist_catalog;
pub mod bandcamp_artist_http;
pub mod bandcamp_artist_listing;
pub mod catalog_artist_crosswalk;
pub mod collection_sources;
pub mod connections;
pub mod discogs_release_lexical_aliases;
pub mod metadata;
pub mod monochrome;
pub mod recording_match_context;
pub mod remote_playlists;
pub mod slskd;
pub mod source_fallback;
pub mod youtube_music;

pub mod local_lyrics;
pub mod lyrics;
pub mod lyrics_aliases;
pub mod lyrics_autoplay_metadata;
pub mod lyrics_discovery;
pub mod lyrics_translation;
pub mod media;
pub mod media_context_lookup;
pub mod radio;
pub mod youtube_autoplay_metadata;

// Facade paths used by modules moved from the app crate.
#[cfg(test)]
pub(crate) use burrata_core::playback_failure;
pub(crate) use burrata_core::recording_filename;
pub(crate) use burrata_core::{
    legacy_discogs_credit, matching, metadata_normalization, models, recording_identity,
    recording_match_aliases, spotify_catalog_identity, youtube_recording_metadata,
};
pub(crate) use burrata_store::{spotify_mb_crosswalk, storage, storage::Store};

#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub mod test_support {
    use burrata_store::{hooks::NoopStoreHooks, storage::Store};
    use std::{path::Path, sync::Arc};

    pub fn open_store(path: &Path) -> Result<Store, String> {
        Store::open(path, Arc::new(NoopStoreHooks)).map_err(|error| error.to_string())
    }

    /// Key analyzer stand-in for tests that never link LibKeyFinder: reports
    /// LibKeyFinder's SILENCE value, so no key is ever assigned.
    pub struct StubKeyAnalyzer;
    impl crate::media::KeyAnalyzer for StubKeyAnalyzer {
        fn analyze(&self, _: &[f32], _: u32) -> (i32, f64, f64) {
            (24, 0.0, 0.0)
        }
    }

    /// Reports one fixed classification for every window (LibKeyFinder enum value,
    /// profile fit, margin) so the consensus and retag paths can be exercised.
    pub struct FixedKeyAnalyzer(pub i32, pub f64, pub f64);
    impl crate::media::KeyAnalyzer for FixedKeyAnalyzer {
        fn analyze(&self, _: &[f32], _: u32) -> (i32, f64, f64) {
            (self.0, self.1, self.2)
        }
    }

    pub fn stub_key_analyzer() -> std::sync::Arc<dyn crate::media::KeyAnalyzer> {
        std::sync::Arc::new(StubKeyAnalyzer)
    }

    /// Trace sink for tests that only need a pass-through handle.
    pub(crate) struct NoopTrace;
    impl crate::trace_sink::SourceTraceSink for NoopTrace {
        fn event(&self, _: &'static str, _: &str, _: serde_json::Value) {}
        fn remember_fresh_exact_catalog_track(
            &self,
            _: &crate::models::Track,
            _: crate::models::Track,
        ) -> bool {
            false
        }
        fn remember_fresh_exact_alias_track(
            &self,
            _: &crate::models::Track,
            _: crate::models::Track,
        ) -> bool {
            false
        }
    }

    /// Test double with the app `SourceTrace`'s request-local exact-track slots
    /// (same acceptance rules); the real type stays in the app crate.
    #[derive(Default)]
    pub(crate) struct RecordingTrace {
        catalog: std::sync::Mutex<Option<crate::models::Track>>,
        alias: std::sync::Mutex<Option<(crate::models::Track, crate::models::Track)>>,
    }
    fn exact_catalog_matches(
        original: &crate::models::Track,
        fresh: &crate::models::Track,
    ) -> bool {
        original.provider == "spotify"
            && fresh.provider == original.provider
            && !original.provider_id.is_empty()
            && fresh.provider_id == original.provider_id
            && fresh.id == format!("spotify:{}", original.provider_id)
            && fresh.source_url
                == format!("https://open.spotify.com/track/{}", original.provider_id)
    }
    impl RecordingTrace {
        pub(crate) fn take_fresh_exact_catalog_track(
            &self,
            original: &crate::models::Track,
        ) -> Option<crate::models::Track> {
            let mut slot = self.catalog.lock().ok()?;
            let fresh = slot.as_ref()?;
            if !exact_catalog_matches(original, fresh) {
                return None;
            }
            slot.take()
        }
        pub(crate) fn fresh_exact_alias_track(
            &self,
            original: &crate::models::Track,
        ) -> Option<crate::models::Track> {
            let slot = self.alias.lock().ok()?;
            let (request, hydrated) = slot.as_ref()?;
            if request != original
                || !crate::artist_credit_aliases::exact_spotify_request_matches_hydrated_credits(
                    original, hydrated,
                )
            {
                return None;
            }
            Some(hydrated.clone())
        }
    }
    impl crate::trace_sink::SourceTraceSink for RecordingTrace {
        fn event(&self, _: &'static str, _: &str, _: serde_json::Value) {}
        fn remember_fresh_exact_catalog_track(
            &self,
            original: &crate::models::Track,
            fresh: crate::models::Track,
        ) -> bool {
            if !exact_catalog_matches(original, &fresh) {
                return false;
            }
            self.catalog
                .lock()
                .map(|mut slot| {
                    *slot = Some(fresh);
                    true
                })
                .unwrap_or(false)
        }
        fn remember_fresh_exact_alias_track(
            &self,
            original: &crate::models::Track,
            hydrated: crate::models::Track,
        ) -> bool {
            if !crate::artist_credit_aliases::exact_spotify_request_matches_hydrated_credits(
                original, &hydrated,
            ) {
                return false;
            }
            self.alias
                .lock()
                .map(|mut slot| {
                    *slot = Some((original.clone(), hydrated));
                    true
                })
                .unwrap_or(false)
        }
    }
}

#[cfg(test)]
#[path = "../../burrata-core/src/spotify_catalog_identity_test_fixtures.rs"]
pub(crate) mod spotify_catalog_identity_test_fixtures;
