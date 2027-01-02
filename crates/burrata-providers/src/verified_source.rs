//! Persistent verified playback source per recording identity.
//!
//! After a source passes the normal resolver verification it is stored here,
//! so the next play of the same recording uses it directly (no search or
//! verification). If it fails, it is marked stale, kept in a short history, and
//! the caller re-searches within the same play attempt.

use crate::models::{Candidate, Track};
use crate::resolved_source::{FailedPlaybackCandidate, ResolvedSource};
use crate::storage::Store;
use serde_json::{json, Value};
use std::future::Future;

const SCHEMA_VERSION: u64 = 1;
const MAX_HISTORY: usize = 5;
const REPLAY_PROVIDERS: &[&str] = &["youtube", "soundcloud", "bandcamp"];

/// Stable recording identity key: ISRC when known, else the track id.
pub fn identity_key(track: &Track) -> String {
    match track
        .isrc
        .as_deref()
        .and_then(burrata_core::recording_identity::normalize_isrc)
    {
        Some(isrc) => format!("isrc:{isrc}"),
        None => format!("id:{}", track.id),
    }
}

/// A source qualifies when it came from a normal search and the matching
/// assessment accepted it as an exact recording. User-chosen sources never do.
pub fn qualifies(source: &ResolvedSource) -> bool {
    let Some(candidate) = source.candidate.as_ref() else {
        return false;
    };
    if !REPLAY_PROVIDERS.contains(&candidate.provider.as_str()) || candidate.url.is_empty() {
        return false;
    }
    let Some(metadata) = candidate.source_metadata.as_ref() else {
        return false;
    };
    if metadata["userChosenSource"] == true
        || metadata["aiMatched"] == true
        || metadata["savedVerifiedSource"] == true
        || metadata[crate::radio_song::PLAYBACK_ONLY_KEY] == true
    {
        return false;
    }
    use crate::recording_match::{MatchAction, MatchAssessment, MatchRelationship};
    serde_json::from_value::<MatchAssessment>(metadata["matching"]["assessment"].clone()).is_ok_and(
        |assessment| {
            assessment.relationship == MatchRelationship::Exact
                && assessment.action == MatchAction::Accept
        },
    )
}

fn lean_candidate(candidate: &Candidate) -> Candidate {
    Candidate {
        id: candidate.id.clone(),
        provider: candidate.provider.clone(),
        url: candidate.url.clone(),
        title: candidate.title.clone(),
        uploader: candidate.uploader.clone(),
        duration_seconds: candidate.duration_seconds,
        permission: candidate.permission.clone(),
        confidence: candidate.confidence.clone(),
        official: candidate.official,
        source_metadata: Some(json!({"savedVerifiedSource":true})),
        ..Candidate::default()
    }
}

fn empty_record() -> Value {
    json!({"schemaVersion":SCHEMA_VERSION,"current":null,"history":[]})
}

fn load_record(store: &Store, key: &str) -> Value {
    store
        .verified_source_record(key)
        .ok()
        .flatten()
        .filter(|value| value["schemaVersion"] == SCHEMA_VERSION)
        .unwrap_or_else(empty_record)
}

fn push_history(record: &mut Value, entry: Value) {
    let history = record["history"].as_array().cloned().unwrap_or_default();
    let mut history: Vec<Value> = std::iter::once(entry).chain(history).collect();
    history.truncate(MAX_HISTORY);
    record["history"] = Value::Array(history);
}

/// Persist a newly verified source. Whatever was current moves to history.
pub fn save(store: &Store, track: &Track, candidate: &Candidate, user_chosen: bool) {
    let key = identity_key(track);
    let mut record = load_record(store, &key);
    let unchanged = record["current"]["candidate"]["id"] == json!(candidate.id)
        && record["current"]["stale"] == false;
    if unchanged {
        return;
    }
    if !record["current"].is_null() {
        let mut previous = record["current"].take();
        previous["stale"] = json!(true);
        push_history(&mut record, previous);
    }
    record["current"] = json!({
        "provider": candidate.provider,
        "itemId": candidate.id,
        "variant": "exact",
        "verifiedAt": chrono::Utc::now().to_rfc3339(),
        "userChosen": user_chosen,
        "stale": false,
        "candidate": lean_candidate(candidate),
    });
    let _ = store.set_verified_source_record(&key, &record);
}

