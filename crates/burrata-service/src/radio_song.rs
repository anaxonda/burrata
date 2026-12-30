//! Service actions for saved radio observations and their catalog matches.

use burrata_core::models::Track;
use burrata_providers::{
    acquisition::AcquisitionManager, artists::ArtistService, connections::ConnectionManager,
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::sync::Arc;

pub use burrata_providers::radio_song::{
    link_back, needs_resolution, pick, pick_from, resolve, Resolution, NO_MATCH, SEVERAL_MATCHES,
};

/// Only the live player and station history mark fresh observations. Consume the
/// mark before saving so a later copy or metadata edit keeps the saved listing.
pub(crate) fn prepare_broadcast(track: &mut Track) -> Option<String> {
    if track.provider != "radio_song"
        || track.provenance.as_object_mut()?.remove("freshBroadcast")? != true
    {
        return None;
    }
    Some(burrata_providers::radio::key_broadcast(track))
}

const MIGRATION_LOG: &str = "radio_song_migrations.v1";
/// How often the user asked to take the merges back.
const UNDO_REQUESTS: &str = "radio_song_migration_undos.v1";
/// Songs a run could not move, in the store's expiring provider cache: the migration runs after every
/// launch and must not ask the rate-limited catalogs about the same songs each time.
const FAILED: &str = "radio-song-migration.failed.v1";
const DAY_SECONDS: u64 = 24 * 60 * 60;

/// What the catalog lookup is based on. A song whose key differs is another song to look up.
fn lookup_key(track: &Track) -> String {
    use sha2::Digest;
    let facts = json!([
        track.id,
        track.artist,
        track.title,
        track.album,
        track.isrc,
        track.duration_seconds
    ]);
    format!("{:x}", sha2::Sha256::digest(facts.to_string().as_bytes()))
}

fn remember_failure(store: &Store, radio: &Track, reason: &str) {
    // The catalog's own answer holds for a week; an unreachable catalog is asked again the next day.
    let days = if reason == NO_MATCH || reason == SEVERAL_MATCHES {
        7
    } else {
        1
    };
    let _ = store.set_provider_cache(
        FAILED,
        &lookup_key(radio),
        &json!(reason),
        days * DAY_SECONDS,
    );
}

/// An undo while a run waits for a catalog ends that run, also when it had not merged anything yet:
/// otherwise it would go on merging right after the user took it back.
fn undo_requests(store: &Store) -> u64 {
    store
        .get_json_preference(UNDO_REQUESTS)
        .ok()
        .flatten()
        .and_then(|count| count.as_u64())
        .unwrap_or(0)
}

/// Songs whose merge the user took back: no later run moves them again.
fn taken_back(store: &Store) -> std::collections::HashSet<String> {
    let log = store.get_json_preference(MIGRATION_LOG).ok().flatten();
    log.as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row["state"] == "undone")
        .filter_map(|row| row["from"].as_str().map(str::to_owned))
        .collect()
}

/// Saved radio songs that still lack a confident catalog recording (library and favorites).
pub fn saved_unresolved(store: &Store) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    let mut saved = Vec::new();
    // By provider: loading the whole library to find a few radio songs costs time and memory.
    let library = store
        .list_library_tracks_from_provider("radio_song")
        .unwrap_or_default();
    let favorites = store.list_tracks("favorites", None).unwrap_or_default();
    for track in library.into_iter().chain(favorites) {
        if needs_resolution(&track) && seen.insert(track.id.clone()) {
            saved.push(track);
        }
    }
    saved
}

