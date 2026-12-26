//! "Last played" and "My plays" across the history and library databases.
use super::*;
use std::sync::Arc;
use tempfile::{tempdir, TempDir};

fn song(id: &str, title: &str, album: &str, added: &str) -> Track {
    Track {
        id: format!("catalog:{id}"),
        provider: "catalog".into(),
        provider_id: id.into(),
        title: title.into(),
        artist: format!("{album} artist"),
        album: Some(album.into()),
        date_added: Some(added.into()),
        ..Track::default()
    }
}

fn profile(tracks: &[Track]) -> (TempDir, Store, Arc<PlaybackHistory>) {
    let dir = tempdir().unwrap();
    let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
    if !tracks.is_empty() {
        store.save_library_tracks(tracks).unwrap();
    }
    let history = Arc::new(PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap());
    store.set_play_stats_source(history.clone());
    (dir, store, history)
}

fn play(history: &PlaybackHistory, session: &str, track: &Track, day: u32) {
    history
        .record_at(
            session,
            "catalog",
            track,
            None,
            &format!("2026-01-{day:02}T10:00:00+00:00"),
        )
        .unwrap();
}

fn titles(
    store: &Store,
    view: &str,
    collection: Option<&str>,
    sort: &str,
    direction: &str,
) -> Vec<String> {
    store
        .list_tracks_page(
            view,
            collection,
            100,
            0,
            None,
            Some(sort),
            Some(direction),
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0
        .into_iter()
        .map(|track| track.title)
        .collect()
}

fn stats(history: &PlaybackHistory) -> Vec<(String, i64, String)> {
    let connection = history.lock_connection().unwrap();
    let mut statement = connection
        .prepare(
            "SELECT track_id,plays,strftime('%d',last_played) FROM playback_track_stats ORDER BY 1",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

fn library() -> Vec<Track> {
    vec![
        song("d", "Delta", "North", "2026-03-04"),
        song("b", "Bravo", "South", "2026-03-02"),
        song("c", "Charlie", "South", "2026-03-09"),
        song("a", "Alpha", "North", "2026-03-01"),
        song("e", "Echo", "West", "2026-03-05"),
    ]
}

#[test]
fn songs_sort_by_history_with_never_played_last_and_ties_by_title() {
    let tracks = library();
    let (_dir, store, history) = profile(&tracks);
    let [delta, bravo, charlie, ..] = [&tracks[0], &tracks[1], &tracks[2]];
    play(&history, "1", delta, 1);
    play(&history, "2", delta, 2);
    play(&history, "3", charlie, 9);
    play(&history, "4", bravo, 3);
    play(&history, "5", bravo, 4);

    // Alpha and Echo were never played: last in both directions, by title.
    assert_eq!(
        titles(&store, "library", None, "lastPlayed", "desc"),
        ["Charlie", "Bravo", "Delta", "Alpha", "Echo"]
    );
    assert_eq!(
        titles(&store, "library", None, "lastPlayed", "asc"),
        ["Delta", "Bravo", "Charlie", "Alpha", "Echo"]
    );
    assert_eq!(
        titles(&store, "library", None, "myPlays", "desc"),
        ["Bravo", "Delta", "Charlie", "Alpha", "Echo"]
    );
    assert_eq!(
        titles(&store, "library", None, "myPlays", "asc"),
        ["Charlie", "Bravo", "Delta", "Alpha", "Echo"]
    );
    // Paging and the prefix used to play from a view follow the same order.
    let page = store
        .list_tracks_page(
            "library",
            None,
            2,
            2,
            None,
            Some("myPlays"),
            Some("desc"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(page.1, 5);
    assert_eq!(
        page.0
            .iter()
            .map(|track| track.title.as_str())
            .collect::<Vec<_>>(),
        ["Charlie", "Alpha"]
    );
    let prefix = store
        .list_track_prefix(
            "library",
            None,
            3,
            None,
            Some("lastPlayed"),
            Some("desc"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        prefix
            .0
            .iter()
            .map(|entry| entry.listing_id.as_str())
            .collect::<Vec<_>>(),
        ["catalog:c", "catalog:b", "catalog:d"]
    );
}

#[test]
fn summary_follows_sync_delete_clear_and_older_histories() {
    let tracks = library();
    let (dir, _store, history) = profile(&tracks);
    let delta = &tracks[0];
    play(&history, "1", delta, 1);
    play(&history, "1", delta, 5); // A repeated session is one play.
    history
        .sync_apply(
            "synced",
            false,
            &serde_json::json!({"playedAt":"2026-01-07T10:00:00Z","provider":"catalog","track":delta}),
        )
        .unwrap();
    assert_eq!(stats(&history), [("catalog:d".into(), 2, "07".into())]);
    // An older build's deletion carries no mark: the play is kept.
    history.sync_apply("synced", true, &Value::Null).unwrap();
    assert_eq!(stats(&history), [("catalog:d".into(), 2, "07".into())]);
    history
        .sync_apply(
            "synced",
            true,
            &burrata_store::storage::device_sync::explicit_deletion(),
        )
        .unwrap();
    assert_eq!(stats(&history), [("catalog:d".into(), 1, "01".into())]);
    history.clear().unwrap();
    assert!(stats(&history).is_empty());

    // A history written before the summary existed is summarized once when opened.
    play(&history, "2", delta, 2);
    play(&history, "3", delta, 3);
    history
        .lock_connection()
        .unwrap()
        .execute_batch("DROP TRIGGER playback_track_stats_insert; DROP TRIGGER playback_track_stats_delete; DROP TRIGGER playback_track_stats_update; DROP TABLE playback_track_stats;")
        .unwrap();
    drop(history);
    let reopened = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
    assert_eq!(stats(&reopened), [("catalog:d".into(), 2, "03".into())]);
}

#[test]
fn albums_artists_and_playlists_sort_by_their_songs() {
    let tracks = library();
    let (_dir, store, history) = profile(&tracks);
    play(&history, "1", &tracks[0], 8); // North
    play(&history, "2", &tracks[1], 2); // South
    play(&history, "3", &tracks[2], 3); // South

    let names = |kind: &str, sort: &str, descending: bool| -> Vec<String> {
        store
            .list_library_entities_filtered(
                kind,
                None,
                "",
                None,
                None,
                sort,
                descending,
                50,
                0,
                Default::default(),
            )
            .unwrap()
            .items
            .into_iter()
            .map(|entity| entity.name)
            .collect()
    };
    assert_eq!(
        names("album", "lastPlayed", true),
        ["North", "South", "West"]
    );
    assert_eq!(
        names("album", "lastPlayed", false),
        ["South", "North", "West"]
    );
    assert_eq!(names("album", "myPlays", true), ["South", "North", "West"]);
    assert_eq!(names("album", "myPlays", false), ["North", "South", "West"]);
    // Newest added song: South 03-09, West 03-05, North 03-04.
    assert_eq!(
        names("album", "dateAdded", true),
        ["South", "West", "North"]
    );
    assert_eq!(
        names("album", "dateAdded", false),
        ["North", "West", "South"]
    );
    assert_eq!(
        names("artist", "lastPlayed", true),
        ["North artist", "South artist", "West artist"]
    );
    assert_eq!(
        names("artist", "myPlays", true),
        ["South artist", "North artist", "West artist"]
    );
    assert_eq!(
        names("artist", "dateAdded", true),
        ["South artist", "West artist", "North artist"]
    );

    let south = store
        .list_library_entities("album", None, "South", 10, 0)
        .unwrap()
        .items
        .remove(0);
    let inside: Vec<String> = store
        .list_library_entity_tracks(&south.id, "", "lastPlayed", true, "all", None, None, 10, 0)
        .unwrap()
        .tracks
        .into_iter()
        .map(|track| track.title)
        .collect();
    assert_eq!(inside, ["Charlie", "Bravo"]);

    let quiet = store.create_collection("Quiet").unwrap();
    let old = store.create_collection("Old").unwrap();
    let new = store.create_collection("New").unwrap();
    store.add_to_collection(&quiet.id, &tracks[3..4]).unwrap();
    store.add_to_collection(&old.id, &tracks[1..2]).unwrap();
    store.add_to_collection(&new.id, &tracks[0..2]).unwrap();
    let played = store.collection_last_played().unwrap();
    assert!(played[&new.id] > played[&old.id]);
    assert!(!played.contains_key(&quiet.id));
    assert_eq!(
        titles(&store, "collection", Some(&new.id), "lastPlayed", "asc"),
        ["Bravo", "Delta"]
    );
}

#[test]
fn a_play_of_another_listing_of_the_recording_counts() {
    let tracks = library();
    let (dir, store, history) = profile(&tracks);
    let mut other = song("d2", "Delta (other source)", "North", "2026-03-04");
    other.provider = "youtube".into();
    other.id = "youtube:d2".into();
    store.cache_track(&other).unwrap();
    rusqlite::Connection::open(dir.path().join("library.sqlite"))
        .unwrap()
        .execute_batch("UPDATE catalog_listings SET recording_id=(SELECT recording_id FROM catalog_listings WHERE id='catalog:d') WHERE id='youtube:d2'")
        .unwrap();
    play(&history, "1", &other, 4);
    play(&history, "2", &tracks[1], 5);
    play(&history, "3", &other, 6);
    assert_eq!(
        titles(&store, "library", None, "myPlays", "desc")[..2],
        ["Delta", "Bravo"]
    );
}

#[test]
fn sorted_pages_follow_every_history_writer() {
    let tracks = library();
    let (dir, store, history) = profile(&tracks);
    let first = || titles(&store, "library", None, "myPlays", "desc")[0].clone();
    play(&history, "1", &tracks[1], 1);
    assert_eq!(first(), "Bravo");
    play(&history, "2", &tracks[2], 2);
    play(&history, "3", &tracks[2], 3);
    assert_eq!(first(), "Charlie");
    history.remove_entry("3").unwrap();
    history.remove_entry("2").unwrap();
    assert_eq!(first(), "Bravo");
    history
        .sync_apply(
            "synced",
            false,
            &serde_json::json!({"playedAt":"2026-01-07T10:00:00Z","provider":"catalog","track":&tracks[4]}),
        )
        .unwrap();
    history
        .sync_apply(
            "synced-2",
            false,
            &serde_json::json!({"playedAt":"2026-01-08T10:00:00Z","provider":"catalog","track":&tracks[4]}),
        )
        .unwrap();
    assert_eq!(first(), "Echo");
    // A restore import writes through its own connection.
    let other = rusqlite::Connection::open(dir.path().join("history.sqlite")).unwrap();
    for session in ["i1", "i2", "i3"] {
        other
            .execute(
                "INSERT INTO playback_history VALUES(?1,'2026-01-09T10:00:00Z','catalog',?2,NULL)",
                params![session, serde_json::to_string(&tracks[0]).unwrap()],
            )
            .unwrap();
    }
    assert_eq!(first(), "Delta");
}

/// Puts `history` in the state of a build without the summary, with `plays` plays to add.
fn legacy_history(history: &PlaybackHistory, track: &Track, plays: usize) {
    let connection = history.lock_connection().unwrap();
    connection
        .execute_batch("DROP TRIGGER playback_track_stats_insert; DROP TRIGGER playback_track_stats_delete; DROP TRIGGER playback_track_stats_update; DROP TABLE playback_track_stats; DROP TABLE playback_track_stats_state; BEGIN")
        .unwrap();
    for n in 0..plays {
        connection
            .execute(
                "INSERT INTO playback_history VALUES(?1,'2026-01-02T10:00:00+00:00','catalog',?2,NULL)",
                params![format!("s{n:06}"), serde_json::to_string(track).unwrap()],
            )
            .unwrap();
    }
    connection.execute_batch("COMMIT").unwrap();
}

#[test]
fn open_summarizes_one_batch_and_an_interrupted_backfill_stays_exact() {
    let tracks = library();
    let delta = &tracks[0];
    let (dir, _store, history) = profile(&tracks);
    let total = 2 * TRACK_STATS_BATCH + 10;
    legacy_history(&history, delta, total);
    drop(history);
    let path = dir.path().join("history.sqlite");
    let history = PlaybackHistory::open(&path).unwrap();
    let summed = |history: &PlaybackHistory| -> i64 {
        history
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT COALESCE(sum(plays),0) FROM playback_track_stats",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let exact = |history: &PlaybackHistory| -> Vec<(i64, f64)> {
        history
            .play_stats()
            .unwrap()
            .into_iter()
            .map(|stat| (stat.plays, stat.last_played.unwrap()))
            .collect()
    };
    // Opening did one batch of the work, and sorting is exact all the same.
    assert_eq!(summed(&history), TRACK_STATS_BATCH as i64);
    assert_eq!(exact(&history)[0].0, total as i64);

    // Changes on both sides of the cursor, the newest play among them.
    play(&history, "a-counted", delta, 20); // before "s...": counted by the trigger
    play(&history, "z-pending", delta, 25); // after: left to a batch
    assert!(history.remove_entry("s000001").unwrap()); // counted
    assert!(history.remove_entry(&format!("s{:06}", total - 1)).unwrap()); // pending
    assert_eq!(summed(&history), TRACK_STATS_BATCH as i64);
    drop(history);

    // Interrupted: the next open resumes at the cursor.
    let history = PlaybackHistory::open(&path).unwrap();
    assert_eq!(summed(&history), 2 * TRACK_STATS_BATCH as i64);
    // Deleting the newest play while its batch has not run must not leave its date behind.
    assert!(history.remove_entry("z-pending").unwrap());
    let before = exact(&history);
    while !history.backfill_stats_step(TRACK_STATS_BATCH).unwrap() {}
    assert!(track_stats_complete(&history.lock_connection().unwrap()).unwrap());
    assert_eq!(summed(&history), history.count().unwrap() as i64);
    assert_eq!(exact(&history), before);
    assert_eq!(
        stats(&history),
        [("catalog:d".into(), total as i64 - 1, "20".into())]
    );
}

#[test]
fn two_backfill_handles_never_count_a_batch_twice() {
    let tracks = library();
    let (dir, _store, history) = profile(&tracks);
    let total = 2 * TRACK_STATS_BATCH + 10;
    legacy_history(&history, &tracks[0], total);
    let path = dir.path().join("history.sqlite");
    let first = PlaybackHistory::open(&path).unwrap();
    let second = PlaybackHistory::open(&path).unwrap();
    second
        .lock_connection()
        .unwrap()
        .busy_timeout(std::time::Duration::ZERO)
        .unwrap();
    // Opening each handle summarized a batch; the second worker runs while the first
    // holds its cursor and finds the database locked.
    BACKFILL_CURSOR_READ.set(Some(Box::new(move || {
        assert!(second.backfill_stats_step(TRACK_STATS_BATCH).is_err());
    })));
    while !first.backfill_stats_step(TRACK_STATS_BATCH).unwrap() {}
    assert_eq!(
        stats(&first),
        [("catalog:d".into(), total as i64, "02".into())]
    );
}

#[test]
fn a_summary_emptied_by_a_backup_copy_is_built_again() {
    let tracks = library();
    let (dir, _store, history) = profile(&tracks);
    play(&history, "1", &tracks[0], 3);
    history
        .lock_connection()
        .unwrap()
        .execute_batch("DELETE FROM playback_track_stats; DELETE FROM playback_track_stats_state")
        .unwrap();
    drop(history);
    let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
    assert_eq!(stats(&history), [("catalog:d".into(), 1, "03".into())]);
}

/// `cargo test -p burrata-engine --lib listening_sort_speed -- --ignored --nocapture`
#[test]
#[ignore = "timing on synthetic data"]
fn listening_sort_speed() {
    const TRACKS: usize = 10_000;
    const PLAYS: usize = 50_000;
    let tracks: Vec<Track> = (0..TRACKS)
        .map(|n| {
            song(
                &format!("t{n}"),
                &format!("Song {:05}", (n * 7919) % TRACKS),
                &format!("Album {}", n / 10),
                "2026-03-04",
            )
        })
        .collect();
    let (_dir, store, history) = profile(&[]);
    for chunk in tracks.chunks(500) {
        store.save_library_tracks(chunk).unwrap();
    }
    let started = std::time::Instant::now();
    {
        let connection = history.lock_connection().unwrap();
        connection.execute_batch("BEGIN").unwrap();
        for n in 0..PLAYS {
            // Nearly every song has some plays: the worst case for the summary.
            let track = &tracks[(n * 7907 + n / 7) % TRACKS];
            connection
                .prepare_cached("INSERT INTO playback_history VALUES(?1,?2,'catalog',?3,NULL)")
                .unwrap()
                .execute(params![
                    format!("s{n}"),
                    format!(
                        "2026-01-{:02}T{:02}:{:02}:00+00:00",
                        1 + n % 28,
                        n % 24,
                        n % 60
                    ),
                    serde_json::to_string(track).unwrap()
                ])
                .unwrap();
        }
        connection.execute_batch("COMMIT").unwrap();
    }
    println!(
        "insert {PLAYS} plays with triggers: {:?}",
        started.elapsed()
    );
    let started = std::time::Instant::now();
    history
        .lock_connection()
        .unwrap()
        .execute_batch("DROP TRIGGER playback_track_stats_insert")
        .unwrap();
    install_track_stats(&history.lock_connection().unwrap()).unwrap();
    println!("open, first batch: {:?}", started.elapsed());
    while !history.backfill_stats_step(TRACK_STATS_BATCH).unwrap() {}
    println!("whole backfill: {:?}", started.elapsed());

    let time = |label: &str, run: &mut dyn FnMut()| {
        run(); // warm caches and one-time work
        let mut samples: Vec<_> = (0..5)
            .map(|_| {
                let started = std::time::Instant::now();
                run();
                started.elapsed()
            })
            .collect();
        samples.sort();
        println!("{label}: median {:?}", samples[2]);
    };
    time("read summary", &mut || {
        history.play_stats().unwrap();
    });
    for sort in ["sourceOrder", "title", "lastPlayed", "myPlays"] {
        for offset in [0, 9_900] {
            time(&format!("tracks {sort} offset {offset}"), &mut || {
                store
                    .list_tracks_page(
                        "library",
                        None,
                        100,
                        offset,
                        None,
                        Some(sort),
                        Some("desc"),
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap();
            });
        }
    }
    for kind in ["album", "artist"] {
        for sort in ["name", "dateAdded", "lastPlayed", "myPlays"] {
            time(&format!("{kind}s by {sort}"), &mut || {
                store
                    .list_library_entities_filtered(
                        kind,
                        None,
                        "",
                        None,
                        None,
                        sort,
                        true,
                        200,
                        0,
                        Default::default(),
                    )
                    .unwrap();
            });
        }
    }
    time("playlists last played", &mut || {
        store.collection_last_played().unwrap();
    });
    let started = std::time::Instant::now();
    history.clear().unwrap();
    println!("clear {PLAYS} plays: {:?}", started.elapsed());
}
