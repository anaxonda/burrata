//! Applying, suggesting, accepting, dismissing and undoing catalog enrichment
//! of YouTube rows (item 54). Writes go to the raw listing metadata only for
//! fields that are empty and not manual, record their basis as
//! `catalogEnrichment` in `provenance.fieldSources`, and keep the previous
//! values so every change can be undone.
use crate::storage::Store;
use crate::youtube_enrichment::{Match, Strength};
use burrata_store::storage::enrichment::EnrichmentRecord;
use serde_json::{json, Value};

pub const BASIS: &str = "catalogEnrichment";

/// Serialises the read-decide-write sequences below across lookups, accepts
/// and undos of the same row.
static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
const FIELDS: [&str; 5] = ["artist", "album", "composer", "releaseDate", "artworkUrl"];

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Applied(EnrichmentRecord),
    Suggested(EnrichmentRecord),
    NoMatch(EnrichmentRecord),
    /// A user decision already exists for this track.
    Kept(EnrichmentRecord),
}

fn manual(track: &burrata_core::models::Track, field: &str) -> bool {
    track.provenance["manualFields"][field] == true
}

fn field_value(m: &Match, field: &str) -> Option<String> {
    match field {
        "artist" => Some(m.artist.clone()),
        "album" => m.album.clone(),
        "composer" => m.composer.clone(),
        "releaseDate" => m.year.clone(),
        "artworkUrl" => m.artwork_url.clone(),
        _ => None,
    }
    .map(|value| value.trim().to_owned())
    .filter(|value| !value.is_empty())
}

fn current_blank(track: &burrata_core::models::Track, field: &str) -> bool {
    let text = |value: &Option<String>| value.as_deref().is_none_or(|v| v.trim().is_empty());
    match field {
        "artist" => track.artist.trim().is_empty(),
        "album" => text(&track.album),
        "releaseDate" => text(&track.release_date),
        "artworkUrl" => text(&track.artwork_url),
        "composer" => track.provenance["composer"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty()),
        _ => false,
    }
}

fn raw_get(metadata: &Value, field: &str) -> Value {
    if field == "composer" {
        metadata["provenance"]["composer"].clone()
    } else {
        metadata[field].clone()
    }
}

fn raw_set(metadata: &mut Value, field: &str, value: Value) {
    if field == "composer" {
        if !metadata["provenance"].is_object() {
            metadata["provenance"] = json!({});
        }
        if value.is_null() {
            metadata["provenance"]
                .as_object_mut()
                .map(|p| p.remove("composer"));
        } else {
            metadata["provenance"]["composer"] = value;
        }
    } else {
        metadata[field] = value;
    }
}

fn set_source(metadata: &mut Value, field: &str, source: Value) {
    if !metadata["provenance"].is_object() {
        metadata["provenance"] = json!({});
    }
    if !metadata["provenance"]["fieldSources"].is_object() {
        metadata["provenance"]["fieldSources"] = json!({});
    }
    if source.is_null() {
        metadata["provenance"]["fieldSources"]
            .as_object_mut()
            .map(|sources| sources.remove(field));
    } else {
        metadata["provenance"]["fieldSources"][field] = source;
    }
}

