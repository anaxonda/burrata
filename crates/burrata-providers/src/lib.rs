//! Tauri-free provider clients for Burrata. Depends on `burrata-core` and
//! `burrata-store`, never on the app or Tauri.

#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

pub mod artwork_cache;
pub mod browser_snapshot;
pub mod diagnostic_metrics;
pub mod dictionaries;
pub mod directory_browser;
pub mod env;
pub mod library_files;
pub mod tools;
pub mod trace_sink;
pub mod traxsource_clock;
pub mod wiktionary;
pub mod youtube_extraction_estimate;

pub use env::ProviderEnv;
pub mod google_lyrics;
pub mod import_metadata;
pub mod isrc_crosswalk;
pub mod jellyfin_client;
pub mod lidarr_metadata;
pub mod monochrome_resolver;
pub mod net_safety;
pub mod playback_diagnostics;
pub mod playback_diagnostics_context;
pub mod playback_purpose;
pub mod playback_util;
pub mod preview_audio;
pub mod provider_read_requests;
pub mod provider_transport;
pub mod providers;
pub mod recognition_pause;
pub mod recognized_length;
pub mod recording_match;
pub mod spotify_role_diagnostics;
pub mod store_hooks;
pub mod subsonic_cache;
pub mod subsonic_client;
pub mod subsonic_login;
pub mod youtube_download_recovery;
pub mod youtube_public_catalog;
pub mod youtube_upload_date;
pub mod youtube_web_search;

pub mod album_fallback;
pub mod artist_alias_discovery;
pub mod artist_alias_lookup;
pub mod artist_credit_aliases;
pub mod artist_text;
pub mod artists;
pub mod bandcamp;
pub mod bandcamp_artist_catalog;
pub mod bandcamp_artist_http;
pub mod bandcamp_artist_listing;
pub mod catalog_artist_crosswalk;
pub mod collection_sources;
pub mod connections;
pub mod discogs_release_lexical_aliases;
mod lastfm_read;
pub mod managed_slskd_settings;
pub mod metadata;
pub mod monochrome;
mod native_names;
pub mod recording_match_context;
pub mod regional_song_chart;
pub mod remote_playlists;
#[cfg(test)]
mod script_pair_tests;
pub mod setlistfm;
pub mod slskd;
pub mod soulseek_share;
pub mod source_fallback;
pub mod source_inspection;
pub mod youtube_music;
pub mod youtube_music_album_crosswalk;

pub mod discovery;
pub mod local_lyrics;
pub mod lyrics;
pub mod lyrics_aliases;
pub mod lyrics_autoplay_metadata;
pub mod lyrics_discovery;
pub(crate) mod lyrics_forms;
pub mod lyrics_further;
pub mod lyrics_translation;
pub(crate) mod lyrics_youtube;
pub mod media;
pub mod media_context_lookup;
pub mod radio;
pub mod radio_song;
pub mod radio_world;
pub mod search_names;
pub mod song_artwork;
pub mod youtube_autoplay_metadata;
pub mod youtube_channel;
pub mod youtube_display_resolver;
pub mod youtube_enrichment;
pub mod youtube_enrichment_apply;
pub mod youtube_enrichment_runner;

pub mod acoustid_verification;
pub mod acquisition;
pub mod acquisition_host;
pub mod album_excerpt_audio;
pub mod android_ytdlp;
pub mod archive78;
pub mod artist_artwork_chain;
pub mod audio_recognition;
pub mod automation_resolve;
pub mod bandcamp_fallback;
pub mod catalog_artist_corroboration;
pub mod catalog_artist_matching;
pub mod chapter_hydration;
pub mod compilation_excerpt;
pub mod discogs_duration_orchestration;
pub mod download_verification;
pub mod library_copy;
pub mod managed_youtube;
pub mod monochrome_playback;
pub mod monochrome_verification;
pub mod musicbrainz_apple_disc;
pub mod musicbrainz_video_link;
pub mod playback_sources;
pub mod playback_sources_host;
pub mod playing_track_detections;
pub mod playlist_audio_candidate;
pub mod playlist_dry_run;
pub mod playlist_preferences;
pub mod recording_verification;
pub mod relisten;
pub mod resolved_source;
pub mod search_result_preparation;
pub mod sidebar_layout;
pub mod source_preparation;
pub mod traxsource_duration_proof;
pub mod verification_staging;
pub mod verified_source;
pub mod youtube_direct_experiment;
pub mod youtube_support;
pub mod youtube_transcript;

#[cfg(test)]
#[path = "../../burrata-core/src/spotify_catalog_identity_test_fixtures.rs"]
pub(crate) mod spotify_catalog_identity_fixtures;