/// The current non-stale saved candidate for this recording, if any.
pub fn replay_candidate(store: &Store, track: &Track) -> Option<Candidate> {
    let record = store
        .verified_source_record(&identity_key(track))
        .ok()
        .flatten()?;
    if record["schemaVersion"] != SCHEMA_VERSION || record["current"]["stale"] != false {
        return None;
    }
    let candidate: Candidate =
        serde_json::from_value(record["current"]["candidate"].clone()).ok()?;
    (REPLAY_PROVIDERS.contains(&candidate.provider.as_str())
        && !candidate.id.is_empty()
        && !candidate.url.is_empty())
    .then_some(candidate)
}

/// Mark the current source stale and move it into history.
pub fn mark_stale(store: &Store, track: &Track, reason: &str) {
    let key = identity_key(track);
    let mut record = load_record(store, &key);
    if record["current"].is_null() {
        return;
    }
    let mut previous = record["current"].take();
    previous["stale"] = json!(true);
    previous["staleAt"] = json!(chrono::Utc::now().to_rfc3339());
    previous["staleReason"] = json!(reason.chars().take(200).collect::<String>());
    push_history(&mut record, previous);
    let _ = store.set_verified_source_record(&key, &record);
}

fn failed_from(candidate: &Candidate) -> FailedPlaybackCandidate {
    FailedPlaybackCandidate {
        provider: candidate.provider.clone(),
        id: candidate.id.clone(),
    }
}

fn provider_label(provider: &str) -> String {
    match provider {
        "youtube" => "YouTube".into(),
        "soundcloud" => "SoundCloud".into(),
        "bandcamp" => "Bandcamp".into(),
        "monochrome" => "Monochrome".into(),
        other => other.to_owned(),
    }
}

/// Notice text for a user-chosen source that had to be replaced.
pub fn user_chosen_unavailable_notice(replacement: &Candidate) -> String {
    format!(
        "Your chosen source is unavailable, playing {}",
        provider_label(&replacement.provider)
    )
}

fn attach_notice(source: &mut ResolvedSource, message: &str) {
    if let Some(candidate) = source.candidate.as_mut() {
        let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
        if !metadata.is_object() {
            *metadata = json!({});
        }
        metadata["sourceNotice"] = json!({"kind":"userChosenUnavailable","message":message});
    }
}

/// What the wrapper should do before searching.
pub enum Saved {
    None,
    Verified(Candidate),
    UserChosen(Candidate),
}