/// Write the match's fields into the empty, non-manual slots of the row.
/// Returns the change list (empty when nothing could be filled).
pub fn apply_match(store: &Store, track_id: &str, found: &Match) -> Result<Vec<Value>, String> {
    let hydrated = store.get_track(track_id)?.ok_or("Saved track not found")?;
    if hydrated.provider != "youtube" || hydrated.playback_range.is_some() {
        return Ok(Vec::new());
    }
    // Old MusicBrainz suggestions predate edition evidence.
    let release_ok = (found.source != "musicbrainz" || !found.edition_ids.is_empty())
        && crate::youtube_enrichment::Subject::from_track(&hydrated)
            .accepts_edition(found.edition_date.as_deref(), &found.edition_ids);
    let wanted: Vec<(&str, String)> = FIELDS
        .iter()
        .filter(|field| release_ok || matches!(**field, "artist" | "composer"))
        .filter(|field| !manual(&hydrated, field) && current_blank(&hydrated, field))
        .filter_map(|field| field_value(found, field).map(|value| (*field, value)))
        .collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut changes = Vec::new();
    store.edit_listing_metadata_checked(track_id, Some(&hydrated), |metadata| {
        for (field, value) in &wanted {
            let previous = raw_get(metadata, field);
            if metadata["provenance"]["manualFields"][field] == true
                || previous
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
            {
                continue;
            }
            let previous_source = metadata["provenance"]["fieldSources"][field].clone();
            let caption = *field == "composer"
                || (*field == "releaseDate" && found.evidence.iter().any(|e| e == "caption-year"));
            raw_set(metadata, field, json!(value));
            set_source(
                metadata,
                field,
                json!({
                    "provider": if caption {"youtube"} else {&found.source},
                    "sourceId": if caption {&hydrated.provider_id} else {&found.provider_id},
                    "url": if caption {&hydrated.source_url} else {&found.url},
                    "capturedAt": now,
                    "verified": !caption && found.evidence.iter().any(|e| e == "fingerprint"),
                    "basis": BASIS,
                    "strength": found.strength,
                    "evidence": found.evidence,
                }),
            );
            changes.push(json!({
                "field": field,
                "value": value,
                "previous": previous,
                "previousSource": previous_source,
            }));
        }
        !changes.is_empty()
    })?;
    Ok(changes)
}

/// Record the outcome of one lookup: strong matches are applied, medium
/// matches become suggestions, anything else is remembered as no match.
pub fn record_outcome(
    store: &Store,
    track_id: &str,
    found: Option<Match>,
) -> Result<Outcome, String> {
    let _guard = locked();
    let existing = store.get_enrichment(track_id)?;
    // A decision the user made (or a suggestion waiting for one) is final.
    if let Some(record) = existing.as_ref().filter(|r| {
        matches!(
            r.state.as_str(),
            "applied" | "suggested" | "dismissed" | "undone"
        )
    }) {
        return Ok(Outcome::Kept(record.clone()));
    }
    let attempts = existing.as_ref().map_or(0, |r| r.attempts) + 1;
    let base = |state: &str, matched: Value, changes: Value| EnrichmentRecord {
        track_id: track_id.to_owned(),
        state: state.to_owned(),
        matched,
        changes,
        attempts,
        updated_at: String::new(),
    };
    let Some(found) = found else {
        return Ok(Outcome::NoMatch(store.put_enrichment(&base(
            "nomatch",
            Value::Null,
            Value::Null,
        ))?));
    };
    let matched = serde_json::to_value(&found).map_err(|e| e.to_string())?;
    if found.strength == Strength::Strong {
        let changes = apply_match(store, track_id, &found)?;
        let state = if changes.is_empty() {
            "nomatch"
        } else {
            "applied"
        };
        let record = store.put_enrichment(&base(state, matched, json!(changes)))?;
        return Ok(if changes.is_empty() {
            Outcome::NoMatch(record)
        } else {
            Outcome::Applied(record)
        });
    }
    Ok(Outcome::Suggested(store.put_enrichment(&base(
        "suggested",
        matched,
        Value::Null,
    ))?))
}

/// A remembered "no match" is retried at most 3 times, a week apart.
fn retry_due(record: &EnrichmentRecord) -> bool {
    record.attempts < 3
        && chrono::DateTime::parse_from_rfc3339(&record.updated_at).is_ok_and(|at| {
            chrono::Utc::now().signed_duration_since(at) > chrono::Duration::days(7)
        })
}

/// Look one saved YouTube track up in the catalogs and record the outcome.
/// Rows that already carry a decision (or a recent no-match, unless `force`)
/// are reported as `Kept` without any network traffic.
pub async fn enrich_track(
    discovery: &crate::discovery::DiscoveryService,
    store: &Store,
    track_id: &str,
    force: bool,
) -> Result<Outcome, String> {
    enrich_with(
        store,
        track_id,
        force,
        discovery.spotify_connected(),
        |source, query| crate::youtube_enrichment::discovery_search(discovery, source, query),
    )
    .await
}

