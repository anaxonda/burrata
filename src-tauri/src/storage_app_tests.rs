//! Store tests that need the app's real `StoreHooks` or app-only code (aliases,
//! playback reconciliation, browser snapshot validation, startup backfill).
//! Moved out of `burrata-store` in step P5; they open the store through
//! `storage_open::open_store`, which installs `AppStoreHooks`.

mod local_matches {
    use crate::models::*;
    use crate::storage_open::open_store;
    use burrata_store::storage::*;

    fn db() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir.path().join("local-matches.sqlite")).unwrap();
        (dir, store)
    }

    fn track(id: &str, provider: &str, title: &str, artist: &str, duration: Option<f64>) -> Track {
        Track {
            id: format!("{provider}:{id}"),
            provider: provider.into(),
            provider_id: id.into(),
            source_url: format!("https://example.test/{provider}/{id}"),
            title: title.into(),
            artist: artist.into(),
            duration_seconds: duration,
            ..Default::default()
        }
    }

    fn request() -> Track {
        let mut track = track(
            "1234567890123456789012",
            "spotify",
            "Baba - Extended Mix",
            "Amadou & Mariam",
            Some(294.214),
        );
        track.album = Some("Requested Provider Album".into());
        track
    }

    fn asset(
        id: &str,
        title: &str,
        version: Option<&str>,
        artist: &str,
        duration: Option<f64>,
        isrc: Option<&str>,
        path: &std::path::Path,
        create_file: bool,
    ) -> LocalAsset {
        if create_file {
            std::fs::write(path, b"registered local audio fixture").unwrap();
        }
        let hash = if create_file {
            burrata_core::file_identity::hash_file(path).unwrap()
        } else {
            format!("hash-{id}")
        };
        let mut track = track(&format!("asset-{id}"), "local", title, artist, duration);
        track.version = version.map(str::to_owned);
        track.isrc = isrc.map(str::to_owned);
        track.album = Some("File Tag Album".into());
        track.bpm = Some(99.);
        track.key = Some("Cm".into());
        LocalAsset {
            id: id.into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash,
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: Some(24),
            duration_seconds: duration,
            size_bytes: Some(1024),
            bitrate_origin: Some("stream".into()),
            processing: "managed copy".into(),
            track,
        }
    }

    fn add_matching_asset(dir: &tempfile::TempDir, store: &Store, id: &str) {
        let path = dir.path().join(format!("{id}.flac"));
        store
            .save_asset(&asset(
                id,
                "Baba",
                Some("Extended Mix"),
                "Amadou & Mariam",
                Some(294.2405),
                None,
                &path,
                true,
            ))
            .unwrap();
    }

    fn page(
        store: &Store,
        view: &str,
        collection_id: Option<&str>,
        availability: Option<&str>,
        provider: Option<&str>,
    ) -> Vec<Track> {
        store
            .list_tracks_page(
                view,
                collection_id,
                100,
                0,
                None,
                None,
                None,
                None,
                None,
                availability,
                provider,
            )
            .unwrap()
            .0
    }

    fn verified_spotify_bulgarian_track() -> Track {
        Track {
            id: "spotify:aaaaaaaaaaaaaaaaaaaaaa".into(),
            provider: "spotify".into(),
            provider_id: "aaaaaaaaaaaaaaaaaaaaaa".into(),
            source_url: "https://open.spotify.com/track/aaaaaaaaaaaaaaaaaaaaaa".into(),
            title: "Mir Stanke Le".into(),
            artist: "Bulgarian State Television Female Choir".into(),
            duration_seconds: Some(190.0),
            isrc: Some("USNO18716511".into()),
            provenance: serde_json::json!({
                "catalog":{"verified":true,"provider":"spotify","providerId":"aaaaaaaaaaaaaaaaaaaaaa","artistCount":1,"artists":[{"provider":"spotify","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"Bulgarian State Television Female Choir"}]},
                "remoteCatalog":{"trackId":"aaaaaaaaaaaaaaaaaaaaaa","title":"Mir Stanke Le","artist":"Bulgarian State Television Female Choir","durationSeconds":190.0,"isrc":"USNO18716511","artistCount":1,"artistRefs":[{"provider":"spotify","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"Bulgarian State Television Female Choir"}]}
            }),
            ..Default::default()
        }
    }

    fn install_verified_spotify_bulgarian_alias(store: &Store, request: &Track) {
        let recording_id = "00000000-0000-4000-8000-000000000091";
        let artist_id = "00000000-0000-4000-8000-000000000092";
        let recording = serde_json::json!({
            "id":recording_id,"title":request.title,"length":190000,"isrcs":["USNO18716511"],
            "artist-credit":[{"name":"Bulgarian State Television Female Choir","joinphrase":"","artist":{"id":artist_id,"name":"The Bulgarian State Radio and Television Female Vocal Choir"}}]
        });
        let profile = serde_json::json!({
            "id":artist_id,"name":"The Bulgarian State Radio and Television Female Vocal Choir",
            "aliases":[{"name":"Bulgarian State Television Female Choir"}],
            "relations":[{"url":{"resource":"https://open.spotify.com/artist/bbbbbbbbbbbbbbbbbbbbbb"}}]
        });
        store
            .set_provider_cache(
                "artists.spotify-recording-credit-crosswalk.musicbrainz-recording",
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                "artists.spotify-recording-credit-crosswalk.musicbrainz-artist",
                artist_id,
                &profile,
                3600,
            )
            .unwrap();
        crate::artist_credit_aliases::write_verified_spotify_artist_credit_recording(
            store,
            request,
            recording_id,
        )
        .unwrap();
    }

    fn verified_spotify_two_performer_track() -> Track {
        crate::spotify_catalog_identity::test_fixtures::two_performer_track()
    }

    fn install_verified_two_performer_alias(store: &Store, request: &Track) {
        let recording_id = "00000000-0000-4000-8000-000000000093";
        let first_artist_id = "00000000-0000-4000-8000-000000000094";
        let second_artist_id = "00000000-0000-4000-8000-000000000095";
        let recording = serde_json::json!({
            "id":recording_id,"title":request.title,"length":190000,"isrcs":["USNO18716512"],
            "artist-credit":[
                {"name":"Choir Alpha","joinphrase":" & ","artist":{"id":first_artist_id,"name":"The Alpha Choir"}},
                {"name":"Choir Beta","joinphrase":"","artist":{"id":second_artist_id,"name":"The Beta Choir"}}
            ]
        });
        for (artist_id, canonical, spotify_id, alias) in [
            (
                first_artist_id,
                "The Alpha Choir",
                "bbbbbbbbbbbbbbbbbbbbbb",
                "Choir Alpha",
            ),
            (
                second_artist_id,
                "The Beta Choir",
                "dddddddddddddddddddddd",
                "Choir Beta",
            ),
        ] {
            let profile = serde_json::json!({
                "id":artist_id,"name":canonical,"aliases":[{"name":alias}],
                "relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify_id}")}}]
            });
            store
                .set_provider_cache(
                    "artists.spotify-recording-credit-crosswalk.musicbrainz-artist",
                    artist_id,
                    &profile,
                    3600,
                )
                .unwrap();
        }
        store
            .set_provider_cache(
                "artists.spotify-recording-credit-crosswalk.musicbrainz-recording",
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        crate::artist_credit_aliases::write_verified_spotify_artist_credit_recording(
            store,
            request,
            recording_id,
        )
        .unwrap();
    }

    fn add_bulgarian_asset(
        dir: &tempfile::TempDir,
        store: &Store,
        id: &str,
        duration: f64,
        version: Option<&str>,
    ) {
        let path = dir.path().join(format!("{id}.flac"));
        store
            .save_asset(&asset(
                id,
                "Mir Stanke Le",
                version,
                "The Bulgarian State Radio and Television Female Vocal Choir",
                Some(duration),
                Some("USNO18716511"),
                &path,
                true,
            ))
            .unwrap();
    }

    #[test]
    fn verified_spotify_musicbrainz_artist_alias_enables_bounded_local_reuse_and_availability() {
        let (dir, store) = db();
        let request = verified_spotify_bulgarian_track();
        store.save_track(&request).unwrap();
        install_verified_spotify_bulgarian_alias(&store, &request);
        add_bulgarian_asset(&dir, &store, "bulgarian-verified", 191.0, None);

        let aliases = crate::artist_credit_aliases::cached_local_playback_artist_aliases(
            &store.lock_connection().unwrap(),
            &request,
        );
        assert!(
            aliases.tracks().iter().any(|alias| {
                alias.artist == "The Bulgarian State Radio and Television Female Vocal Choir"
            }),
            "verified crosswalk must produce the local credited spelling; got: {:?}",
            aliases
                .tracks()
                .iter()
                .map(|alias| &alias.artist)
                .collect::<Vec<_>>()
        );
        let candidate_asset = asset(
            "bulgarian-verified",
            "Mir Stanke Le",
            None,
            "The Bulgarian State Radio and Television Female Vocal Choir",
            Some(191.0),
            Some("USNO18716511"),
            &dir.path().join("bulgarian-verified.flac"),
            false,
        );
        assert!(
            burrata_store::storage::local_matches::accepts_with_aliases(
                &request,
                &candidate_asset,
                &Settings::default(),
                &aliases,
            ),
            "verified spelling is available but exact scorer rejects it"
        );

        let loaded = store.get_track(&request.id).unwrap().unwrap();
        assert_eq!(loaded.asset_id.as_deref(), Some("bulgarian-verified"));
        assert_eq!(
            loaded.local_path.as_deref(),
            Some(
                dir.path()
                    .join("bulgarian-verified.flac")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert!(page(&store, "library", None, Some("local"), None)
            .iter()
            .any(|track| track.id == request.id));
    }

    #[test]
    fn verified_multi_performer_alias_keeps_structured_credit_boundaries() {
        let (dir, store) = db();
        let request = verified_spotify_two_performer_track();
        store.save_track(&request).unwrap();
        install_verified_two_performer_alias(&store, &request);
        let path = dir.path().join("two-performer.flac");
        store
            .save_asset(&asset(
                "two-performer",
                "Song of Two Choirs",
                None,
                "The Alpha Choir & The Beta Choir",
                Some(191.0),
                Some("USNO18716512"),
                &path,
                true,
            ))
            .unwrap();

        let loaded = store.get_track(&request.id).unwrap().unwrap();
        assert_eq!(loaded.asset_id.as_deref(), Some("two-performer"));
    }

    #[test]
    fn local_artist_alias_requires_verified_crosswalk_and_exact_version_and_runtime() {
        for (id, verified, duration, version) in [
            ("unverified", false, 191.0, None),
            ("wrong-runtime", true, 197.0, None),
            ("wrong-version", true, 191.0, Some("Live")),
        ] {
            let (dir, store) = db();
            // Strict: new profiles default to Flexible, whose wider runtime
            // tolerance is covered separately.
            let mut settings = store.settings().unwrap();
            settings.matching_level = burrata_core::recording_match::MatchLevel::Balanced;
            store.save_settings(&settings).unwrap();
            let request = verified_spotify_bulgarian_track();
            store.save_track(&request).unwrap();
            if verified {
                install_verified_spotify_bulgarian_alias(&store, &request);
            }
            add_bulgarian_asset(&dir, &store, id, duration, version);
            let loaded = store.get_track(&request.id).unwrap().unwrap();
            assert!(
                loaded.asset_id.is_none(),
                "{id} must not reuse a local file"
            );
            assert!(
                loaded.local_path.is_none(),
                "{id} must not expose a local path"
            );
        }

        let (dir, store) = db();
        let mut request = verified_spotify_bulgarian_track();
        request.title = "Mir Stanke Le (Harvest Song from Thrace)".into();
        request.provenance["remoteCatalog"]["title"] = serde_json::json!(request.title);
        store.save_track(&request).unwrap();
        install_verified_spotify_bulgarian_alias(&store, &request);
        add_bulgarian_asset(&dir, &store, "unknown-title-gloss", 191.0, None);
        let loaded = store.get_track(&request.id).unwrap().unwrap();
        assert!(loaded.asset_id.is_none());
        assert!(loaded.local_path.is_none());
    }

    #[test]
    fn ambiguous_files_matching_a_verified_artist_alias_fail_closed() {
        let (dir, store) = db();
        let request = verified_spotify_bulgarian_track();
        store.save_track(&request).unwrap();
        install_verified_spotify_bulgarian_alias(&store, &request);
        add_bulgarian_asset(&dir, &store, "bulgarian-one", 191.0, None);
        add_bulgarian_asset(&dir, &store, "bulgarian-two", 191.0, None);
        let loaded = store.get_track(&request.id).unwrap().unwrap();
        assert!(loaded.asset_id.is_none());
        assert!(loaded.local_path.is_none());
        assert!(!page(&store, "library", None, Some("local"), None)
            .iter()
            .any(|track| track.id == request.id));
    }

    #[test]
    fn manually_edited_artist_invalidates_cached_alias_even_when_listing_json_is_stale() {
        let (dir, store) = db();
        let original = verified_spotify_bulgarian_track();
        store.save_track(&original).unwrap();
        install_verified_spotify_bulgarian_alias(&store, &original);
        add_bulgarian_asset(&dir, &store, "bulgarian-manual-artist", 191.0, None);

        let mut edited = original.clone();
        edited.artist = "Different manually edited artist".into();
        let saved = store.update_track(&edited).unwrap();
        assert_eq!(saved.artist, edited.artist);
        assert_eq!(saved.provenance["manualFields"]["artist"], true);
        assert!(
            saved.asset_id.is_none(),
            "a stale raw listing must not restore the cached alias"
        );
        assert!(saved.local_path.is_none());
    }

    #[test]
    fn retained_cross_file_playback_hint_is_rechecked_for_title_version_mode_and_source_lock() {
        let (dir, store) = db();
        let requested = request();
        store.save_track(&requested).unwrap();
        add_matching_asset(&dir, &store, "preflight-baba-file");
        let retained = store.get_track(&requested.id).unwrap().unwrap();
        assert_eq!(retained.asset_id.as_deref(), Some("preflight-baba-file"));
        assert!(retained.local_path.is_some());

        let mut changed_title = retained.clone();
        changed_title.title = "Different Song".into();
        let prepared =
            crate::playback_sources::reconcile_stale_local_asset(&store, &changed_title, false)
                .unwrap();
        assert!(
            prepared.local_path.is_none(),
            "a stale title must drop the retained file hint"
        );
        assert!(prepared.asset_id.is_none());

        let mut changed_version = retained.clone();
        changed_version.version = Some("Live Mix".into());
        let prepared =
            crate::playback_sources::reconcile_stale_local_asset(&store, &changed_version, false)
                .unwrap();
        assert!(
            prepared.local_path.is_none(),
            "a stale version must drop the retained file hint"
        );
        assert!(prepared.asset_id.is_none());

        let mut settings = store.settings().unwrap();
        // Exact is no longer a user setting: saving it stores Strict, which
        // keeps this no-ISRC hint.
        settings.matching_level = burrata_core::recording_match::MatchLevel::Exact;
        store.save_settings(&settings).unwrap();
        assert_eq!(
            store.settings().unwrap().matching_level,
            burrata_core::recording_match::MatchLevel::Balanced
        );
        let prepared =
            crate::playback_sources::reconcile_stale_local_asset(&store, &retained, false).unwrap();
        assert!(prepared.local_path.is_some());

        settings.matching_level = burrata_core::recording_match::MatchLevel::Balanced;
        store.save_settings(&settings).unwrap();
        assert!(store
            .get_track(&requested.id)
            .unwrap()
            .unwrap()
            .local_path
            .is_some());
        let mut explicit_lock = requested;
        explicit_lock.provenance["explicitSourceLock"] = serde_json::Value::Bool(true);
        let prepared =
            crate::playback_sources::reconcile_stale_local_asset(&store, &explicit_lock, false)
                .unwrap();
        assert!(
            prepared.local_path.is_none(),
            "a pathless explicit lock must not discover a cross-file"
        );
        assert!(prepared.asset_id.is_none());
    }

    #[test]
    fn reviewed_portable_source_disables_cross_file_hydration_and_preflight_reuse() {
        let (dir, store) = db();
        let mut requested = request();
        requested.provenance["portablePlaybackSource"] = serde_json::json!({
            "provider": "monochrome",
            "sourceId": "reviewed-source",
            "matchingLevel": "exact",
            "sourceHash": "a".repeat(64)
        });
        store.save_track(&requested).unwrap();
        add_matching_asset(&dir, &store, "portable-locked-file");

        let loaded = store.get_track(&requested.id).unwrap().unwrap();
        assert!(loaded.asset_id.is_none());
        assert!(loaded.local_path.is_none());

        let mut queued_with_retained_file = requested;
        queued_with_retained_file.asset_id = Some("portable-locked-file".into());
        queued_with_retained_file.local_path = Some(
            dir.path()
                .join("portable-locked-file.flac")
                .to_string_lossy()
                .into_owned(),
        );
        queued_with_retained_file.local_availability = "available".into();
        let prepared = crate::playback_sources::reconcile_stale_local_asset(
            &store,
            &queued_with_retained_file,
            true,
        )
        .unwrap();
        assert!(prepared.asset_id.is_none());
        assert!(prepared.local_path.is_none());
    }
}

mod storage_tests {
    use crate::models::*;
    use crate::storage_open::open_store;
    use burrata_core::browser_import::{BrowserImportResult, BrowserSnapshot};
    use burrata_store::storage::*;
    use rusqlite::params;
    use rusqlite::Connection;
    use std::path::Path;
    use std::sync::Arc;

    fn db() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = open_store(&d.path().join("library.sqlite")).unwrap();
        (d, s)
    }

    fn track(id: &str, version: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            artist: "Artist".into(),
            title: "Title".into(),
            version: Some(version.into()),
            ..Default::default()
        }
    }

    fn asset(id: &str, track: &Track, path: &Path, hash: &str) -> LocalAsset {
        LocalAsset {
            id: id.into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: hash.into(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: Some(24),
            duration_seconds: Some(180.0),
            size_bytes: Some(1024),
            bitrate_origin: Some("stream".into()),
            processing: "managed copy".into(),
            track: track.clone(),
        }
    }

    #[test]
    fn flexible_excerpt_publication_is_transactional_policy_scoped_and_preserves_catalog_row() {
        let (directory, store) = db();
        let mut requested = track("excerpt-policy", "");
        requested.title = "Verified soundtrack recording".into();
        requested.duration_seconds = Some(180.0);
        requested.album = Some("Fixture Album".into());
        store.save_track(&requested).unwrap();
        let raw_before: String = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1",
                [&requested.id],
                |row| row.get(0),
            )
            .unwrap();

        let mut settings = store.settings().unwrap();
        settings.matching_level = burrata_core::recording_match::MatchLevel::Flexible;
        settings.background_source_preparation = true;
        settings.streaming_fallback_enabled = true;
        store.save_settings(&settings).unwrap();
        let proof = crate::compilation_excerpt::test_eligible_excerpt_proof(&requested);
        let request = burrata_core::track_fingerprint::request_fingerprint(
            &requested,
            burrata_core::recording_match::MatchLevel::Flexible,
        );
        let path = directory.path().join("verified-excerpt.flac");
        std::fs::write(&path, b"verified excerpt").unwrap();
        let mut asset_track = requested.clone();
        // `finalize_download` sets the embedded track duration to the actual
        // cut length, which differs slightly from the catalog runtime.
        asset_track.duration_seconds = Some(179.4);
        asset_track.provenance["automaticExcerpt"] = proof["automaticExcerpt"].clone();
        let mut asset = LocalAsset {
            id: "asset-verified-excerpt".into(),
            recording_id: requested.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: burrata_core::file_identity::hash_file(&path).unwrap(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: Some(24),
            duration_seconds: Some(179.4),
            size_bytes: Some(16),
            bitrate_origin: None,
            processing: "verified excerpt".into(),
            track: asset_track,
        };

        assert_ne!(
            burrata_core::track_fingerprint::request_fingerprint(
                &asset.track,
                burrata_core::recording_match::MatchLevel::Flexible
            ),
            request,
            "finalized media duration must not replace catalog request identity"
        );
        crate::compilation_excerpt::restore_requested_track_duration_for_excerpt_asset(
            &mut asset, &requested,
        );
        assert_eq!(asset.track.duration_seconds, Some(180.0));
        assert_eq!(asset.duration_seconds, Some(179.4));

        store.save_flexible_excerpt_asset(&asset, &request).unwrap();
        let hydrated = store.get_track(&requested.id).unwrap().unwrap();
        assert_eq!(hydrated.local_path.as_deref(), Some(path.to_str().unwrap()));
        assert_eq!(
            hydrated.provenance["approximateExcerpt"]["relationship"],
            "probable"
        );
        let raw_after: String = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1",
                [&requested.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            raw_after, raw_before,
            "excerpt proof must not rewrite the catalog listing"
        );

        for level in [
            burrata_core::recording_match::MatchLevel::Balanced,
            burrata_core::recording_match::MatchLevel::Exact,
        ] {
            settings.matching_level = level;
            store.save_settings(&settings).unwrap();
            let hidden = store.get_track(&requested.id).unwrap().unwrap();
            assert!(hidden.local_path.is_none());
            assert!(hidden.provenance.get("approximateExcerpt").is_none());
            let stale_queued =
                crate::playback_sources::reconcile_stale_local_asset(&store, &hydrated, false)
                    .unwrap();
            assert!(stale_queued.local_path.is_none());
            assert!(stale_queued.asset_id.is_none());
            assert!(stale_queued.provenance.get("approximateExcerpt").is_none());
            assert!(store.get_asset_by_id(&asset.id).unwrap().is_some());
        }

        let mut stale_asset = asset.clone();
        stale_asset.id = "asset-stale-policy".into();
        assert!(store
            .save_flexible_excerpt_asset(&stale_asset, &request)
            .is_err());
        assert!(store.get_asset_by_id(&stale_asset.id).unwrap().is_none());
        assert_eq!(raw_after, raw_before);
    }

    #[tokio::test]
    async fn single_asset_projection_backfill_is_pending_then_drives_exact_page_sort_and_filter() {
        let (dir, store) = db();
        let mut source = track("projection-backfill", "");
        source.genre = Some("Projection needle".into());
        store.save_track(&source).unwrap();
        let path = dir.path().join("projection-backfill.flac");
        std::fs::write(&path, b"fixture").unwrap();
        let mut local = source.clone();
        local.bpm = Some(127.0);
        local.key = Some("8A".into());
        store
            .save_asset(&asset(
                "projection-backfill-asset",
                &local,
                &path,
                "projection-backfill-hash",
            ))
            .unwrap();

        let readiness = std::sync::atomic::AtomicBool::new(false);
        let first_wait = tokio::sync::OnceCell::new();
        let first_batch = async {
            crate::wait_for_first_sort_backfill(
                &first_wait,
                &readiness,
                crate::STARTUP_READINESS_TIMEOUT,
            )
            .await;
            store.backfill_sort_availability_batch(10)
        };
        tokio::pin!(first_batch);
        assert!(
            futures_util::FutureExt::now_or_never(first_batch.as_mut()).is_none(),
            "the first projection write must wait for frontend readiness"
        );

        let (source_order_page, _, source_order_state, source_order_pending) = store
            .list_tracks_page_with_sort_state(
                "library",
                None,
                10,
                0,
                None,
                Some("sourceOrder"),
                Some("asc"),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(!source_order_pending);
        assert_eq!(source_order_page.len(), 1);
        assert!(matches!(
            source_order_state,
            Some(SortAvailabilityState::Pending)
        ));

        let (pending_page, _, pending_state, sort_pending) = store
            .list_tracks_page_with_sort_state(
                "library",
                None,
                10,
                0,
                Some("Projection needle"),
                Some("bpm"),
                Some("asc"),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(sort_pending);
        assert!(
            pending_page.is_empty(),
            "never return a partial filtered/sorted page"
        );
        assert!(matches!(
            pending_state,
            Some(SortAvailabilityState::Pending)
        ));

        readiness.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(first_batch.await.unwrap(), 1);
        let projection_before_file_change: String = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT sort_metadata_projection FROM catalog_listings WHERE id=?1",
                [&source.id],
                |row| row.get(0),
            )
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let (ready_page, total, ready_state, ready_pending) = store
            .list_tracks_page_with_sort_state(
                "library",
                None,
                10,
                0,
                Some("Projection needle"),
                Some("bpm"),
                Some("asc"),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(!ready_pending);
        assert_eq!(total, 1);
        assert_eq!(ready_page[0].id, source.id);
        assert_eq!(ready_page[0].bpm, Some(127.0));
        assert_eq!(ready_page[0].local_availability, "missing");
        assert!(matches!(ready_state, Some(SortAvailabilityState::Ready(_))));
        let projection_after_file_change: String = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT sort_metadata_projection FROM catalog_listings WHERE id=?1",
                [&source.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(projection_after_file_change, projection_before_file_change);
    }

    #[test]
    fn radio_identified_track_favorites_accept_canonical_identity_and_reject_malformed_pairs() {
        let (_dir, store) = db();
        let station = burrata_core::radio_types::RadioStation {
            id: "test-station".into(),
            name: "Test Station".into(),
            stream_url: "https://radio.example/stream".into(),
            source_url: "https://radio.example".into(),
            provider: None,
            country: None,
            tags: None,
            homepage_url: None,
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: false,
        };
        let metadata = burrata_core::radio_types::RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: "Artist from radio".into(),
            title: "Identified Song".into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: String::new(),
            observed_at: None,
            metadata_confidence: "fingerprint".into(),
        };
        let identified = crate::playback_history::radio_song_track(&station, &metadata);
        assert!(identified.id.starts_with("radio_song:"));
        assert_eq!(
            identified.id,
            format!("{}:{}", identified.provider, identified.provider_id)
        );

        store.set_favorite(&identified, true).unwrap();
        assert_eq!(
            store.list_favorite_track_ids().unwrap(),
            [identified.id.clone()]
        );
        assert_eq!(
            store.list_tracks("favorites", None).unwrap()[0].id,
            identified.id
        );

        // This matches the former UI bug: the complete listing ID is copied
        // into provider_id, producing radio_song:radio_song:<hash>.
        let mut duplicated_provider_prefix = identified.clone();
        duplicated_provider_prefix.provider_id = duplicated_provider_prefix.id.clone();
        assert_eq!(
            store
                .set_favorite(&duplicated_provider_prefix, true)
                .unwrap_err()
                .to_string(),
            "Invalid track identity"
        );

        let mut mismatched_provider = identified.clone();
        mismatched_provider.provider = "radio".into();
        assert_eq!(
            store
                .set_favorite(&mismatched_provider, true)
                .unwrap_err()
                .to_string(),
            "Invalid track identity"
        );
        assert_eq!(store.list_favorite_track_ids().unwrap(), [identified.id]);
    }

    #[cfg(unix)]
    #[test]
    fn registered_activity_presence_keeps_two_files_of_one_recording_independent() {
        let (dir, store) = db();
        let track = track("activity-presence", "");
        store.save_track(&track).unwrap();
        let preferred_path = dir.path().join("preferred.flac");
        let alternate_path = dir.path().join("alternate.flac");
        let unregistered_path = dir.path().join("unregistered.flac");
        for path in [&preferred_path, &alternate_path, &unregistered_path] {
            std::fs::write(path, b"synthetic audio placeholder").unwrap();
        }
        let preferred = asset(
            "activity-preferred",
            &track,
            &preferred_path,
            "hash-preferred",
        );
        let alternate = asset(
            "activity-alternate",
            &track,
            &alternate_path,
            "hash-alternate",
        );
        store.save_asset(&preferred).unwrap();
        store.save_asset(&alternate).unwrap();
        store
            .set_preferred_track_file(&track.id, &preferred.id)
            .unwrap();
        assert_eq!(
            store
                .get_preferred_track_file(&track.id)
                .unwrap()
                .as_deref(),
            Some(preferred.id.as_str())
        );
        let recording_id = store.recording_id(&track.id).unwrap();
        assert!(store
            .check_downloads_page(std::slice::from_ref(&track.id))
            .unwrap()
            .is_empty());

        let paths = vec![
            preferred.path.clone(),
            alternate.path.clone(),
            alternate.path.clone(),
            unregistered_path.to_str().unwrap().to_owned(),
        ];
        let assert_presence = |alternate_presence| {
            let mut rows = crate::registered_asset_presence_for_paths(&store, &paths).unwrap();
            rows.sort_by(|left, right| left.asset.id.cmp(&right.asset.id));
            assert_eq!(rows.len(), 2, "deduplicated registrations only");
            for (row, (expected, presence)) in rows
                .iter()
                .zip([(&alternate, alternate_presence), (&preferred, "present")])
            {
                assert_eq!(row.asset.id, expected.id);
                assert_eq!(row.asset.hash, expected.hash);
                assert_eq!(row.asset.path, expected.path);
                assert_eq!(row.asset.track.id, track.id);
                assert_eq!(row.asset.recording_id, recording_id);
                assert_eq!(row.presence, presence);
            }
        };

        assert_presence("present");
        std::fs::remove_file(&alternate_path).unwrap();
        assert_presence("missing");

        // A self-referential symbolic link produces ELOOP even when tests run as root.
        std::os::unix::fs::symlink(&alternate_path, &alternate_path).unwrap();
        assert_presence("unverified");
        assert!(
            crate::registered_asset_presence_for_paths(&store, &vec![preferred.path; 201]).is_err()
        );
    }

    #[test]
    fn discogs_artist_fallback_rejects_guest_malformed_and_manual_credit_sets() {
        let mut guest_only = track("guest-only", "Song");
        guest_only.provider = "catalog".into();
        guest_only.artist = "Unknown artist".into();
        guest_only.provenance = serde_json::json!({
            "catalogProvider":"discogs",
            "artistCredits":[{"name":"Guest Singer","role":"Featuring","artist":{"provider":"discogs","id":"123"}}]
        });
        assert_eq!(
            crate::artist_credit_aliases::recovered_discogs_performer_artist(&guest_only),
            None
        );
        assert_eq!(guest_only.artist, "Unknown artist");

        let mut malformed = track("malformed-credits", "Song");
        malformed.provider = "catalog".into();
        malformed.artist = "Unknown artist".into();
        malformed.provenance = serde_json::json!({
            "catalogProvider":"discogs",
            "artistCredits":[
                {"name":"Ambiguous Artist","role":{"unexpected":"object"},"artist":{"provider":"discogs","id":"255403"}},
                {"name":"Cross-provider Guess","role":"Artist","artist":{"provider":"spotify","id":"123"}},
                {"name":"Composer","role":"Written By","artist":{"provider":"discogs","id":"0"}}
            ]
        });
        assert_eq!(
            crate::artist_credit_aliases::recovered_discogs_performer_artist(&malformed),
            None
        );
        assert_eq!(malformed.artist, "Unknown artist");

        let mut manual = track("manual-credit-artist", "Song");
        manual.provider = "catalog".into();
        manual.artist = "Unknown artist".into();
        manual.provenance = serde_json::json!({
            "catalogProvider":"discogs",
            "manualFields":{"artist":true},
            "artistCredits":[{"name":"Gillian Welch","role":"Artist","artist":{"provider":"discogs","id":"255403"}}]
        });
        assert_eq!(
            crate::artist_credit_aliases::recovered_discogs_performer_artist(&manual),
            None
        );
        assert_eq!(manual.artist, "Unknown artist");
    }

    fn browser_snapshot(ids: &[&str], complete: bool) -> BrowserSnapshot {
        serde_json::from_value(serde_json::json!({
            "schemaVersion":1,"provider":"spotify","kind":"playlist","title":"Imported playlist",
            "sourceUrl":"https://open.spotify.com/playlist/1234567890123456789012",
            "capturedAt":"2026-10-11T12:00:00Z","complete":complete,
            "expectedTotal":if complete {ids.len()} else {ids.len()+1},"warnings":[],
            "entries":ids.iter().enumerate().map(|(i,id)|serde_json::json!({
                "providerId":id,"artist":"Artist","title":format!("Track {id}"),
                "position":i+1,"rank":i+1
            })).collect::<Vec<_>>()
        }))
        .unwrap()
    }
    fn import(s: &Store, snapshot: &BrowserSnapshot) -> BrowserImportResult {
        let chart = crate::browser_bridge::validate_snapshot(snapshot).unwrap();
        s.import_browser_chart(&chart, snapshot).unwrap()
    }
    #[test]
    fn browser_partial_union_complete_replaces_and_history_remains() {
        let (_d, s) = db();
        let a = "1111111111111111111111";
        let b = "2222222222222222222222";
        let c = "3333333333333333333333";
        let first = import(&s, &browser_snapshot(&[a, b], false));
        let partial = import(&s, &browser_snapshot(&[b, c], false));
        assert_eq!(first.collection_id, partial.collection_id);
        let members = s
            .list_tracks("collection", Some(&first.collection_id))
            .unwrap();
        assert_eq!(
            members
                .iter()
                .map(|t| t.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec![a, b, c]
        );
        let complete = import(&s, &browser_snapshot(&[c, a], true));
        assert!(complete.complete);
        let members = s
            .list_tracks("collection", Some(&first.collection_id))
            .unwrap();
        assert_eq!(
            members
                .iter()
                .map(|t| t.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec![c, a]
        );
        assert!(members.iter().all(|t| t.rank.is_none()));
        let historic = s.load_browser_import(&first.id).unwrap();
        assert_eq!(historic.tracks.len(), 2);
        assert_eq!(historic.tracks[0].provenance["playlistPosition"], 1);
        assert_eq!(s.list_browser_imports().unwrap().len(), 3);
        assert_eq!(s.list_collections().unwrap().len(), 1);
    }
    #[test]
    fn browser_reimport_preserves_manual_merge_and_counts_duplicate_occurrences() {
        let (_d, s) = db();
        let a = "1111111111111111111111";
        let b = "2222222222222222222222";
        let snapshot = browser_snapshot(&[a, b, a], true);
        let first = import(&s, &snapshot);
        assert_eq!((first.captured_count, first.imported_count), (3, 2));
        assert!(first.complete);
        assert!(!first.warnings.is_empty());
        let primary = format!("spotify:{a}");
        s.set_favorite(&s.get_track(&primary).unwrap().unwrap(), true)
            .unwrap();
        s.merge_recordings(&primary, &[format!("spotify:{b}")])
            .unwrap();
        let again = import(&s, &snapshot);
        let members = s
            .list_tracks("collection", Some(&again.collection_id))
            .unwrap();
        // The two positions of A survive. The merged alias B adds no third entry.
        assert_eq!(members.len(), 2);
        assert!(members
            .iter()
            .all(|track| track.id == primary && track.favorite));
        assert_eq!(s.recording_id(&format!("spotify:{b}")).unwrap(), primary);
        assert_eq!(
            s.load_browser_import(&first.id).unwrap().tracks[0].provenance["occurrencePositions"],
            serde_json::json!([1, 3])
        );
        let displayed = s.load_browser_import(&first.id).unwrap();
        assert_eq!(displayed.tracks.len(), 3);
        assert_eq!(
            displayed
                .tracks
                .iter()
                .map(|track| track.provenance["playlistPosition"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }
    #[test]
    fn browser_complete_without_known_total_does_not_remove_existing_members() {
        let (_d, s) = db();
        let a = "1111111111111111111111";
        let b = "2222222222222222222222";
        let first = import(&s, &browser_snapshot(&[a, b], true));
        let mut snapshot = browser_snapshot(&[b], true);
        snapshot.expected_total = None;
        let result = import(&s, &snapshot);
        assert!(!result.complete);
        assert_eq!(
            s.list_tracks("collection", Some(&first.collection_id))
                .unwrap()
                .len(),
            2
        );
    }
    #[test]
    fn browser_schema_migrates_v1_database_and_survives_reopen() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("old.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../../crates/burrata-store/src/schema.sql"))
            .unwrap();
        drop(conn);
        let s = open_store(&path).unwrap();
        let result = import(&s, &browser_snapshot(&["1111111111111111111111"], true));
        drop(s);
        let reopened = open_store(&path).unwrap();
        assert_eq!(reopened.list_browser_imports().unwrap()[0].id, result.id);
        assert_eq!(
            reopened
                .load_browser_import(&result.id)
                .unwrap()
                .tracks
                .len(),
            1
        );
        assert!(reopened.load_browser_import("unknown").is_err());
        let c = Connection::open(&path).unwrap();
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            17
        );
        let occurrence_column: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('playlist_ordered_entries') WHERE name='occurrence_id')",
            [],
            |row| row.get(0),
        ).unwrap();
        let occurrence_index: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='playlist_occurrence_id')",
            [],
            |row| row.get(0),
        ).unwrap();
        let occurrence_trigger: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='playlist_occurrence_id_insert')",
            [],
            |row| row.get(0),
        ).unwrap();
        assert!(occurrence_column && occurrence_index && occurrence_trigger);
    }

    #[test]
    fn personal_playlists_are_independent_and_source_snapshot_survives_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.sqlite");
        let store = open_store(&path).unwrap();
        let source = import(
            &store,
            &browser_snapshot(&["1111111111111111111111", "2222222222222222222222"], true),
        );
        let tracks = store
            .list_tracks("collection", Some(&source.collection_id))
            .unwrap();
        let first = store.create_collection("Warmup").unwrap();
        let second = store.create_collection("Closing Set").unwrap();
        store.add_to_collection(&first.id, &tracks).unwrap();
        store.add_to_collection(&second.id, &tracks).unwrap();

        store
            .remove_from_collection(&first.id, &[tracks[0].id.clone()])
            .unwrap();
        let renamed = store.rename_collection(&second.id, " Late Set ").unwrap();
        assert_eq!(renamed.name, "Late Set");
        assert_eq!(renamed.track_count, 2);
        assert_eq!(
            store
                .list_tracks("collection", Some(&first.id))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&second.id))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&source.collection_id))
                .unwrap()
                .len(),
            2
        );
        drop(store);

        let reopened = open_store(&path).unwrap();
        let collections = reopened.list_collections().unwrap();
        assert_eq!(collections.len(), 3);
        assert!(collections
            .iter()
            .any(|c| c.id == first.id && c.name == "Warmup" && c.track_count == 1));
        assert!(collections
            .iter()
            .any(|c| c.id == second.id && c.name == "Late Set" && c.track_count == 2));
        assert_eq!(
            reopened
                .list_tracks("collection", Some(&source.collection_id))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(reopened.list_browser_imports().unwrap().len(), 1);
        reopened.delete_collection(&source.collection_id).unwrap();
        assert!(reopened.list_browser_imports().unwrap().is_empty());
        assert!(reopened
            .list_deleted_collections()
            .unwrap()
            .iter()
            .any(|collection| collection.id == source.collection_id));
        reopened.restore_collection(&source.collection_id).unwrap();
        assert_eq!(reopened.list_browser_imports().unwrap().len(), 1);
        assert_eq!(
            reopened
                .load_browser_import(&source.id)
                .unwrap()
                .tracks
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn f4_one_time_repair_fills_soulseek_rows_from_file_or_stored_asset_tags() {
        let (dir, store) = db();

        // 1. Existing file on disk -> fill missing artist & album from embedded audio tags,
        //    while respecting manual edits and keeping source identity.
        let file_path = dir.path().join("repaired.flac");
        let recording_mbid = "33333333-3333-4333-8333-333333333333";
        let generated = tokio::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "flac",
                "-metadata",
                "artist=File Artist",
                "-metadata",
                "album=File Album",
                "-metadata",
                "album_artist=File Album Artist",
                "-metadata",
                "track=4/10",
                "-metadata",
                "date=2019",
                "-metadata",
                &format!("MUSICBRAINZ_TRACKID={recording_mbid}"),
                "-y",
            ])
            .arg(&file_path)
            .output()
            .await
            .unwrap();
        assert!(generated.status.success());

        let file_track = Track {
            id: "slskd:repair-from-file".into(),
            provider: "slskd".into(),
            provider_id: "repair-from-file".into(),
            source_url: "slskd://peer/repair.flac".into(),
            title: "Track One".into(),
            provenance: serde_json::json!({
                "sourceKind": "soulseekFolder",
                "manualFields": { "albumArtist": true }
            }),
            album_artist: Some("Manual AA".into()),
            ..Track::default()
        };
        store.save_track(&file_track).unwrap();
        let file_asset = asset(
            "asset-repair-file",
            &file_track,
            &file_path,
            "hash-repair-file",
        );
        store.save_asset(&file_asset).unwrap();

        // 2. Missing file on disk -> fill missing artist & album from the asset record's stored tags.
        let missing_path = dir.path().join("missing-on-disk.flac");
        let missing_listing_track = Track {
            id: "slskd:repair-from-asset".into(),
            provider: "slskd".into(),
            provider_id: "repair-from-asset".into(),
            source_url: "slskd://peer/missing.flac".into(),
            title: "Track Two".into(),
            ..Track::default()
        };
        store.save_track(&missing_listing_track).unwrap();
        let mut stored_asset_track = missing_listing_track.clone();
        stored_asset_track.artist = "Stored Asset Artist".into();
        stored_asset_track.album = Some("Stored Asset Album".into());
        stored_asset_track.track_number = Some(5);
        let missing_asset = LocalAsset {
            id: "asset-repair-stored".into(),
            recording_id: missing_listing_track.id.clone(),
            path: missing_path.to_string_lossy().into_owned(),
            hash: "hash-repair-stored".into(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            duration_seconds: Some(180.0),
            size_bytes: Some(2048),
            bitrate_origin: None,
            processing: "fixture".into(),
            track: stored_asset_track,
        };
        store.save_asset(&missing_asset).unwrap();

        // 1. Opening Store::open MUST NOT run the repair or read embedded disk tags.
        drop(store);
        let reopen_db_path = dir.path().join("legacy-soulseek.sqlite");
        {
            let seeded_store = open_store(&reopen_db_path).unwrap();
            seeded_store.save_track(&file_track).unwrap();
            seeded_store.save_asset(&file_asset).unwrap();
            seeded_store.save_track(&missing_listing_track).unwrap();
            seeded_store.save_asset(&missing_asset).unwrap();
            let conn = seeded_store.lock_connection().unwrap();
            conn.execute(
                "DELETE FROM settings WHERE key IN (?1, ?2)",
                params![SOULSEEK_REPAIR_MARKER, SOULSEEK_REPAIR_CURSOR_KEY],
            )
            .unwrap();
        }
        let reopened = open_store(&reopen_db_path).unwrap();
        // Store::open left the rows un-repaired and did not set the completion marker.
        assert!(reopened
            .get_track(&file_track.id)
            .unwrap()
            .unwrap()
            .artist
            .is_empty());
        assert!(reopened
            .get_track(&missing_listing_track.id)
            .unwrap()
            .unwrap()
            .artist
            .is_empty());

        // 2. First job run hits the time budget after processing 1 row -> resumable cursor saved, marker still unset!
        let elapsed_ms = std::cell::Cell::new(0u64);
        let first_pass = reopened
            .repair_soulseek_missing_metadata_with_budget(
                1,
                std::time::Duration::from_millis(100),
                || {
                    let current = elapsed_ms.get();
                    elapsed_ms.set(current + 100);
                    std::time::Duration::from_millis(current)
                },
            )
            .unwrap();
        assert!(!first_pass.completed);
        assert!(first_pass.budget_exhausted);
        assert_eq!(first_pass.scanned_count, 1);
        assert_eq!(first_pass.repaired_count, 1);

        // Second row was NOT repaired yet; first row WAS repaired from disk tags.
        let after_first = reopened.get_track(&file_track.id).unwrap().unwrap();
        assert_eq!(after_first.artist, "File Artist");
        assert!(reopened
            .get_track(&missing_listing_track.id)
            .unwrap()
            .unwrap()
            .artist
            .is_empty());

        // 3. Resumed job finishes the remaining row (missing file -> stored asset tags fallback) and sets marker!
        let second_pass = reopened.repair_soulseek_missing_metadata_job().unwrap();
        assert!(second_pass.completed);
        assert!(!second_pass.budget_exhausted);
        assert_eq!(second_pass.scanned_count, 1);
        assert_eq!(second_pass.repaired_count, 1);
        assert_eq!(second_pass.stored_fallback_count, 1);

        // 4. Subsequent run is an immediate no-op.
        let third_pass = reopened.repair_soulseek_missing_metadata_job().unwrap();
        assert!(third_pass.completed);
        assert_eq!(third_pass.scanned_count, 0);
        assert_eq!(third_pass.repaired_count, 0);

        let repaired_file = reopened.get_track(&file_track.id).unwrap().unwrap();
        assert_eq!(repaired_file.artist, "File Artist");
        assert_eq!(repaired_file.album.as_deref(), Some("File Album"));
        assert_eq!(repaired_file.album_artist.as_deref(), Some("Manual AA"));
        assert_eq!(repaired_file.track_number, Some(4));
        assert_eq!(repaired_file.release_date.as_deref(), Some("2019"));
        assert_eq!(
            repaired_file.provenance["recordingId"].as_str(),
            Some(recording_mbid)
        );
        assert_eq!(repaired_file.id, "slskd:repair-from-file");
        assert_eq!(repaired_file.provider, "slskd");

        let repaired_missing = reopened
            .get_track(&missing_listing_track.id)
            .unwrap()
            .unwrap();
        assert_eq!(repaired_missing.artist, "Stored Asset Artist");
        assert_eq!(
            repaired_missing.album.as_deref(),
            Some("Stored Asset Album")
        );
        assert_eq!(repaired_missing.track_number, Some(5));
        assert_eq!(repaired_missing.duration_seconds, Some(180.0));
    }
}