/// Run a resolution with the saved-source policy. `run(selected, failed)` is
/// the ordinary resolver. `user_chosen` is the user's persisted choice (the
/// resolver itself consumes it when `selected` is `None`), `clear_user_chosen`
/// forgets it.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_with_saved<F, Fut>(
    store: &Store,
    track: &Track,
    eligible: bool,
    user_chosen: Option<Candidate>,
    selected: Option<Candidate>,
    failed: &[FailedPlaybackCandidate],
    cancelled: impl Fn() -> bool,
    run: F,
) -> Result<ResolvedSource, String>
where
    F: Fn(Option<Candidate>, Vec<FailedPlaybackCandidate>) -> Fut,
    Fut: Future<Output = Result<ResolvedSource, String>>,
{
    if !eligible {
        return run(selected, failed.to_vec()).await;
    }
    let saved = match user_chosen {
        Some(candidate) => Saved::UserChosen(candidate),
        // Replaying a verified match as an explicit selection bypasses normal ranking.
        // Honor this attempt's exclusions first, leaving the saved record intact on a skip.
        None => replay_candidate(store, track)
            .filter(|candidate| !crate::playback_sources::candidate_failed(candidate, failed))
            .map_or(Saved::None, Saved::Verified),
    };
    match saved {
        Saved::None => {
            let result = run(None, failed.to_vec()).await;
            if let Ok(source) = &result {
                if qualifies(source) {
                    save(store, track, source.candidate.as_ref().unwrap(), false);
                }
            }
            result
        }
        Saved::Verified(candidate) => {
            let result = run(Some(candidate.clone()), failed.to_vec()).await;
            match result {
                Err(error) if !cancelled() && error != "Cancelled" => {
                    mark_stale(store, track, &error);
                    let mut excluded = failed.to_vec();
                    excluded.push(failed_from(&candidate));
                    let retry = run(None, excluded).await;
                    if let Ok(source) = &retry {
                        if qualifies(source) {
                            save(store, track, source.candidate.as_ref().unwrap(), false);
                        }
                    }
                    retry
                }
                other => other,
            }
        }
        Saved::UserChosen(candidate) => {
            let result = run(None, failed.to_vec()).await;
            match result {
                Err(error)
                    if !cancelled()
                        && error != "Cancelled"
                        && !crate::playback_sources::is_definitive_source_failure(&error) =>
                {
                    // A timeout, outage or rate limit: fall back for this play only. The saved
                    // "Play anyway" choice stays for the next play.
                    let mut excluded = failed.to_vec();
                    excluded.push(failed_from(&candidate));
                    run(None, excluded).await
                }
                Err(error) if !cancelled() && error != "Cancelled" => {
                    let _ = store.clear_user_chosen_playback_source(&track.id);
                    let mut stale = lean_candidate(&candidate);
                    stale.source_metadata = Some(json!({"userChosenSource":true}));
                    save(store, track, &stale, true);
                    mark_stale(store, track, &error);
                    let mut excluded = failed.to_vec();
                    excluded.push(failed_from(&candidate));
                    let mut retry = run(None, excluded).await;
                    if let Ok(source) = retry.as_mut() {
                        if let Some(replacement) = source.candidate.clone() {
                            attach_notice(source, &user_chosen_unavailable_notice(&replacement));
                        }
                        if qualifies(source) {
                            save(store, track, source.candidate.as_ref().unwrap(), false);
                        }
                    }
                    retry
                }
                other => other,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolved_source::ResolvedSourceOrigin;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("s.sqlite")).unwrap();
        (dir, store)
    }

    fn track() -> Track {
        Track {
            id: "spotify:abc".into(),
            provider: "spotify".into(),
            provider_id: "abc".into(),
            title: "Inside And Out".into(),
            artist: "Feist".into(),
            ..Track::default()
        }
    }

    fn candidate(id: &str, metadata: Value) -> Candidate {
        Candidate {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            title: "Inside And Out".into(),
            source_metadata: Some(metadata),
            ..Candidate::default()
        }
    }

    fn accepted() -> Value {
        json!({"matching":{"assessment":{
            "relationship":"exact","action":"accept","reasons":[],
            "dimensions":{"title":"agree","artists":"agree","guests":"unknown",
                "version":"unknown","runtime":"agree","isrc":"unknown","work":"unknown"},
            "proofStrength":"metadataOnly"}}})
    }

    #[test]
    fn a_source_found_through_a_radio_lead_is_not_saved() {
        let mut found = candidate("AAAAAAAAAAA", accepted());
        assert!(qualifies(&source(found.clone())));
        crate::radio_song::mark_unverified(&mut found);
        assert!(!qualifies(&source(found)));
    }

    fn source(candidate: Candidate) -> ResolvedSource {
        ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: burrata_core::audio_source::AudioSource {
                input: "https://example.invalid/a".into(),
                ffmpeg: "ffmpeg".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            candidate: Some(candidate),
            quality: json!({}),
            station: None,
            duration: None,
        }
    }

    #[tokio::test]
    async fn replay_uses_the_saved_source_without_searching() {
        let (_dir, store) = store();
        let track = track();
        let searches = AtomicUsize::new(0);
        let seen: std::sync::Mutex<Vec<Option<String>>> = Default::default();
        let run = |selected: Option<Candidate>, _failed: Vec<FailedPlaybackCandidate>| {
            seen.lock()
                .unwrap()
                .push(selected.as_ref().map(|c| c.id.clone()));
            let found = selected.clone();
            let searches = &searches;
            async move {
                match found {
                    Some(candidate) => Ok(source(candidate)),
                    None => {
                        searches.fetch_add(1, Ordering::SeqCst);
                        Ok(source(candidate("AAAAAAAAAAA", accepted())))
                    }
                }
            }
        };
        let call = || resolve_with_saved(&store, &track, true, None, None, &[], || false, &run);
        call().await.unwrap();
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        let replay = call().await.unwrap();
        assert_eq!(
            searches.load(Ordering::SeqCst),
            1,
            "replay must skip search"
        );
        assert_eq!(replay.candidate.unwrap().id, "youtube:AAAAAAAAAAA");
        assert_eq!(
            seen.lock().unwrap()[1].as_deref(),
            Some("youtube:AAAAAAAAAAA")
        );
    }

    #[tokio::test]
    async fn recovery_skips_excluded_replay_and_saves_the_verified_replacement() {
        let (_dir, store) = store();
        let track = track();
        let first = candidate("AAAAAAAAAAA", accepted());
        save(&store, &track, &first, false);
        let failed = [
            failed_from(&candidate("XXXXXXXXXXX", accepted())),
            failed_from(&first),
        ];
        let calls = AtomicUsize::new(0);
        let result = resolve_with_saved(
            &store,
            &track,
            true,
            None,
            None,
            &failed,
            || false,
            |selected, excluded| {
                assert_eq!(calls.fetch_add(1, Ordering::SeqCst), 0);
                assert!(selected.is_none(), "failed replay must not become explicit");
                assert_eq!(excluded.len(), 2);
                for (value, original) in excluded.iter().zip(&failed) {
                    assert_eq!(value.provider, original.provider);
                    assert_eq!(value.id, original.id);
                }
                async { Ok(source(candidate("BBBBBBBBBBB", accepted()))) }
            },
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(result.candidate.unwrap().id, "youtube:BBBBBBBBBBB");
        assert_eq!(
            replay_candidate(&store, &track).unwrap().id,
            "youtube:BBBBBBBBBBB"
        );
    }

    #[tokio::test]
    async fn replay_exclusion_is_temporary_and_scoped_to_the_provider_and_id() {
        let (_dir, store) = store();
        let track = track();
        let saved = candidate("AAAAAAAAAAA", accepted());
        save(&store, &track, &saved, false);
        let before = store.verified_source_record(&identity_key(&track)).unwrap();
        let missing = resolve_with_saved(
            &store,
            &track,
            true,
            None,
            None,
            &[failed_from(&saved)],
            || false,
            |selected, excluded| async move {
                assert!(selected.is_none());
                assert_eq!(excluded.len(), 1);
                Err("no alternative".to_owned())
            },
        )
        .await;
        assert!(matches!(missing, Err(ref error) if error == "no alternative"));
        assert_eq!(
            store.verified_source_record(&identity_key(&track)).unwrap(),
            before
        );

        let others = [
            FailedPlaybackCandidate {
                provider: "soundcloud".into(),
                id: saved.id.clone(),
            },
            failed_from(&candidate("XXXXXXXXXXX", accepted())),
        ];
        let result = resolve_with_saved(
            &store,
            &track,
            true,
            None,
            None,
            &others,
            || false,
            |selected, _| async move { Ok(source(selected.expect("original replay is eligible"))) },
        )
        .await
        .unwrap();
        assert_eq!(result.candidate.unwrap().id, saved.id);
    }

    #[tokio::test]
    async fn a_failed_saved_source_goes_stale_and_researches_in_the_same_attempt() {
        let (_dir, store) = store();
        let track = track();
        save(&store, &track, &candidate("AAAAAAAAAAA", accepted()), false);
        let calls = AtomicUsize::new(0);
        let excluded: std::sync::Mutex<Vec<String>> = Default::default();
        let run = |selected: Option<Candidate>, failed: Vec<FailedPlaybackCandidate>| {
            calls.fetch_add(1, Ordering::SeqCst);
            excluded
                .lock()
                .unwrap()
                .extend(failed.iter().map(|f| f.id.clone()));
            async move {
                match selected {
                    Some(_) => Err("Video unavailable (HTTP 403)".to_owned()),
                    None => Ok(source(candidate("BBBBBBBBBBB", accepted()))),
                }
            }
        };
        let result = resolve_with_saved(&store, &track, true, None, None, &[], || false, &run)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(result.candidate.as_ref().unwrap().id, "youtube:BBBBBBBBBBB");
        assert_eq!(excluded.lock().unwrap().as_slice(), ["youtube:AAAAAAAAAAA"]);
        let record = store
            .verified_source_record(&identity_key(&track))
            .unwrap()
            .unwrap();
        assert_eq!(record["current"]["itemId"], "youtube:BBBBBBBBBBB");
        assert_eq!(record["history"][0]["itemId"], "youtube:AAAAAAAAAAA");
        assert_eq!(record["history"][0]["stale"], true);
        // A dead source is never retried: the stale one is not a replay candidate.
        assert_eq!(
            replay_candidate(&store, &track).unwrap().id,
            "youtube:BBBBBBBBBBB"
        );
    }

    #[tokio::test]
    async fn cancellation_does_not_mark_the_saved_source_stale() {
        let (_dir, store) = store();
        let track = track();
        save(&store, &track, &candidate("AAAAAAAAAAA", accepted()), false);
        let run = |_: Option<Candidate>, _: Vec<FailedPlaybackCandidate>| async {
            Err::<ResolvedSource, _>("Cancelled".to_owned())
        };
        assert!(
            resolve_with_saved(&store, &track, true, None, None, &[], || true, &run)
                .await
                .is_err()
        );
        assert!(replay_candidate(&store, &track).is_some());
    }

    #[tokio::test]
    async fn an_unavailable_user_chosen_source_falls_back_with_a_notice() {
        let (_dir, store) = store();
        let track = track();
        let chosen = candidate("CCCCCCCCCCC", json!({"userChosenSource":true}));
        let run = |selected: Option<Candidate>, failed: Vec<FailedPlaybackCandidate>| {
            let retry = !failed.is_empty();
            async move {
                assert!(selected.is_none());
                if retry {
                    Ok(source(candidate("DDDDDDDDDDD", accepted())))
                } else {
                    Err("The video is unavailable".to_owned())
                }
            }
        };
        let result = resolve_with_saved(
            &store,
            &track,
            true,
            Some(chosen),
            None,
            &[],
            || false,
            &run,
        )
        .await
        .unwrap();
        let notice = &result.candidate.unwrap().source_metadata.unwrap()["sourceNotice"];
        assert_eq!(notice["kind"], "userChosenUnavailable");
        assert_eq!(
            notice["message"],
            "Your chosen source is unavailable, playing YouTube"
        );
        assert!(store
            .user_chosen_playback_source(&track.id)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn a_transient_failure_falls_back_without_removing_the_user_chosen_source() {
        let (_dir, store) = store();
        let track = track();
        let chosen = candidate("CCCCCCCCCCC", json!({"userChosenSource":true}));
        store
            .set_user_chosen_playback_source(&track.id, &json!({"id": chosen.id}))
            .unwrap();
        assert!(store
            .user_chosen_playback_source(&track.id)
            .unwrap()
            .is_some());
        let run = |selected: Option<Candidate>, failed: Vec<FailedPlaybackCandidate>| {
            let retry = !failed.is_empty();
            async move {
                assert!(selected.is_none());
                if retry {
                    Ok(source(candidate("DDDDDDDDDDD", accepted())))
                } else {
                    Err("request timed out".to_owned())
                }
            }
        };
        let result = resolve_with_saved(
            &store,
            &track,
            true,
            Some(chosen),
            None,
            &[],
            || false,
            &run,
        )
        .await
        .unwrap();
        assert_eq!(result.candidate.unwrap().id, "youtube:DDDDDDDDDDD");
        assert!(
            store
                .user_chosen_playback_source(&track.id)
                .unwrap()
                .is_some(),
            "a timeout must not remove the saved choice"
        );
    }

    #[test]
    fn only_accepted_exact_search_results_qualify() {
        assert!(qualifies(&source(candidate("AAAAAAAAAAA", accepted()))));
        assert!(!qualifies(&source(candidate("AAAAAAAAAAA", json!({})))));
        let mut chosen = accepted();
        chosen["userChosenSource"] = json!(true);
        assert!(!qualifies(&source(candidate("AAAAAAAAAAA", chosen))));
    }

    #[test]
    fn history_is_bounded() {
        let (_dir, store) = store();
        let track = track();
        for index in 0..8 {
            save(
                &store,
                &track,
                &candidate(&format!("{index:0>11}"), accepted()),
                false,
            );
        }
        let record = store
            .verified_source_record(&identity_key(&track))
            .unwrap()
            .unwrap();
        assert_eq!(record["history"].as_array().unwrap().len(), MAX_HISTORY);
    }
}