async fn enrich_with<F, Fut>(
    store: &Store,
    track_id: &str,
    force: bool,
    spotify: impl std::future::Future<Output = Result<bool, String>>,
    search: F,
) -> Result<Outcome, String>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: std::future::Future<Output = Option<(Vec<burrata_core::models::Track>, bool)>>,
{
    let track = store.get_track(track_id)?.ok_or("Saved track not found")?;
    if let Some(record) = store
        .get_enrichment(track_id)?
        .filter(|r| r.state != "nomatch" || (!force && !retry_due(r)))
    {
        return Ok(Outcome::Kept(record));
    }
    if !crate::youtube_enrichment::needs_enrichment(&track) {
        return Err("This track is not a YouTube video missing its artist or album".into());
    }
    let subject = crate::youtube_enrichment::Subject::from_track(&track);
    let connected = spotify.await;
    let connected = &connected;
    let search = &search;
    let found = crate::youtube_enrichment::find_match(&subject, |source, query| async move {
        if source == "spotify" {
            match connected {
                Ok(false) => return Some((Vec::new(), false)),
                Err(_) => return None,
                Ok(true) => {}
            }
        }
        search(source, query).await
    })
    // Failed searches without a candidate use the same bounded retry as empty pages.
    .await
    .unwrap_or(None);
    let latest = store.get_track(track_id)?.ok_or("Saved track not found")?;
    if crate::youtube_enrichment::Subject::from_track(&latest) != subject
        || !crate::youtube_enrichment::needs_enrichment(&latest)
    {
        return Err("Track metadata changed during catalog search".into());
    }
    record_outcome(store, track_id, found)
}

/// Accept a stored suggestion: apply it like a strong match.
pub fn accept(store: &Store, track_id: &str) -> Result<EnrichmentRecord, String> {
    accept_revision(store, track_id, None)
}

pub fn accept_revision(
    store: &Store,
    track_id: &str,
    revision: Option<&str>,
) -> Result<EnrichmentRecord, String> {
    let _guard = locked();
    let record = store
        .get_enrichment(track_id)?
        .filter(|r| r.state == "suggested")
        .ok_or("There is no pending suggestion for this track")?;
    if (revision.is_some() || record.matched["source"] == "local-retag")
        && revision != Some(record.updated_at.as_str())
    {
        return Err(
            "This suggestion changed. Review the current suggestion before accepting.".into(),
        );
    }
    if record.matched["source"] == "local-retag" {
        return store.review_retag(&record);
    }
    let found: Match = serde_json::from_value(record.matched.clone())
        .map_err(|_| "The stored suggestion is unreadable")?;
    let changes = apply_match(store, track_id, &found)?;
    store.put_enrichment(&EnrichmentRecord {
        state: if changes.is_empty() {
            "dismissed"
        } else {
            "applied"
        }
        .into(),
        changes: json!(changes),
        ..record
    })
}

pub fn dismiss(store: &Store, track_id: &str) -> Result<EnrichmentRecord, String> {
    let _guard = locked();
    let record = store
        .get_enrichment(track_id)?
        .filter(|r| r.state == "suggested")
        .ok_or("There is no pending suggestion for this track")?;
    store.put_enrichment(&EnrichmentRecord {
        state: "dismissed".into(),
        ..record
    })
}