mod library_tests {
    use crate::models::*;
    use crate::storage_open::open_store;
    use burrata_store::storage::library::*;
    use burrata_store::storage::*;
    use serde_json::json;

    fn track(id: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            title: id.into(),
            artist: "Main Artist".into(),
            album: Some("Album".into()),
            album_artist: Some("Main Artist".into()),
            ..Default::default()
        }
    }

    fn db() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = open_store(&d.path().join("library.sqlite")).unwrap();
        (d, s)
    }

    #[test]
    fn public_catalog_album_can_mark_a_saved_spotify_recording_without_authentication() {
        let (_dir, store) = db();
        let mut saved = track("spotify-recording");
        saved.provider = "spotify".into();
        saved.provider_id = "10kPtnOQEYspBU9WDLy0mY".into();
        saved.id = format!("spotify:{}", saved.provider_id);
        saved.source_url = format!("https://open.spotify.com/track/{}", saved.provider_id);
        saved.duration_seconds = Some(161.0);
        saved.title = "Mac 11 On the Dresser".into();
        store.save_library_tracks(&[saved.clone()]).unwrap();
        let mut catalog = saved.clone();
        catalog.id = "catalog:musicbrainz:recording".into();
        catalog.provider = "catalog".into();
        catalog.provider_id = "recording".into();
        catalog.duration_seconds = Some(161.5);
        assert_eq!(
            store.library_track_membership(&[catalog.clone()]).unwrap(),
            vec![catalog.id.clone()]
        );
        for field in ["artist", "duration", "version", "isrc", "album"] {
            let mut wrong = catalog.clone();
            match field {
                "artist" => wrong.artist = "A different performer".into(),
                "duration" => wrong.duration_seconds = Some(190.0),
                "version" => wrong.version = Some("live".into()),
                "isrc" => {
                    wrong.isrc = Some("USAAA2600001".into());
                    saved.isrc = Some("USAAA2600002".into());
                    store.save_library_tracks(&[saved.clone()]).unwrap();
                }
                _ => wrong.album = Some("Another album".into()),
            }
            assert!(
                store.library_track_membership(&[wrong]).unwrap().is_empty(),
                "{field}"
            );
        }
    }

    #[test]
    fn legacy_spotify_playlist_recovers_collaboration_without_using_the_first_id_for_the_group() {
        let (_dir, store) = db();
        let band_id = "AAAAAAAAAAAAAAAAAAAAAA";
        let guest_id = "BBBBBBBBBBBBBBBBBBBBBB";
        let track_id = "CCCCCCCCCCCCCCCCCCCCCC";
        let band = "Earth, Wind & Fire";
        let display = "Earth, Wind & Fire, Guest";
        let mut structured = track("structured-band-with-guest");
        structured.provider = "spotify".into();
        structured.id = format!("spotify:{}", structured.provider_id);
        structured.artist = display.into();
        structured.provenance = json!({"artistCredits":[
            {"provider":"spotify","providerId":band_id,"name":band,"role":"artist","provenance":"remoteProviderStructuredCredits"},
            {"provider":"spotify","providerId":guest_id,"name":"Guest","role":"artist","provenance":"remoteProviderStructuredCredits"},
        ]});
        let mut legacy = track("legacy-spotify-playlist");
        legacy.id = format!("spotify:{track_id}");
        legacy.provider = "spotify".into();
        legacy.provider_id = track_id.into();
        legacy.source_url = format!("https://open.spotify.com/track/{track_id}");
        legacy.artist = "Earth, Wind & Fire,Guest".into();
        legacy.provenance =
            json!({"artistId":band_id,"remotePlaylist":true,"remoteEntryId":"legacy"});
        store
            .save_library_tracks(&[legacy.clone(), structured])
            .unwrap();

        let artists = store
            .list_library_entities("artist", None, "", 20, 0)
            .unwrap();
        assert_eq!(artists.total, 2);
        assert_eq!(artists.items[0].name, band);
        assert_eq!(artists.items[0].provider_id.as_deref(), Some(band_id));
        assert_eq!(artists.items[0].track_count, 2);
        assert_eq!(artists.items[1].name, "Guest");
        assert_eq!(artists.items[1].track_count, 2);
        let groups = store
            .list_library_entities_filtered(
                "artist",
                None,
                "guest",
                None,
                None,
                "name",
                false,
                20,
                0,
                ArtistGrouping::Credited,
            )
            .unwrap();
        assert_eq!(groups.total, 1);
        assert_eq!(groups.items[0].name, display);
        assert_eq!(groups.items[0].track_count, 2);
        assert_eq!(
            store.get_track(&legacy.id).unwrap().unwrap().artist,
            legacy.artist
        );
    }
}
