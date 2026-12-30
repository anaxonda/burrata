//! A playback lookup with no player, queue or cross-provider source selection.
use super::*;

tokio::task_local! {
    static LINK: ();
}

pub(super) fn active() -> bool {
    LINK.try_with(|_| ()).is_ok()
}

// Playback takes a read guard without waiting for a link search. A link
// waits for existing starts to finish, then immediately releases the guard.
pub(super) static STARTS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn video(candidate: &Candidate) -> Option<&str> {
    let id = candidate.id.strip_prefix("youtube:")?;
    (candidate.provider == "youtube" && valid_youtube_video_id(id)).then_some(id)
}

fn request(track: &Track) -> Track {
    let mut song = without_stale_local_asset(track);
    song.local_availability.clear();
    song.source_url.clear();
    song.playback_range = None;
    if matches!(
        song.provider.as_str(),
        "local"
            | "upload"
            | "slsk"
            | "slskd"
            | "soundcloud"
            | "bandcamp"
            | "subsonic"
            | "jellyfin"
            | "monochrome"
            | "radio"
    ) {
        song.provider = "unknown".into();
        song.provider_id.clear();
    }
    if let Some(fields) = song.provenance.as_object_mut() {
        for field in [
            "playbackMode",
            "userSelectedSource",
            "explicitSourceLock",
            "sourceKind",
            "portablePlaybackSource",
            "editionFallbacks",
            "acquisition",
            "audioCandidate",
        ] {
            fields.remove(field);
        }
    }
    song
}

pub async fn resolve(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    purpose: Purpose,
) -> Result<Value, String> {
    use crate::playback_failure::FailureCategory;
    let found = |id: &str, verified: bool| json!({"videoId": id, "verified": verified});
    if matches!(track.provider.as_str(), "youtube" | "youtube-music")
        && valid_youtube_video_id(&track.provider_id)
    {
        return Ok(found(&track.provider_id, true));
    }
    let settings = store_settings_blocking(store)?;
    if let Some(choice) = user_chosen_candidate(store, track)
        .or_else(|| crate::verified_source::replay_candidate(store, track))
    {
        if let Some(id) = video(&choice) {
            return Ok(found(id, true));
        }
    }
    if let Some(id) =
        exact_search_mapping(store, track, &settings).filter(|id| valid_youtube_video_id(id))
    {
        return Ok(found(&id, true));
    }
    if source_resolution_is_pinned(track, false, &settings, false) {
        if let Some(linked) = linked_candidate(track) {
            if let Some(id) = video(&linked) {
                return Ok(found(id, true));
            }
        }
    }
    let song = request(track);
    // Provider-native and chapter rows have a different fingerprint once
    // unpinned. Look up the proof written by the previous link request too.
    if track.provider != song.provider || track.playback_range.is_some() {
        if let Some(id) =
            exact_search_mapping(store, &song, &settings).filter(|id| valid_youtube_video_id(id))
        {
            return Ok(found(&id, true));
        }
    }
    if let Some(candidate) = crate::album_fallback::remembered(store, &song)
        .filter(|candidate| album_candidate_allowed(store, &song, &[], candidate))
    {
        if let Some(id) = video(&candidate) {
            return Ok(found(id, false));
        }
    }
    let deadline = PlaybackDeadline::after(settings.playback_startup_timeout());
    let (_sender, cancel) = watch::channel(false);
    let trace = SourceTrace::new(Some("preparation:youtube-link".into()), None, None);
    let lookup = async {
        // Do not queue a writer ahead of a later play request.
        while STARTS.try_write().is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Box::pin(resolve_with_album(
            store,
            acquisition,
            &song,
            None,
            cancel,
            &trace,
            &[],
            deadline,
            2,
            false,
        ))
        .await
    };
    let source =
        match within_shared_deadline(deadline, Box::pin(LINK.scope((), purpose.scope(lookup))))
            .await
        {
            Ok(source) => source,
            Err(error) => {
                return match crate::playback_failure::classify(&error).category {
                    FailureCategory::Network
                    | FailureCategory::Timeout
                    | FailureCategory::RateLimited
                    | FailureCategory::SourceAccess => {
                        Err("Couldn’t reach YouTube. Try again.".into())
                    }
                    _ => Ok(Value::Null),
                }
            }
        };
    let Some(id) = source.candidate.as_ref().and_then(video) else {
        return Ok(Value::Null);
    };
    // The serial resolver writes the per-provider proof. Do not replace
    // verified_source's current entry, which may be another provider.
    Ok(found(id, crate::verified_source::qualifies(&source)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_copy_uses_verified_then_user_chosen_video_without_changing_sources() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("links.sqlite")).unwrap());
        let manager = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(crate::connections::ConnectionManager::new(store.clone())),
        );
        let track = Track {
            id: "local:one".into(),
            provider: "local".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            local_path: Some("fixture.flac".into()),
            ..Default::default()
        };
        let before = store
            .playback_settings()
            .unwrap()
            .preferred_streaming_source;
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:FixtureA_01".into(),
            url: "https://www.youtube.com/watch?v=FixtureA_01".into(),
            ..Default::default()
        };
        crate::verified_source::save(&store, &track, &candidate, false);
        assert_eq!(
            resolve(&store, &manager, &track, Purpose::OwnerListens)
                .await
                .unwrap(),
            json!({"videoId":"FixtureA_01","verified":true})
        );
        store.set_user_chosen_playback_source(&track.id, &json!({
            "schemaVersion":1,"userChosen":true,"provider":"youtube",
            "candidateId":"youtube:FixtureB_02","url":"https://www.youtube.com/watch?v=FixtureB_02"
        })).unwrap();
        assert_eq!(
            resolve(&store, &manager, &track, Purpose::OwnerListens)
                .await
                .unwrap(),
            json!({"videoId":"FixtureB_02","verified":true})
        );
        assert_eq!(
            crate::verified_source::replay_candidate(&store, &track)
                .unwrap()
                .id,
            candidate.id
        );
        assert_eq!(
            store
                .playback_settings()
                .unwrap()
                .preferred_streaming_source,
            before
        );
    }

    #[tokio::test]
    async fn link_lookup_unpins_only_its_own_request_and_preserves_radio_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("settings.sqlite")).unwrap();
        let mut settings = store.settings().unwrap();
        settings.preferred_streaming_source = "soundcloud".into();
        store.save_settings(&settings).unwrap();
        LINK.scope((), async {
            let restricted = store_settings_blocking(&store).unwrap();
            assert_eq!(restricted.preferred_streaming_source, "youtube");
            assert!(
                !restricted.monochrome_lossless_enabled && !restricted.streaming_fallback_enabled
            );
            for provider in ["local", "monochrome", "soundcloud", "radio_song"] {
                let original = Track {
                    provider: provider.into(),
                    local_path: Some("fixture".into()),
                    provenance: json!({"explicitSourceLock":true}),
                    ..Default::default()
                };
                let song = request(&original);
                assert!(!source_resolution_is_pinned(
                    &song,
                    false,
                    &restricted,
                    true
                ));
                assert_eq!(
                    crate::radio_song::needs_resolution(&song),
                    provider == "radio_song"
                );
                assert!(original.local_path.is_some());
            }
        })
        .await;
        assert_eq!(
            store_settings_blocking(&store)
                .unwrap()
                .preferred_streaming_source,
            "soundcloud"
        );
    }
}