/// Migrate saved radio songs with `resolver`. One transaction per song; a log entry (old id, new id,
/// what the merge changed) is written before the merge so `undo_migration` can reverse it, and a rerun
/// skips songs that are already merged and songs that failed lately. `dry_run` looks every song up and
/// reports without changing the library. `mutations` is held only around each merge, never during a
/// lookup, so the song is read again under it: one that was removed or changed meanwhile is left alone.
/// Songs with details the user entered, or that the user merged with others, are never moved.
pub async fn migrate_with<F, Fut>(
    store: &Store,
    mutations: &tokio::sync::Mutex<()>,
    dry_run: bool,
    resolver: F,
) -> Value
where
    F: Fn(Track) -> Fut,
    Fut: std::future::Future<Output = Resolution>,
{
    let (mut migrated, mut would, mut needs_source) = (Vec::new(), Vec::new(), Vec::new());
    let undos = undo_requests(store);
    let taken_back = taken_back(store);
    for radio in saved_unresolved(store) {
        let label = format!("{} - {}", radio.artist, radio.title);
        if !store.may_merge_automatically(&radio.id).unwrap_or(false) {
            needs_source.push(json!({"trackId": radio.id, "title": label, "reason": "You edited or merged this song; it stays as it is"}));
            continue;
        }
        if taken_back.contains(&radio.id) {
            needs_source.push(json!({"trackId": radio.id, "title": label, "reason": "You took this change back; the song stays as it is"}));
            continue;
        }
        if !dry_run {
            if let Ok(Some(reason)) = store.get_provider_cache(FAILED, &lookup_key(&radio)) {
                needs_source.push(json!({"trackId": radio.id, "title": label, "reason": reason}));
                continue;
            }
        }
        let catalog = match resolver(radio.clone()).await {
            Resolution::Resolved(catalog) => catalog,
            Resolution::Unresolved(reason) => {
                if !dry_run {
                    remember_failure(store, &radio, &reason);
                }
                needs_source.push(json!({"trackId": radio.id, "title": label, "reason": reason}));
                continue;
            }
            Resolution::NotNeeded => continue,
        };
        // No await until the merge is logged and done.
        let _guard = mutations.lock().await;
        if undo_requests(store) != undos {
            break;
        }
        let unchanged = store
            .get_track(&radio.id)
            .ok()
            .flatten()
            .is_some_and(|now| needs_resolution(&now) && lookup_key(&now) == lookup_key(&radio));
        if !unchanged {
            continue;
        }
        let snapshot = match store.recording_merge_snapshot(&catalog.id, &radio.id) {
            Ok(snapshot) => snapshot,
            Err(reason) => {
                let reason = reason.to_string();
                if !dry_run {
                    remember_failure(store, &radio, &reason);
                }
                needs_source.push(json!({"trackId": radio.id, "title": label, "reason": reason}));
                continue;
            }
        };
        // Still its own recording, and still saved or liked: otherwise the merge would bring back
        // a song the user removed, or move one that was already merged elsewhere.
        let other = &snapshot["other"];
        if !store.may_merge_automatically(&radio.id).unwrap_or(false)
            || (other["inLibrary"] != true && other["favorite"] != true)
        {
            continue;
        }
        if dry_run {
            would.push(json!({"from": radio.id, "to": catalog.id, "title": label, "playlists": snapshot["other"]["members"], "favorite": snapshot["other"]["favorite"]}));
            continue;
        }
        let mut log = store
            .get_json_preference(MIGRATION_LOG)
            .ok()
            .flatten()
            .unwrap_or_else(|| json!([]));
        log.as_array_mut().map(|rows| rows.push(json!({"from": radio.id, "to": catalog.id, "state": "pending", "snapshot": snapshot})));
        if store.set_json_preference(MIGRATION_LOG, &log).is_err() {
            continue;
        }
        let done = store
            .merge_recording_automatically(&catalog.id, &radio.id)
            .is_ok();
        if let Some(row) = log.as_array_mut().and_then(|rows| rows.last_mut()) {
            row["state"] = json!(if done { "merged" } else { "failed" });
        }
        let _ = store.set_json_preference(MIGRATION_LOG, &log);
        if done {
            migrated.push(json!({"from": radio.id, "to": catalog.id, "title": label}));
        } else {
            remember_failure(store, &radio, "The merge failed");
            needs_source.push(json!({"trackId": radio.id, "title": label}));
        }
    }
    json!({"dryRun": dry_run, "migrated": migrated, "wouldMigrate": would, "needsSource": needs_source})
}

/// Reverse every logged merge (newest first). The original radio records were never deleted.
pub fn undo_migration(store: &Store) -> Result<usize, String> {
    store.set_json_preference(UNDO_REQUESTS, &json!(undo_requests(store) + 1))?;
    let mut log = store
        .get_json_preference(MIGRATION_LOG)?
        .unwrap_or_else(|| json!([]));
    let mut undone = 0;
    if let Some(rows) = log.as_array_mut() {
        for row in rows.iter_mut().rev() {
            if row["state"] == "merged" {
                store.undo_recording_merge(&row["snapshot"])?;
                row["state"] = json!("undone");
                undone += 1;
            }
        }
    }
    store.set_json_preference(MIGRATION_LOG, &log)?;
    Ok(undone)
}

/// Migrate saved radio songs through the catalog lookup (MusicBrainz, then Deezer).
pub async fn migrate_saved(
    store: &Arc<Store>,
    artists: &Arc<ArtistService>,
    acquisition: &Arc<AcquisitionManager>,
    connections: &Arc<ConnectionManager>,
    mutations: &tokio::sync::Mutex<()>,
    dry_run: bool,
) -> Value {
    migrate_with(store, mutations, dry_run, |track| {
        let (store, artists, acquisition, connections) = (
            store.clone(),
            artists.clone(),
            acquisition.clone(),
            connections.clone(),
        );
        async move { resolve(&store, &artists, &acquisition, &connections, &track).await }
    })
    .await
}