// Facade paths used by modules moved from the app crate.
pub(crate) use burrata_core::recording_filename;
pub(crate) use burrata_core::{
    background_work_policy, classical_movement_title, legacy_discogs_credit, matching,
    metadata_normalization, models, playback_failure, recording_identity, recording_match_aliases,
    search_plan, spotify_catalog_identity, youtube_recording_metadata,
};
pub(crate) use burrata_store::{spotify_mb_crosswalk, storage, storage::Store};

#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub mod test_support {
    use burrata_store::{hooks::NoopStoreHooks, storage::Store};
    use std::{path::Path, sync::Arc};

    #[cfg(test)]
    pub(crate) fn assert_loopback(url: &reqwest::Url) {
        assert!(
            matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")),
            "provider test attempted a non-loopback request to {:?}",
            url.host_str()
        );
    }

    pub fn open_store(path: &Path) -> Result<Store, String> {
        Store::open(path, Arc::new(NoopStoreHooks)).map_err(|error| error.to_string())
    }

    pub fn soulseek_recognition<T>(
        store: &Store,
        track: &crate::models::Track,
        candidate: &crate::models::Candidate,
        result: Result<T, String>,
    ) -> Result<Option<T>, String> {
        crate::playback_sources::ai_match::soulseek::recognition(store, track, candidate, result)
    }

    pub fn soulseek_refused(
        store: &Store,
        track: &crate::models::Track,
        candidate: &crate::models::Candidate,
    ) -> bool {
        crate::playback_sources::ai_match::soulseek::refused(store, track, candidate)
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

    /// Event sink that records every emitted event in order.
    #[derive(Default)]
    pub struct RecordingEventSink {
        events: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
    }
    impl RecordingEventSink {
        pub fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self::default())
        }
        pub fn events(&self) -> Vec<(String, serde_json::Value)> {
            self.events.lock().unwrap().clone()
        }
    }
    impl burrata_core::event_sink::EventSink for RecordingEventSink {
        fn emit_json(&self, event: &str, payload: serde_json::Value) {
            self.events
                .lock()
                .unwrap()
                .push((event.to_owned(), payload));
        }
    }

    /// Acquisition host for tests that never reach the app's engine: stub key
    /// analyzer, no playback ownership, no fingerprint stamping, no tagger or
    /// analysis queue, and unavailable staged recognition / AAC transport.
    pub struct StubAcquisitionHost;
    #[async_trait::async_trait]
    impl crate::acquisition_host::AcquisitionHost for StubAcquisitionHost {
        fn key_analyzer(&self) -> std::sync::Arc<dyn crate::media::KeyAnalyzer> {
            stub_key_analyzer()
        }
        fn new_source_trace(&self) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
        fn stamp_registered_asset_fingerprint(
            &self,
            _: &Store,
            _: &mut crate::models::LocalAsset,
        ) -> Result<bool, String> {
            Ok(false)
        }
        fn queue_autotag(&self, _: &str) {}
        fn queue_analysis(&self, _: Vec<String>) {}
        async fn verify_staged_file(
            &self,
            _: &Store,
            _: &crate::models::Track,
            _: &crate::models::Track,
            _: &tempfile::TempDir,
            _: &Path,
            _: bool,
            _: crate::recording_match::MatchLevel,
            _: &tokio::sync::watch::Receiver<bool>,
        ) -> Result<Box<dyn crate::acquisition_host::StagedVerification>, String> {
            Err("Staged recognition is unavailable in this host".into())
        }
        fn playback_sources(
            &self,
        ) -> std::sync::Arc<dyn crate::playback_sources_host::PlaybackSourcesHost> {
            std::sync::Arc::new(StubPlaybackSourcesHost)
        }
        async fn resolve_explicit_aac(
            &self,
            _: &str,
            _: u64,
            _: tokio::sync::watch::Receiver<bool>,
        ) -> Result<crate::acquisition_host::ExplicitAac, crate::acquisition_host::ExplicitAacFailure>
        {
            Err(crate::acquisition_host::ExplicitAacFailure {
                code: "HOST_UNAVAILABLE",
                stage: "host",
            })
        }
    }
    /// Playback-resolver host for tests with no app: nothing paused, no media
    /// servers, no playlist parser, no discovery and no managed helper.
    pub struct StubPlaybackSourcesHost;
    #[async_trait::async_trait]
    impl crate::playback_sources_host::PlaybackSourcesHost for StubPlaybackSourcesHost {
        fn background_source_preparation_paused(&self, _: &Store) -> bool {
            false
        }
        fn record_failure(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: crate::playback_failure::FailureCategory,
            _: &str,
        ) {
        }
        fn media_server(
            &self,
            _: &crate::acquisition::AcquisitionManager,
            _: &str,
        ) -> Option<std::sync::Arc<dyn crate::playback_sources_host::MediaServerPlayback>> {
            None
        }
        async fn resolve_portable_candidate(
            &self,
            _: &Store,
            _: &crate::acquisition::AcquisitionManager,
            _: &crate::models::Track,
            _: &crate::models::Settings,
            _: tokio::sync::watch::Receiver<bool>,
        ) -> Result<Option<crate::models::Candidate>, String> {
            Ok(None)
        }
        async fn enrich_deezer_search_track(
            &self,
            _: &crate::models::Track,
            _: tokio::time::Instant,
        ) -> Option<(
            crate::models::Track,
            crate::isrc_crosswalk::CrosswalkRecording,
        )> {
            None
        }
        async fn find_deezer_release_recording(
            &self,
            _: &crate::models::Track,
            _: tokio::time::Instant,
        ) -> Option<crate::isrc_crosswalk::CrosswalkRecording> {
            None
        }
        fn ensure_youtube_provider(
            &self,
        ) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
            None
        }
    }

    pub fn stub_acquisition_host() -> std::sync::Arc<dyn crate::acquisition_host::AcquisitionHost> {
        std::sync::Arc::new(StubAcquisitionHost)
    }

    /// Trace sink for tests that only need a pass-through handle.
    pub struct NoopTrace;
    impl crate::trace_sink::SourceTraceSink for NoopTrace {
        fn event_scoped(&self, _: &'static str, _: serde_json::Value) {}
        fn is_enabled(&self) -> bool {
            false
        }
        fn elapsed_ms(&self) -> u128 {
            0
        }
        fn exact_release_projection(&self) -> bool {
            false
        }
        fn alternate_youtube_client(&self) -> bool {
            false
        }
        fn skip_youtube_forbidden_retry(&self) -> bool {
            false
        }
        fn can_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn try_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn isrc_crosswalk_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn lastfm_catalog_retrieval_query(&self) -> Option<String> {
            None
        }
        fn playback_release_retrieval_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn provider_search_timeout(&self, _: &str) -> Option<std::time::Duration> {
            None
        }
        fn remember_lastfm_catalog_leads(
            &self,
            _: &crate::models::Track,
            _: &[crate::models::Candidate],
        ) {
        }
        fn verified_search_titles(&self) -> Vec<String> {
            Vec::new()
        }
        fn record_resolved_assessment(&self, _: &str, _: &crate::recording_match::MatchAssessment) {
        }
        fn with_event_provider(&self, _: &str) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
        fn with_shared_lookup(&self, _: uuid::Uuid) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
        fn resolution_id(&self) -> uuid::Uuid {
            uuid::Uuid::nil()
        }
        fn fresh_exact_alias_track(
            &self,
            _: &crate::models::Track,
        ) -> Option<crate::models::Track> {
            None
        }
        fn to_handle(&self) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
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
        fn event_scoped(&self, _: &'static str, _: serde_json::Value) {}
        fn is_enabled(&self) -> bool {
            false
        }
        fn elapsed_ms(&self) -> u128 {
            0
        }
        fn exact_release_projection(&self) -> bool {
            false
        }
        fn alternate_youtube_client(&self) -> bool {
            false
        }
        fn skip_youtube_forbidden_retry(&self) -> bool {
            false
        }
        fn can_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn try_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn isrc_crosswalk_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn lastfm_catalog_retrieval_query(&self) -> Option<String> {
            None
        }
        fn playback_release_retrieval_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn provider_search_timeout(&self, _: &str) -> Option<std::time::Duration> {
            None
        }
        fn remember_lastfm_catalog_leads(
            &self,
            _: &crate::models::Track,
            _: &[crate::models::Candidate],
        ) {
        }
        fn verified_search_titles(&self) -> Vec<String> {
            Vec::new()
        }
        fn record_resolved_assessment(&self, _: &str, _: &crate::recording_match::MatchAssessment) {
        }
        fn with_event_provider(&self, _: &str) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
        fn with_shared_lookup(&self, _: uuid::Uuid) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
        fn resolution_id(&self) -> uuid::Uuid {
            uuid::Uuid::nil()
        }
        fn fresh_exact_alias_track(
            &self,
            original: &crate::models::Track,
        ) -> Option<crate::models::Track> {
            RecordingTrace::fresh_exact_alias_track(self, original)
        }
        fn to_handle(&self) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(NoopTrace)
        }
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

pub mod album_ranking;
pub mod catalog_links;
#[cfg(test)]
#[path = "../../burrata-core/src/spotify_catalog_identity_test_fixtures.rs"]
pub(crate) mod spotify_catalog_identity_test_fixtures;