/// Undo an applied enrichment. A field the user changed since stays as it is.
pub fn undo(store: &Store, track_id: &str) -> Result<EnrichmentRecord, String> {
    let _guard = locked();
    let record = store
        .get_enrichment(track_id)?
        .filter(|r| r.state == "applied")
        .ok_or("This track has no applied enrichment to undo")?;
    if record.matched["source"] == "local-retag" {
        return store.review_retag(&record);
    }
    let changes = record.changes.as_array().cloned().unwrap_or_default();
    store.edit_listing_metadata(track_id, |metadata| {
        let mut changed = false;
        for change in &changes {
            let Some(field) = change["field"].as_str().filter(|f| FIELDS.contains(f)) else {
                continue;
            };
            if raw_get(metadata, field) != change["value"]
                || metadata["provenance"]["manualFields"][field] == true
                || metadata["provenance"]["fieldSources"][field]["basis"] != BASIS
            {
                continue;
            }
            raw_set(metadata, field, change["previous"].clone());
            set_source(metadata, field, change["previousSource"].clone());
            changed = true;
        }
        changed
    })?;
    store.put_enrichment(&EnrichmentRecord {
        state: "undone".into(),
        ..record
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::models::Track;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("t.sqlite")).unwrap();
        (dir, store)
    }

    fn yt(artist: &str, album: Option<&str>, provenance: Value) -> Track {
        Track {
            id: "youtube:abc".into(),
            provider: "youtube".into(),
            provider_id: "abc".into(),
            source_url: "https://www.youtube.com/watch?v=abc".into(),
            title: "El vals".into(),
            artist: artist.into(),
            album: album.map(str::to_owned),
            provenance,
            ..Track::default()
        }
    }

    fn found(strength: Strength) -> Match {
        Match {
            strength,
            score: 0.9,
            source: "musicbrainz".into(),
            provider_id: "mb1".into(),
            url: "https://musicbrainz.org/recording/mb1".into(),
            title: "El vals".into(),
            artist: "Daniil Trifonov".into(),
            album: Some("Album X".into()),
            composer: Some("Landestoy".into()),
            year: Some("2026".into()),
            edition_date: Some("2026".into()),
            edition_ids: vec!["edition".into()],
            artwork_url: Some("https://img.example.com/a.jpg".into()),
            isrc: None,
            evidence: vec!["title".into(), "runtime".into()],
        }
    }

    #[test]
    fn strong_match_fills_blank_fields_with_provenance_and_undo_restores_them() {
        let (_d, store) = store();
        store
            .save_library_tracks(&[yt("", None, json!({"uploader": "Daniil Trifonov"}))])
            .unwrap();
        let outcome = record_outcome(&store, "youtube:abc", Some(found(Strength::Strong))).unwrap();
        assert!(matches!(outcome, Outcome::Applied(_)));
        let track = store.get_track("youtube:abc").unwrap().unwrap();
        assert_eq!(track.artist, "Daniil Trifonov");
        assert_eq!(track.album.as_deref(), Some("Album X"));
        assert_eq!(track.release_date.as_deref(), Some("2026"));
        assert_eq!(track.provenance["composer"], "Landestoy");
        assert_eq!(
            track.provenance["fieldSources"]["composer"]["provider"],
            "youtube"
        );
        assert_eq!(track.provenance["fieldSources"]["artist"]["basis"], BASIS);
        assert_eq!(
            track.provenance["fieldSources"]["artist"]["sourceId"],
            "mb1"
        );
        assert_eq!(track.provenance["uploader"], "Daniil Trifonov");

        undo(&store, "youtube:abc").unwrap();
        let track = store.get_track("youtube:abc").unwrap().unwrap();
        assert_eq!((track.artist.as_str(), track.album.clone()), ("", None));
        assert!(track.provenance["composer"].is_null());
        assert!(track.provenance["fieldSources"]["artist"].is_null());
        assert_eq!(
            store.get_enrichment("youtube:abc").unwrap().unwrap().state,
            "undone"
        );
        // An undone enrichment is not applied again by a later lookup.
        let again = record_outcome(&store, "youtube:abc", Some(found(Strength::Strong))).unwrap();
        assert!(matches!(again, Outcome::Kept(_)));
    }

    #[tokio::test]
    async fn metadata_regression_disconnected_and_failed_sweeps_are_bounded() {
        for connected in [Ok(false), Err("temporary".to_owned())] {
            let (_dir, store) = store();
            store
                .save_library_tracks(&[yt("Artist", None, json!({}))])
                .unwrap();
            let calls = std::cell::RefCell::new(Vec::new());
            for _ in 0..2 {
                for row in store.youtube_enrichment_backlog("", 10).unwrap() {
                    enrich_with(
                        &store,
                        &row.id,
                        false,
                        std::future::ready(connected.clone()),
                        |source, _| {
                            calls.borrow_mut().push(source);
                            std::future::ready(Some((vec![], true)))
                        },
                    )
                    .await
                    .unwrap();
                }
            }
            assert_eq!(*calls.borrow(), ["musicbrainz", "youtube-music"]);
            assert_eq!(
                store
                    .get_enrichment("youtube:abc")
                    .unwrap()
                    .unwrap()
                    .attempts,
                1
            );
        }
    }

    #[tokio::test]
    async fn disconnected_spotify_cannot_promote_a_partial_hit() {
        let (_dir, store) = store();
        let mut row = yt("Artist", None, json!({}));
        row.duration_seconds = Some(180.0);
        store.save_library_tracks(&[row.clone()]).unwrap();
        let result = enrich_with(
            &store,
            &row.id,
            false,
            std::future::ready(Ok(false)),
            |source, _| {
                assert_ne!(source, "spotify");
                let tracks = if source == "youtube-music" {
                    vec![Track {
                        provider_id: "recording".into(),
                        title: row.title.clone(),
                        artist: row.artist.clone(),
                        duration_seconds: row.duration_seconds,
                        album: Some("Reissue".into()),
                        ..Default::default()
                    }]
                } else {
                    vec![]
                };
                std::future::ready(Some((tracks, true)))
            },
        )
        .await
        .unwrap();
        assert!(matches!(result, Outcome::Suggested(_)));
        assert!(store.get_track(&row.id).unwrap().unwrap().album.is_none());
    }

    #[tokio::test]
    async fn metadata_regression_date_change_during_lookup_cancels_write() {
        let (_dir, store) = store();
        let mut row = yt("Artist", None, json!({}));
        row.duration_seconds = Some(180.0);
        store.save_library_tracks(&[row.clone()]).unwrap();
        let result = enrich_with(
            &store,
            &row.id,
            false,
            std::future::ready(Ok(true)),
            |source, _| {
                let mut tracks = vec![];
                if source == "musicbrainz" {
                    store
                        .edit_listing_metadata(&row.id, |m| {
                            m["releaseDate"] = json!("1998");
                            true
                        })
                        .unwrap();
                    tracks.push(Track {
                        provider_id: "recording".into(),
                        title: row.title.clone(),
                        artist: row.artist.clone(),
                        duration_seconds: row.duration_seconds,
                        album: Some("Reissue".into()),
                        release_date: Some("2020".into()),
                        ..Default::default()
                    });
                }
                std::future::ready(Some((tracks, true)))
            },
        )
        .await;
        assert!(result.unwrap_err().contains("metadata changed"));
        assert!(store.get_track(&row.id).unwrap().unwrap().album.is_none());
        assert!(store.get_enrichment(&row.id).unwrap().is_none());
    }

    #[test]
    fn metadata_regression_saved_release_vetoes_reissue() {
        use crate::youtube_enrichment::{evaluate, Candidate, Subject};
        for (date, provenance) in [
            (Some("1998"), json!({"manualFields":{"releaseDate":true}})),
            (None, json!({"releaseId":"original"})),
            (Some("2020-03-01"), json!({})),
        ] {
            let (_dir, store) = store();
            let mut row = yt("Artist", None, provenance);
            row.duration_seconds = Some(180.0);
            row.release_date = date.map(str::to_owned);
            store.save_library_tracks(&[row.clone()]).unwrap();
            let track = Track {
                provider_id: "recording".into(),
                artist: row.artist.clone(),
                title: row.title.clone(),
                duration_seconds: row.duration_seconds,
                album: Some("Reissue".into()),
                artwork_url: Some("https://img.example/cover".into()),
                release_date: Some("2020-04-01".into()),
                provenance: json!({"releaseId":"reissue","catalog":{"ambiguousRelease":false}}),
                ..Default::default()
            };
            let hit = evaluate(
                &Subject::from_track(&row),
                &burrata_core::youtube_title_parse::parse(&row.title, ""),
                &[Candidate {
                    source: "musicbrainz".into(),
                    track,
                }],
            )
            .unwrap();
            assert!(hit.album.is_none() && hit.artwork_url.is_none() && hit.year.is_none());
            record_outcome(&store, &row.id, Some(hit)).unwrap();
            let saved = store.get_track(&row.id).unwrap().unwrap();
            assert_eq!(saved.release_date, row.release_date);
            assert!(saved.album.is_none() && saved.artwork_url.is_none());
        }
    }

    #[test]
    fn accepting_a_suggestion_rechecks_the_current_edition() {
        let (_dir, store) = store();
        let row = yt("Daniil Trifonov", None, json!({}));
        store.save_library_tracks(&[row.clone()]).unwrap();
        record_outcome(&store, &row.id, Some(found(Strength::Medium))).unwrap();
        store
            .edit_listing_metadata(&row.id, |m| {
                m["releaseDate"] = json!("1998");
                true
            })
            .unwrap();
        accept(&store, &row.id).unwrap();
        let saved = store.get_track(&row.id).unwrap().unwrap();
        assert_eq!(saved.release_date.as_deref(), Some("1998"));
        assert!(saved.album.is_none() && saved.artwork_url.is_none());
    }

    #[test]
    fn manual_and_existing_fields_are_never_overwritten() {
        let (_d, store) = store();
        store
            .save_library_tracks(&[yt(
                "My Artist",
                None,
                json!({"manualFields": {"album": true}}),
            )])
            .unwrap();
        let outcome = record_outcome(&store, "youtube:abc", Some(found(Strength::Strong))).unwrap();
        let Outcome::Applied(record) = outcome else {
            panic!("expected applied")
        };
        let fields: Vec<_> = record
            .changes
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["composer", "releaseDate", "artworkUrl"]);
        let track = store.get_track("youtube:abc").unwrap().unwrap();
        assert_eq!(track.artist, "My Artist");
        assert_eq!(track.album, None);
    }

    #[test]
    fn undo_keeps_fields_the_user_changed_afterwards() {
        let (_d, store) = store();
        store
            .save_library_tracks(&[yt("", None, json!({}))])
            .unwrap();
        record_outcome(&store, "youtube:abc", Some(found(Strength::Strong))).unwrap();
        store
            .edit_listing_metadata("youtube:abc", |m| {
                m["album"] = json!("User Album");
                true
            })
            .unwrap();
        undo(&store, "youtube:abc").unwrap();
        let track = store.get_track("youtube:abc").unwrap().unwrap();
        assert_eq!(track.album.as_deref(), Some("User Album"));
        assert_eq!(track.artist, "");
    }

    #[test]
    fn medium_match_becomes_a_suggestion_that_can_be_accepted_or_dismissed() {
        let (_d, store) = store();
        store
            .save_library_tracks(&[yt("", None, json!({}))])
            .unwrap();
        let outcome = record_outcome(&store, "youtube:abc", Some(found(Strength::Medium))).unwrap();
        assert!(matches!(outcome, Outcome::Suggested(_)));
        assert_eq!(store.get_track("youtube:abc").unwrap().unwrap().artist, "");
        let accepted = accept(&store, "youtube:abc").unwrap();
        assert_eq!(accepted.state, "applied");
        assert_eq!(
            store.get_track("youtube:abc").unwrap().unwrap().artist,
            "Daniil Trifonov"
        );
        assert!(dismiss(&store, "youtube:abc").is_err());

        store
            .save_library_tracks(&[Track {
                id: "youtube:d".into(),
                provider_id: "d".into(),
                ..yt("", None, json!({}))
            }])
            .unwrap();
        record_outcome(&store, "youtube:d", Some(found(Strength::Medium))).unwrap();
        assert_eq!(dismiss(&store, "youtube:d").unwrap().state, "dismissed");
        assert!(accept(&store, "youtube:d").is_err());
    }

    #[test]
    fn no_match_is_remembered_and_counts_attempts() {
        let (_d, store) = store();
        store
            .save_library_tracks(&[yt("", None, json!({}))])
            .unwrap();
        let Outcome::NoMatch(record) = record_outcome(&store, "youtube:abc", None).unwrap() else {
            panic!("expected no match")
        };
        assert_eq!((record.state.as_str(), record.attempts), ("nomatch", 1));
    }
}