/// The JSON a tool returns for a resolution.
pub fn to_json(resolution: &Resolution) -> Value {
    match resolution {
        Resolution::NotNeeded => json!({"status":"notNeeded"}),
        Resolution::Resolved(track) => json!({"status":"resolved","track":track}),
        Resolution::Unresolved(reason) => json!({"status":"unresolved","reason":reason}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio() -> Track {
        Track {
            id: "radio_song:abc".into(),
            provider: "radio_song".into(),
            title: "Thick As Thieves".into(),
            artist: "Natalie Merchant".into(),
            album: Some("Ophelia".into()),
            provenance: json!({"radioStationId":"main","radioObservedAt":"2026-12-12T00:00:00Z"}),
            ..Default::default()
        }
    }

    fn recording(id: &str, title: &str, artist: &str, album: &str, seconds: f64) -> Track {
        Track {
            id: format!("musicbrainz:{id}"),
            provider: "musicbrainz".into(),
            provider_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: Some(album.into()),
            duration_seconds: Some(seconds),
            provenance: json!({"catalog":{"verified":true,"artists":[{"provider":"musicbrainz","id":"a","name":artist}]}}),
            ..Default::default()
        }
    }

    fn broadcast(album: Option<&str>) -> Track {
        let mut song = radio();
        song.provider_id = "abc".into();
        song.album = album.map(str::to_owned);
        song.provenance["freshBroadcast"] = json!(true);
        song
    }

    #[test]
    fn hearts_follow_only_the_linked_recording_across_reopen() {
        use burrata_providers::playlist_preferences::{
            set_favorite_membership, set_observed_favorite,
        };
        let (dir, store) = store_with(&[]);
        let mut studio = broadcast(Some("Ophelia"));
        let mut live = broadcast(Some("Live"));
        let mut unknown = broadcast(None);
        let studio_key = prepare_broadcast(&mut studio).unwrap();
        let live_key = prepare_broadcast(&mut live).unwrap();
        let unknown_key = prepare_broadcast(&mut unknown).unwrap();
        let catalog = recording("r1", &studio.title, &studio.artist, "Ophelia", 250.0);
        let resolved = link_back(&studio, pick(&studio, &[catalog]).unwrap());
        set_observed_favorite(&store, &resolved, true, Some(&studio_key)).unwrap();
        assert_eq!(
            store.favorite_radio_observations().unwrap(),
            [studio_key.clone()]
        );
        set_observed_favorite(&store, &live, true, Some(&live_key)).unwrap();
        drop(store);
        let store = burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
        let keys = store.favorite_radio_observations().unwrap();
        assert!(
            keys.contains(&studio_key) && keys.contains(&live_key) && !keys.contains(&unknown_key)
        );
        set_observed_favorite(&store, &unknown, false, Some(&unknown_key)).unwrap();
        assert_eq!(store.list_favorite_track_ids().unwrap().len(), 2);
        set_observed_favorite(&store, &studio, false, Some(&studio_key)).unwrap();
        assert_eq!(store.list_favorite_track_ids().unwrap(), [live.id.clone()]);
        assert_eq!(store.favorite_radio_observations().unwrap(), [live_key]);
        set_favorite_membership(&store, &live, false).unwrap();
        assert!(store.favorite_radio_observations().unwrap().is_empty());

        for key in [&studio_key, &unknown_key] {
            set_observed_favorite(&store, &resolved, true, Some(key)).unwrap();
        }
        assert_eq!(
            store.list_favorite_track_ids().unwrap(),
            [resolved.id.clone()]
        );
        assert_eq!(store.favorite_radio_observations().unwrap().len(), 2);
        set_observed_favorite(&store, &unknown, false, Some(&unknown_key)).unwrap();
        assert!(store.favorite_radio_observations().unwrap().is_empty());
        assert!(store.list_favorite_track_ids().unwrap().is_empty());
    }

    #[test]
    fn fresh_playlist_rows_use_only_reported_identity_and_saved_rows_keep_it() {
        let (_dir, store) = store_with(&[]);
        let mut a = broadcast(Some(" Live   Set "));
        let mut b = broadcast(Some("live set"));
        b.duration_seconds = Some(200.0);
        let mut coded = broadcast(None);
        coded.isrc = Some("us-abc-12-34567".into());
        let mut other = broadcast(Some("Other"));
        other.isrc = Some("USABC1234567".into());
        let target = store.create_collection("Radio").unwrap().id;
        crate::shared::edit_collection_entries(
            &store,
            None,
            &target,
            &[a.clone(), b.clone(), coded.clone(), other.clone()],
            false,
        )
        .unwrap();
        assert_eq!(prepare_broadcast(&mut a), prepare_broadcast(&mut b));
        assert_eq!(prepare_broadcast(&mut coded), prepare_broadcast(&mut other));
        assert_ne!(a.id, coded.id);
        let rows = store.list_tracks("collection", Some(&target)).unwrap();
        assert_eq!(
            rows.iter().map(|t| &t.id).collect::<Vec<_>>(),
            [&a.id, &a.id, &coded.id, &coded.id]
        );
        let mut edited = rows[0].clone();
        edited.album = Some("Different".into());
        let copy = store.create_collection("Copy").unwrap().id;
        crate::shared::edit_collection_entries(&store, None, &copy, &[edited], true).unwrap();
        assert_eq!(
            store.list_tracks("collection", Some(&copy)).unwrap()[0].id,
            a.id
        );
    }

    #[test]
    fn adopts_the_single_matching_recording_and_links_back() {
        let rows = [
            recording(
                "r1",
                "Thick as Thieves",
                "Natalie Merchant",
                "Ophelia",
                250.0,
            ),
            recording("r2", "Other Song", "Natalie Merchant", "Ophelia", 200.0),
        ];
        let catalog = pick(&radio(), &rows).unwrap();
        assert_eq!(catalog.provider_id, "r1");
        let linked = link_back(&radio(), catalog);
        assert_eq!(
            linked.provenance["radioObservation"]["trackId"],
            "radio_song:abc"
        );
        assert_eq!(linked.provenance["catalog"]["verified"], true);
        assert!(!needs_resolution(&linked));
    }

    #[test]
    fn refuses_when_nothing_or_several_recordings_match() {
        assert!(pick(
            &radio(),
            &[recording(
                "r1",
                "Different",
                "Natalie Merchant",
                "Ophelia",
                200.0
            )]
        )
        .is_err());
        assert!(pick(
            &radio(),
            &[recording(
                "r1",
                "Thick As Thieves",
                "Someone Else",
                "Ophelia",
                250.0
            )]
        )
        .is_err());
        let two = [
            recording("r1", "Thick As Thieves", "Natalie Merchant", "Live", 250.0),
            recording("r2", "Thick As Thieves", "Natalie Merchant", "Other", 251.0),
        ];
        assert_eq!(
            pick(&radio(), &two).unwrap_err(),
            "More than one catalog recording matches this song"
        );
    }

    #[test]
    fn the_album_breaks_a_tie_and_the_length_rules_out_a_different_cut() {
        let rows = [
            recording("r1", "Thick As Thieves", "Natalie Merchant", "Live", 250.0),
            recording(
                "r2",
                "Thick As Thieves",
                "Natalie Merchant",
                "Ophelia",
                251.0,
            ),
        ];
        assert_eq!(pick(&radio(), &rows).unwrap().provider_id, "r2");
        let mut timed = radio();
        timed.duration_seconds = Some(400.0);
        assert!(pick(&timed, &rows).is_err());
    }

    #[test]
    fn deezer_rows_are_matched_by_the_same_policy() {
        let mut row = recording(
            "d1",
            "Thick As Thieves",
            "Natalie Merchant",
            "Ophelia",
            250.0,
        );
        row.provider = "deezer".into();
        assert!(pick(&radio(), std::slice::from_ref(&row)).is_err());
        assert_eq!(
            pick_from(&radio(), &[row], "deezer").unwrap().provider_id,
            "d1"
        );
    }

    #[test]
    fn a_remix_never_resolves_to_the_original_recording_or_the_reverse() {
        let mut remix = radio();
        remix.title = "Walking on a Dream (Kaskade Remix)".into();
        remix.artist = "Empire of the Sun".into();
        let original = recording(
            "o1",
            "Walking on a Dream",
            "Empire of the Sun",
            "Walking on a Dream",
            198.0,
        );
        assert!(pick(&remix, std::slice::from_ref(&original)).is_err());
        let mut plain = remix.clone();
        plain.title = "Walking on a Dream".into();
        let kaskade = recording(
            "k1",
            "Walking on a Dream (Kaskade Remix)",
            "Empire of the Sun",
            "Remixes",
            250.0,
        );
        assert!(pick(&plain, std::slice::from_ref(&kaskade)).is_err());
        assert_eq!(
            pick(&remix, &[original, kaskade]).unwrap().provider_id,
            "k1"
        );
    }

    #[test]
    fn only_unverified_radio_songs_need_resolution() {
        assert!(needs_resolution(&radio()));
        assert!(!needs_resolution(&recording("r1", "T", "A", "B", 1.0)));
    }

    fn saved_radio(title: &str, artist: &str) -> Track {
        Track {
            id: format!("radio_song:{title}"),
            provider: "radio_song".into(),
            provider_id: title.into(),
            source_url: format!("radio://{title}"),
            title: title.into(),
            artist: artist.into(),
            album: Some("Ophelia".into()),
            provenance: json!({"catalog":{"verified":false}}),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn migration_keeps_likes_and_playlist_order_is_undoable_and_leaves_unresolved_songs() {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
        let other = Track {
            id: "test:other".into(),
            provider: "test".into(),
            provider_id: "other".into(),
            source_url: "https://example.test/o".into(),
            title: "Other".into(),
            artist: "Someone".into(),
            ..Default::default()
        };
        let (liked, unresolved) = (
            saved_radio("Thick As Thieves", "Natalie Merchant"),
            saved_radio("Unknown Thing", "Nobody"),
        );
        for track in [&liked, &unresolved, &other] {
            store.save_track(track).unwrap();
        }
        store.set_favorite(&liked, true).unwrap();
        let (a, b) = (
            store.create_collection("A").unwrap(),
            store.create_collection("B").unwrap(),
        );
        store
            .add_to_collection(&a.id, &[other.clone(), liked.clone(), unresolved.clone()])
            .unwrap();
        store.add_to_collection(&b.id, &[liked.clone()]).unwrap();
        let catalog = recording(
            "r1",
            "Thick As Thieves",
            "Natalie Merchant",
            "Ophelia",
            250.0,
        );
        let resolver = |track: Track| {
            let catalog = catalog.clone();
            async move {
                if track.title == "Thick As Thieves" {
                    Resolution::Resolved(Box::new(link_back(&track, catalog)))
                } else {
                    Resolution::Unresolved("No catalog recording matches this song".into())
                }
            }
        };
        let ids = |view: &str, collection: Option<&str>| {
            store
                .list_tracks(view, collection)
                .unwrap()
                .into_iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        store.cache_track(&catalog).unwrap();
        let before = (
            ids("collection", Some(&a.id)),
            ids("collection", Some(&b.id)),
            ids("favorites", None),
        );

        let lock = tokio::sync::Mutex::new(());
        let dry = migrate_with(&store, &lock, true, &resolver).await;
        assert_eq!(dry["wouldMigrate"].as_array().unwrap().len(), 1);
        assert_eq!(dry["needsSource"].as_array().unwrap().len(), 1);
        assert_eq!(
            (
                ids("collection", Some(&a.id)),
                ids("collection", Some(&b.id)),
                ids("favorites", None)
            ),
            before
        );

        let done = migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(done["migrated"].as_array().unwrap().len(), 1);
        let after_a = ids("collection", Some(&a.id));
        assert_eq!(after_a.len(), 3);
        assert!(after_a.contains(&"musicbrainz:r1".to_string()) && !after_a.contains(&liked.id));
        assert!(after_a.contains(&unresolved.id));
        assert_eq!(ids("collection", Some(&b.id)), ["musicbrainz:r1"]);
        assert_eq!(ids("favorites", None), ["musicbrainz:r1"]);
        // Order is kept: the migrated song still sits between the two other rows.
        assert_eq!(
            after_a.iter().position(|id| id == "musicbrainz:r1"),
            before.0.iter().position(|id| *id == liked.id)
        );

        let again = migrate_with(&store, &lock, false, &resolver).await;
        assert!(again["migrated"].as_array().unwrap().is_empty());

        assert_eq!(undo_migration(&store).unwrap(), 1);
        assert_eq!(
            (
                ids("collection", Some(&a.id)),
                ids("collection", Some(&b.id)),
                ids("favorites", None)
            ),
            before
        );
        assert_eq!(undo_migration(&store).unwrap(), 0);
    }

    fn store_with(tracks: &[&Track]) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
        for track in tracks {
            store.save_track(track).unwrap();
        }
        (dir, store)
    }

    #[tokio::test]
    async fn a_failed_song_is_not_looked_up_again_on_the_next_run() {
        let song = saved_radio("Unknown Thing", "Nobody");
        let (_dir, store) = store_with(&[&song]);
        let lock = tokio::sync::Mutex::new(());
        let lookups = std::sync::atomic::AtomicUsize::new(0);
        let resolver = |_: Track| {
            lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Resolution::Unresolved(NO_MATCH.into()) }
        };
        let count = || lookups.load(std::sync::atomic::Ordering::SeqCst);

        // A dry run remembers nothing.
        migrate_with(&store, &lock, true, &resolver).await;
        assert_eq!(count(), 1);
        migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(count(), 2);
        let next_launch = migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(count(), 2, "the failed song is not looked up again");
        assert_eq!(next_launch["needsSource"][0]["trackId"], song.id.as_str());
        assert_eq!(next_launch["needsSource"][0]["reason"], NO_MATCH);

        // Corrected facts make it a new question.
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET metadata=json_set(metadata,'$.title','Known Thing') WHERE id=?1",
                [&song.id],
            )
            .unwrap();
        migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(count(), 3);
    }

    /// Run a migration whose song is altered by `sql` while the catalog is being asked.
    async fn migrate_while(sql: &str) -> (Value, Value) {
        let song = saved_radio("Thick As Thieves", "Natalie Merchant");
        let (_dir, store) = store_with(&[&song]);
        let catalog = recording(
            "r1",
            "Thick As Thieves",
            "Natalie Merchant",
            "Ophelia",
            250.0,
        );
        store.cache_track(&catalog).unwrap();
        let lock = tokio::sync::Mutex::new(());
        let resolver = |track: Track| {
            assert!(
                lock.try_lock().is_ok(),
                "other changes can run during a lookup"
            );
            store
                .lock_connection()
                .unwrap()
                .execute(sql, [&track.id])
                .unwrap();
            let linked = link_back(&track, catalog.clone());
            async move { Resolution::Resolved(Box::new(linked)) }
        };
        let result = migrate_with(&store, &lock, false, &resolver).await;
        let log = store
            .get_json_preference(MIGRATION_LOG)
            .unwrap()
            .unwrap_or(Value::Null);
        (result, log)
    }

    #[tokio::test]
    async fn a_song_removed_or_changed_during_the_lookup_is_not_merged() {
        // Control: an untouched song is merged, with the lock free during the lookup.
        let (result, log) =
            migrate_while("UPDATE catalog_listings SET in_library=in_library WHERE id=?1").await;
        assert_eq!(result["migrated"].as_array().unwrap().len(), 1);
        assert_eq!(log[0]["state"], "merged");
        for sql in [
            "UPDATE recordings SET manual_metadata='{\"bpm\":98}' WHERE id=?1",
            "INSERT INTO catalog_listings(id,provider,provider_id,recording_id,source_url,metadata,updated_at,in_library) SELECT id||':twin',provider,provider_id||':twin',recording_id,source_url,metadata,updated_at,0 FROM catalog_listings WHERE id=?1",
            "UPDATE catalog_listings SET in_library=0 WHERE id=?1",
            "UPDATE catalog_listings SET metadata=json_set(metadata,'$.title','Another Song') WHERE id=?1",
        ] {
            let (result, log) = migrate_while(sql).await;
            assert!(result["migrated"].as_array().unwrap().is_empty(), "{sql}");
            assert!(log.is_null(), "nothing was logged or merged: {sql}");
        }
    }

    #[tokio::test]
    async fn an_edited_song_keeps_its_corrections_and_an_undo_ends_a_running_migration() {
        let (edited, first, second) = (
            saved_radio("Edited Song", "Nobody"),
            saved_radio("First Song", "Somebody"),
            saved_radio("Second Song", "Somebody"),
        );
        let (_dir, store) = store_with(&[&edited, &first, &second]);
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE recordings SET manual_metadata='{\"bpm\":98}' WHERE id=?1",
                [&edited.id],
            )
            .unwrap();
        let lock = tokio::sync::Mutex::new(());
        let lookups = std::sync::atomic::AtomicUsize::new(0);
        let resolver = |track: Track| {
            assert_ne!(track.id, edited.id, "an edited song is not even looked up");
            if lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                // The first song is merged; the user takes it back while the second is looked up.
                assert_eq!(undo_migration(&store).unwrap(), 1);
            }
            let found = recording(
                &format!("r-{}", track.title),
                &track.title,
                &track.artist,
                "Album",
                250.0,
            );
            store.cache_track(&found).unwrap();
            let linked = link_back(&track, found);
            async move { Resolution::Resolved(Box::new(linked)) }
        };
        let result = migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(lookups.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            result["migrated"].as_array().unwrap().len(),
            1,
            "nothing is merged after the undo"
        );
        let mut left: Vec<String> = saved_unresolved(&store).into_iter().map(|t| t.id).collect();
        left.sort();
        let mut all = vec![edited.id.clone(), first.id.clone(), second.id.clone()];
        all.sort();
        assert_eq!(left, all, "every song is its own recording again");
        assert_eq!(
            store.get_track(&edited.id).unwrap().unwrap().bpm,
            Some(98.0)
        );
        // The next launch leaves the song that was taken back alone; the other one is still moved.
        let result = migrate_with(&store, &lock, false, &resolver).await;
        assert_eq!(lookups.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(result["migrated"].as_array().unwrap().len(), 1);
        let left = saved_unresolved(&store);
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|track| track.id == edited.id));
    }

    #[tokio::test]
    async fn a_later_re_recording_never_takes_the_place_of_a_saved_original() {
        let song = saved_radio("Thick As Thieves", "Natalie Merchant");
        let (_dir, store) = store_with(&[&song]);
        store.set_favorite(&song, true).unwrap();
        let list = store.create_collection("A").unwrap();
        store.add_to_collection(&list.id, &[song.clone()]).unwrap();
        let mut original = recording("old", &song.title, &song.artist, "Ophelia", 250.0);
        original.version = Some("original 1985 recording".into());
        let later = recording("new", &song.title, &song.artist, "Second Thoughts", 251.0);
        let rows = [original, later];
        for row in &rows {
            store.cache_track(row).unwrap();
        }
        let lock = tokio::sync::Mutex::new(());
        let resolver = |track: Track| {
            let found = pick_from(&track, &rows, "musicbrainz");
            async move {
                match found {
                    Ok(row) => Resolution::Resolved(Box::new(link_back(&track, row))),
                    Err(reason) => Resolution::Unresolved(reason),
                }
            }
        };
        for dry_run in [true, false] {
            let result = migrate_with(&store, &lock, dry_run, &resolver).await;
            assert_eq!(result["migrated"], json!([]));
            assert_eq!(result["wouldMigrate"], json!([]));
            assert_eq!(result["needsSource"][0]["reason"], SEVERAL_MATCHES);
        }
        for (view, collection) in [("favorites", None), ("collection", Some(list.id.as_str()))] {
            let tracks = store.list_tracks(view, collection).unwrap();
            let ids: Vec<&str> = tracks.iter().map(|track| track.id.as_str()).collect();
            assert_eq!(ids, [song.id.as_str()], "{view}");
        }
        assert_eq!(saved_unresolved(&store).len(), 1);
    }

    /// The station's ISRC belongs to a recording the first catalog could not settle on; the second
    /// catalog has one tidy match with another ISRC.
    #[tokio::test]
    async fn a_second_catalog_never_merges_a_recording_with_another_isrc() {
        let mut song = saved_radio("Thick As Thieves", "Natalie Merchant");
        song.album = Some("Ophelia".into());
        song.isrc = Some("USEE19800001".into());
        let (_dir, store) = store_with(&[&song]);
        let mut live = recording("live", &song.title, &song.artist, "Live", 250.0);
        live.version = Some("live, 1999-06-13".into());
        live.isrc = song.isrc.clone();
        let studio = recording("studio", &song.title, &song.artist, "Ophelia", 251.0);
        let mut other = recording("7", &song.title, &song.artist, "Ophelia", 251.0);
        other.id = "deezer:7".into();
        other.provider = "deezer".into();
        other.isrc = Some("USEE10500002".into());
        store.cache_track(&other).unwrap();
        let first = [live, studio];
        let lock = tokio::sync::Mutex::new(());
        let run = |second: Track, dry_run: bool| {
            let (store, lock, first) = (&store, &lock, &first);
            async move {
                migrate_with(store, lock, dry_run, |track: Track| {
                    let mut answers = burrata_providers::radio_song::CatalogAnswers::default();
                    let found = answers
                        .next(&track, first, "musicbrainz")
                        .or_else(|| answers.next(&track, &[second.clone()], "deezer"));
                    let answer = match found {
                        Some(row) => Resolution::Resolved(Box::new(link_back(&track, row))),
                        None => Resolution::Unresolved(answers.reason().to_owned()),
                    };
                    async move { answer }
                })
                .await
            }
        };
        for dry_run in [true, false] {
            let result = run(other.clone(), dry_run).await;
            assert_eq!(result["migrated"], json!([]));
            assert_eq!(result["wouldMigrate"], json!([]));
            assert_eq!(result["needsSource"][0]["reason"], SEVERAL_MATCHES);
        }
        assert_eq!(saved_unresolved(&store).len(), 1);
        // A row with the station's ISRC settles it.
        let mut right = other;
        (right.id, right.provider_id) = ("deezer:8".into(), "8".into());
        right.isrc = song.isrc.clone();
        store.cache_track(&right).unwrap();
        let result = run(right, true).await;
        assert_eq!(result["wouldMigrate"][0]["to"], "deezer:8");
    }

    #[tokio::test]
    async fn a_saved_listing_with_another_isrc_is_never_merged_into() {
        let mut song = saved_radio("Thick As Thieves", "Natalie Merchant");
        song.isrc = Some("USEE19800001".into());
        let (dir, store) = store_with(&[&song]);
        store.set_favorite(&song, true).unwrap();
        let mut listed = recording("7", &song.title, &song.artist, "Ophelia", 251.0);
        (listed.id, listed.provider) = ("deezer:7".into(), "deezer".into());
        let mut found = listed.clone();
        listed.isrc = Some("USEE10500002".into());
        store.cache_track(&listed).unwrap();
        drop(store);
        let lock = tokio::sync::Mutex::new(());
        // The second round starts from the reopened database.
        for _ in 0..2 {
            let store =
                burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
            for dry_run in [true, false] {
                // The lookup refuses the row that lacks the code; a resolver that misses it is
                // stopped by the destination itself.
                for checked in [true, false] {
                    // Forget the refusal of the round before.
                    let key = lookup_key(&saved_unresolved(&store)[0]);
                    store
                        .set_provider_cache(FAILED, &key, &json!(null), 0)
                        .unwrap();
                    let result = migrate_with(&store, &lock, dry_run, |track: Track| {
                        let mut answers = burrata_providers::radio_song::CatalogAnswers::default();
                        let answer = if checked {
                            answers
                                .adopt(&store, &track, &mut vec![found.clone()], "deezer")
                                .unwrap_or_else(|| {
                                    Resolution::Unresolved(answers.reason().to_owned())
                                })
                        } else {
                            Resolution::Resolved(Box::new(link_back(&track, found.clone())))
                        };
                        async move { answer }
                    })
                    .await;
                    assert_eq!(result["migrated"], json!([]));
                    assert_eq!(result["wouldMigrate"], json!([]));
                    let reason = result["needsSource"][0]["reason"].as_str().unwrap();
                    assert_eq!(reason.contains("names another recording"), !checked);
                }
            }
            // The merge checks for itself, whatever came before it.
            let merged = store.merge_recording_automatically("deezer:7", &song.id);
            assert!(merged
                .unwrap_err()
                .to_string()
                .contains("another recording"));
            assert_eq!(saved_unresolved(&store).len(), 1);
            let favorites = store.list_tracks("favorites", None).unwrap();
            assert_eq!(favorites.len(), 1);
            assert_eq!(favorites[0].id, song.id);
        }
        // The same listing with the station's ISRC is fine.
        found.isrc = song.isrc.clone();
        (found.id, found.provider_id) = ("deezer:8".into(), "8".into());
        let store = burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
        store.cache_track(&found).unwrap();
        store.recording_merge_snapshot(&found.id, &song.id).unwrap();
        store
            .merge_recording_automatically(&found.id, &song.id)
            .unwrap();
        assert!(saved_unresolved(&store).is_empty());
    }

    #[tokio::test]
    async fn a_listing_merged_into_another_recording_never_gets_the_like() {
        let mut song = saved_radio("Thick As Thieves", "Natalie Merchant");
        song.isrc = Some("USEE19800001".into());
        let (dir, store) = store_with(&[&song]);
        let mut other = recording("b", &song.title, &song.artist, "Ophelia", 251.0);
        other.isrc = Some("USEE10500002".into());
        let mut alias = recording("7", &song.title, &song.artist, "Ophelia", 251.0);
        (alias.id, alias.provider) = ("deezer:7".into(), "deezer".into());
        for track in [&other, &alias] {
            store.cache_track(track).unwrap();
        }
        store
            .merge_recording_automatically(&other.id, &alias.id)
            .unwrap();
        drop(store);
        let lock = tokio::sync::Mutex::new(());
        for _ in 0..2 {
            let store =
                burrata_engine::storage_open::open_store(&dir.path().join("l.sqlite")).unwrap();
            let state = || {
                [&other.id, &alias.id].map(|id| {
                    let track = store.get_track(id).unwrap().unwrap();
                    let saved = store.recording_is_in_library(id).unwrap();
                    (track.favorite, track.isrc, saved)
                })
            };
            let before = state();
            assert!(before.iter().all(|(liked, _, saved)| !liked && !saved));
            let resolve = |track: Track| {
                let mut answers = burrata_providers::radio_song::CatalogAnswers::default();
                let answer = answers
                    .adopt(&store, &track, &mut vec![alias.clone()], "deezer")
                    .unwrap_or_else(|| Resolution::Unresolved(answers.reason().to_owned()));
                async move { answer }
            };
            // As the like does it: the catalog recording when there is one, else the station song.
            let liked = match resolve(song.clone()).await {
                Resolution::Resolved(catalog) => *catalog,
                _ => song.clone(),
            };
            assert_eq!(liked.id, song.id);
            burrata_providers::playlist_preferences::set_favorite_membership(&store, &liked, true)
                .unwrap();
            for dry_run in [true, false] {
                let result = migrate_with(&store, &lock, dry_run, &resolve).await;
                assert_eq!(result["migrated"], json!([]));
                assert_eq!(result["wouldMigrate"], json!([]));
                assert_eq!(result["needsSource"][0]["trackId"], song.id);
            }
            assert_eq!(state(), before);
            let favorites = store.list_tracks("favorites", None).unwrap();
            let ids: Vec<&str> = favorites.iter().map(|track| track.id.as_str()).collect();
            assert_eq!(ids, [song.id.as_str()]);
        }
    }

    #[tokio::test]
    async fn an_undo_before_the_first_merge_ends_the_run_too() {
        let song = saved_radio("Thick As Thieves", "Natalie Merchant");
        let (_dir, store) = store_with(&[&song]);
        let found = recording("r1", &song.title, &song.artist, "Ophelia", 250.0);
        store.cache_track(&found).unwrap();
        let lock = tokio::sync::Mutex::new(());
        let result = migrate_with(&store, &lock, false, |track: Track| {
            assert_eq!(undo_migration(&store).unwrap(), 0);
            let linked = link_back(&track, found.clone());
            async move { Resolution::Resolved(Box::new(linked)) }
        })
        .await;
        assert!(result["migrated"].as_array().unwrap().is_empty());
        assert_eq!(saved_unresolved(&store).len(), 1);
    }
}
