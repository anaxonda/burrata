use super::*;
use crate::playback::OWNER_STATION;
use crate::playback_history::PlaybackHistory;
use burrata_store::storage::{GuestSearchScope, Store, GUEST_CALLER};
use std::sync::Arc;
use std::time::Duration;

const ID: &str = "rb:960e57c5-0601-11e8-ae97-52543be04c81";

fn station(id: &str, url: &str) -> RadioStation {
    RadioStation {
        id: id.into(),
        name: "Harbour Jazz".into(),
        stream_url: url.into(),
        source_url: url.into(),
        provider: Some("radio_browser".into()),
        country: Some("PT".into()),
        tags: None,
        homepage_url: None,
        favicon_url: None,
        bitrate_kbps: Some(128),
        codec: Some("MP3".into()),
        language: None,
        is_custom: false,
    }
}

fn public() -> RadioStation {
    station(ID, "https://stream.example.com/live")
}

fn play(id: &str) -> Value {
    json!({"action":"play_directory_radio","stationId":id})
}

#[test]
fn only_a_recent_public_result_of_the_same_owner_can_be_tuned() {
    let now = Instant::now();
    let mut results = Results::default();
    results.remember("desktop", [public()].iter(), now);
    let found = results.station("desktop", &play(ID), now).unwrap();
    assert_eq!(found.stream_url, "https://stream.example.com/live");
    assert!(found.source_url.is_empty() && found.country.is_none());
    assert!(results.station("device:other", &play(ID), now).is_err());
    assert!(results.station("desktop", &play(ID), now + TTL).is_err());
    // A client names the station and nothing else.
    let mut command = play(ID);
    command["streamUrl"] = "https://elsewhere.example.com/".into();
    assert!(results.station("desktop", &command, now).is_err());
    assert!(results
        .station("desktop", &json!({"action":"play","stationId":ID}), now)
        .is_err());
}

#[test]
fn private_custom_and_unidentified_rows_are_never_remembered() {
    let now = Instant::now();
    for url in [
        "http://127.0.0.1/live",
        "http://10.0.0.4/live",
        "http://router.lan/live",
        "file:///etc/passwd",
        "https://user:secret@stream.example.com/live",
    ] {
        let mut results = Results::default();
        results.remember("desktop", [station(ID, url)].iter(), now);
        assert!(results.station("desktop", &play(ID), now).is_err(), "{url}");
    }
    let mut custom = public();
    custom.is_custom = true;
    let mut results = Results::default();
    results.remember("desktop", [custom].iter(), now);
    assert!(results.station("desktop", &play(ID), now).is_err());
    // A later unsafe answer for the same station drops the earlier address.
    results.remember("desktop", [public()].iter(), now);
    results.remember("desktop", [station(ID, "http://127.0.0.1/")].iter(), now);
    assert!(results.station("desktop", &play(ID), now).is_err());
}

#[test]
fn each_owner_has_a_share_of_the_remembered_results() {
    let now = Instant::now();
    let rows: Vec<_> = (0..MAX_OWNER_RESULTS + 8)
        .map(|i| {
            station(
                &format!("rb:960e57c5-0601-11e8-ae97-{i:012x}"),
                "https://stream.example.com/live",
            )
        })
        .collect();
    let mut results = Results::default();
    results.remember("desktop", [public()].iter(), now);
    results.remember("device:phone", rows.iter(), now);
    assert_eq!(results.0.len(), MAX_OWNER_RESULTS + 1);
    assert!(results.station("desktop", &play(ID), now).is_ok());
    assert!(results
        .station("device:phone", &play(&rows[0].id), now)
        .is_err());
    assert!(results
        .station("device:phone", &play(&rows[MAX_OWNER_RESULTS].id), now)
        .is_ok());
    for i in 0..8 {
        results.remember(&format!("device:{i}"), rows.iter(), now);
    }
    assert!(results.0.len() <= MAX_RESULTS);
    assert!(results.station("desktop", &play(ID), now).is_ok());
}

/// A paused temporary station between two ordinary rows.
fn tuned_state() -> State {
    let song = |id: &str| Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        title: id.into(),
        ..Default::default()
    };
    let mut state = State::default();
    state.queue = vec![song("a"), display_track(&public()), song("b")];
    state.entries = vec!["one".into(), "station".into(), "three".into()];
    state.index = 1;
    state.status = "paused".into();
    state.directory_tune = Some(("station".into(), public(), Instant::now() + TUNE_LIFE));
    state
}

#[test]
fn the_address_belongs_to_the_tuned_occurrence_and_is_never_saved() {
    let mut state = tuned_state();
    let track = state.queue[1].clone();
    assert!(!serde_json::to_string(&track)
        .unwrap()
        .contains("example.com"));
    assert_eq!(
        state.directory_source(&track, false).unwrap().source.input,
        "https://stream.example.com/live"
    );
    assert_eq!(state.checkpoint_session()["index"], 0);
    state.entries[1] = "another-occurrence".into();
    assert!(state.directory_source(&track, false).is_err());
}

#[test]
fn actions_that_would_start_the_station_are_recognised() {
    let mut state = tuned_state();
    for action in ["resume", "seek"] {
        assert!(state.starts_temporary(action, &json!({})), "{action}");
    }
    assert!(state.starts_temporary("select", &json!({"index":1})));
    assert!(!state.starts_temporary("select", &json!({"index":2})));
    assert!(!state.starts_temporary("next", &json!({})));
    state.index = 0;
    assert!(state.starts_temporary("next", &json!({})));
    assert!(state.starts_temporary("remove", &json!({"index":0})));
    assert!(state.starts_temporary("remove_many", &json!({"indices":[0]})));
    assert!(!state.starts_temporary("remove_many", &json!({"indices":[0,1]})));
    assert!(!state.starts_temporary("resume", &json!({})));
    state.index = 2;
    assert!(state.starts_temporary("previous", &json!({})));
    for action in ["pause", "stop", "volume"] {
        state.index = 1;
        assert!(!state.starts_temporary(action, &json!({})), "{action}");
    }
}

struct TestHost;
impl crate::host::EngineHost for TestHost {
    fn native_audio_transport(&self) -> Option<Arc<dyn crate::host::NativeAudioTransport>> {
        None
    }
    fn cache_artwork(
        &self,
        _: String,
    ) -> futures_util::future::BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("No test artwork".into()) })
    }
}

fn service(data: &std::path::Path) -> (Arc<Store>, Arc<PlaybackService>) {
    let store = Arc::new(crate::storage_open::open_store(&data.join("library.sqlite")).unwrap());
    let history = Arc::new(
        PlaybackHistory::open_with_barrier(
            &data.join("history.sqlite"),
            store.library_write_barrier(),
        )
        .unwrap(),
    );
    let connections = Arc::new(
        burrata_providers::connections::ConnectionManager::with_keyring(
            store.clone(),
            burrata_providers::connections::MemoryCredentialStore::new(),
        ),
    );
    let acquisition = Arc::new(
        burrata_providers::acquisition::AcquisitionManager::new_for_playback_test(
            store.clone(),
            connections,
        ),
    );
    let player = PlaybackService::new(
        Arc::new(TestHost),
        crate::RecordingEventSink::new(),
        store.clone(),
        acquisition,
        history,
    )
    .unwrap();
    // A new profile waits for the browser's old session before it takes commands.
    player
        .inner
        .migration_pending
        .store(false, std::sync::atomic::Ordering::Release);
    (store, player)
}

#[tokio::test]
async fn a_guest_cannot_start_resume_skip_to_or_queue_the_station() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = tuned_state();
    let track = display_track(&public());
    GUEST_CALLER
        .scope(GuestSearchScope::default(), async {
            // A guest's own search never grants an address either.
            player.remember_directory_radio("desktop", [public()].iter());
            assert!(player
                .execute_directory_radio("desktop".into(), play(ID))
                .await
                .is_err());
            for (index, command) in [
                (1, json!({"action":"resume"})),
                (1, json!({"action":"seek","position":0})),
                (0, json!({"action":"next"})),
                (2, json!({"action":"previous"})),
                (0, json!({"action":"select","index":1})),
                (0, json!({"action":"remove","index":0})),
            ] {
                player.inner.state.lock().unwrap().index = index;
                let error = player.execute(command.clone()).await.unwrap_err();
                assert_eq!(error, "Only the owner can play this station.", "{command}");
            }
            for command in [
                json!({"action":"play","tracks":[track.clone()],"index":0}),
                json!({"action":"queue","mode":"next","tracks":[track.clone()]}),
            ] {
                assert!(player.execute(command).await.is_err());
            }
        })
        .await;
    let state = player.inner.state.lock().unwrap();
    assert_eq!(state.status, "paused");
    assert_eq!(state.queue.len(), 3);
}

#[tokio::test]
async fn the_server_refuses_to_keep_a_temporary_station() {
    let data = tempfile::tempdir().unwrap();
    let (store, _) = service(data.path());
    let track = display_track(&public());
    assert!(store.set_favorite(&track, true).is_err());
    assert!(store.save_track(&track).is_err());
    assert!(store.cache_track(&track).is_err());
    let list = store.create_collection("Evening").unwrap();
    assert!(store
        .add_to_collection(&list.id, std::slice::from_ref(&track))
        .is_err());
    assert!(store.get_track(&track.id).unwrap().is_none());
}

// A saved or restored copy may have lost the mark: the listing itself is checked.
#[tokio::test]
async fn an_unsaved_directory_listing_is_refused_without_the_mark_too() {
    let data = tempfile::tempdir().unwrap();
    let (store, _) = service(data.path());
    let mut track = display_track(&public());
    track.provenance = json!({"sourceKind":"radio"});
    let list = store.create_collection("Evening").unwrap();
    // Every public way into the Library ends in the same check: saving one or many, liking,
    // shortlisting, editing, and the playlist and collection writers. Albums, charts, playlist
    // replacement and downloads reach the same function (`promote_track`).
    let keep = || {
        [
            store.save_track(&track).map(|_| ()),
            store
                .save_library_tracks(std::slice::from_ref(&track))
                .map(|_| ()),
            store.update_track(&track).map(|_| ()),
            store.append_playlist_entries(&list.id, std::slice::from_ref(&track)),
            store.replace_playlist_entries(&list.id, std::slice::from_ref(&track)),
            store.set_favorite(&track, true),
            store.set_disposition(&track, Some("shortlist")),
            store.replace_favorites(std::slice::from_ref(&track), &[]),
            store.add_to_collection(&list.id, std::slice::from_ref(&track)),
        ]
    };
    // Looking at it may cache the listing; that does not make it one of the owner's.
    store.cache_track(&track).unwrap();
    for result in keep() {
        assert_eq!(result.unwrap_err(), "Save the station first.");
    }
    assert!(
        store.list_tracks("library", None).unwrap().is_empty(),
        "nothing was kept"
    );
    burrata_providers::radio::add_radio_station(public(), &store).unwrap();
    for result in keep() {
        result.unwrap();
    }
}

#[tokio::test]
async fn a_device_without_owner_rights_cannot_resume_it() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = tuned_state();
    let error = burrata_store::storage::NOT_OWNER
        .scope((), player.execute(json!({"action":"resume"})))
        .await
        .unwrap_err();
    assert_eq!(error, "Only the owner can play this station.");
    assert_eq!(player.inner.state.lock().unwrap().status, "paused");
}

#[tokio::test]
async fn a_party_neither_sees_nor_touches_it() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = tuned_state();
    let id = display_track(&public()).id;
    assert!(!player.queue_contains_track(&id));
    assert!(player.queue_entries_of(&id).is_empty());
    assert!(player.paused_party_queue("station").is_none());
    let entries: Vec<_> = player.party_queue_identity();
    assert_eq!(
        entries.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
        ["one", "three"]
    );
    {
        let mut state = player.inner.state.lock().unwrap();
        state.status = "playing".into();
        state.output_ready = true;
    }
    assert!(player.party_playing(None).is_none(), "no party history row");
    for command in [
        json!({"action":"pause"}),
        json!({"action":"next"}),
        json!({"action":"stop"}),
        json!({"action":"remove_many","indices":[1]}),
    ] {
        let mut command = command;
        command["skipTemporary"] = true.into();
        // The reason matters: any other refusal would leave the station untested.
        assert_eq!(
            player.execute(command.clone()).await.err().as_deref(),
            Some("Only the owner can play this station."),
            "{command}"
        );
    }
    let state = player.inner.state.lock().unwrap();
    assert_eq!((state.status.as_str(), state.queue.len()), ("playing", 3));
}

#[tokio::test]
async fn undo_and_snapshots_leave_it_out() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = tuned_state();
    let snapshot = player.snapshot_queue().unwrap();
    assert_eq!(snapshot["queueTotal"], 2);
    assert_eq!(snapshot["position"], 0.);
    assert_eq!(snapshot["currentIndex"], 1);
    {
        let mut state = player.inner.state.lock().unwrap();
        state.queue.retain(super::temporary);
        state.entries = vec!["station".into()];
        state.index = 0;
    }
    assert_eq!(
        player.snapshot_queue().unwrap_err(),
        "A temporary station is not saved in snapshots."
    );
}

#[test]
fn removal_keeps_the_next_row_or_else_the_one_before() {
    let gone = |rows: &'static [usize]| move |i: usize| rows.contains(&i);
    assert_eq!(surviving_selection(3, 0, &gone(&[0])), Some(1));
    assert_eq!(surviving_selection(3, 1, &gone(&[1])), Some(2));
    assert_eq!(surviving_selection(3, 2, &gone(&[2])), Some(1));
    assert_eq!(surviving_selection(3, 1, &gone(&[0])), Some(1));
    assert_eq!(surviving_selection(3, 1, &gone(&[1, 2])), Some(0));
    assert_eq!(surviving_selection(1, 0, &gone(&[0])), None);
}

/// Removing the current row starts whatever takes over: nobody but the owner may make that the
/// station, wherever in the queue the two rows are.
#[tokio::test]
async fn removing_the_current_row_never_hands_the_station_to_someone_else() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let station = display_track(&public());
    // (where the station is, which song is current and removed, does the station take over)
    for (at, current, takes_over) in [
        (0, 1, false), // a later song takes over
        (1, 0, true),
        (2, 1, true),
        (1, 2, true), // the last row: the one before takes over
        (0, 2, false),
    ] {
        for (caller, action) in [
            ("control", "remove"),
            ("guest", "remove"),
            ("party", "remove"),
            ("control", "remove_many"),
        ] {
            let mut state = tuned_state();
            // Without a grant a start fails before it reaches any address.
            state.directory_tune = None;
            state.queue.remove(1);
            state.queue.insert(at, station.clone());
            state.entries = (0..3).map(|i| format!("row{i}")).collect();
            state.index = current;
            state.status = "idle".into();
            *player.inner.state.lock().unwrap() = state;
            let mut command = if action == "remove" {
                json!({"action":action,"index":current})
            } else {
                json!({"action":action,"indices":[current],"expectedEntryId":format!("row{current}")})
            };
            if caller == "party" {
                command["skipTemporary"] = true.into();
            }
            let run = player.execute(command);
            let result = match caller {
                "control" => burrata_store::storage::NOT_OWNER.scope((), run).await,
                "guest" => GUEST_CALLER.scope(GuestSearchScope::default(), run).await,
                _ => run.await,
            };
            let state = player.inner.state.lock().unwrap();
            let case = format!("{caller} {action}: station {at}, current {current}");
            if takes_over {
                assert_eq!(result.err().as_deref(), Some(OWNER_STATION), "{case}");
                assert_eq!((state.queue.len(), state.index), (3, current), "{case}");
                assert_eq!(state.status, "idle", "nothing started: {case}");
            } else {
                assert!(result.is_ok(), "{case}: {result:?}");
                assert_eq!(state.queue.len(), 2, "{case}");
                assert!(!temporary(&state.queue[state.index]), "{case}");
            }
        }
    }
}

/// The queue can advance by itself after the command was allowed.
#[tokio::test]
async fn a_late_skip_does_not_move_someone_else_onto_the_station() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let mut state = tuned_state();
    state.directory_tune = None;
    state.index = 0;
    *player.inner.state.lock().unwrap() = state;
    burrata_store::storage::NOT_OWNER
        .scope((), async { player.advance(1, false) })
        .await;
    let state = player.inner.state.lock().unwrap();
    assert_eq!((state.index, state.status.as_str()), (0, "idle"));
}

/// Replacing the queue around the playing row must not swap in a client's copy of the station
/// that has lost its mark, and with it the protection.
#[tokio::test]
async fn an_unmarked_copy_never_replaces_the_station_row() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let mut state = tuned_state();
    state.output_ready = true;
    *player.inner.state.lock().unwrap() = state;
    let mut copy = display_track(&public());
    copy.provenance = Value::Null;
    assert!(player
        .execute(json!({"action":"queue","mode":"replace","preserveCurrent":true,"tracks":[copy]}))
        .await
        .is_err());
    {
        let state = player.inner.state.lock().unwrap();
        assert_eq!(state.entries, ["one", "station", "three"]);
        assert_eq!(state.queue[1], display_track(&public()));
    }
    let error = burrata_store::storage::NOT_OWNER
        .scope((), player.execute(json!({"action":"resume"})))
        .await
        .unwrap_err();
    assert_eq!(error, OWNER_STATION);
}

/// Searching is good for half an hour; a tune in hand lasts until the owner has clearly left it.
#[tokio::test]
async fn a_tune_left_for_half_a_day_has_to_be_searched_again() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let track = display_track(&public());
    let expiring = |left: Duration| {
        let mut state = tuned_state();
        state.directory_tune = Some(("station".into(), public(), Instant::now() + left));
        state
    };
    // Well past the search result's half hour, as after lunch.
    let later = expiring(TUNE_LIFE - Duration::from_secs(3 * 60 * 60));
    assert!(later.directory_source(&track, false).is_ok());
    let over = expiring(Duration::ZERO);
    assert_eq!(
        over.directory_source(&track, false).err().unwrap(),
        SEARCH_AGAIN
    );
    // Playback that never stopped recovers by itself.
    assert!(over.directory_source(&track, true).is_ok());
    // An output still open does not get round it.
    for (index, command) in [
        (1, json!({"action":"resume"})),
        (1, json!({"action":"select","index":1})),
        (0, json!({"action":"next"})),
        (2, json!({"action":"previous"})),
    ] {
        let mut state = expiring(Duration::ZERO);
        state.index = index;
        state.output_ready = true;
        *player.inner.state.lock().unwrap() = state;
        let error = player.execute(command.clone()).await.err();
        assert_eq!(error.as_deref(), Some(SEARCH_AGAIN), "{command}");
        assert_eq!(player.inner.state.lock().unwrap().index, index);
    }
}

fn songs(n: usize) -> Vec<Track> {
    (0..n)
        .map(|i| Track {
            id: format!("local:{i}"),
            provider: "local".into(),
            provider_id: i.to_string(),
            title: i.to_string(),
            ..Default::default()
        })
        .collect()
}

#[test]
fn nothing_moves_onto_a_station_by_itself() {
    let mut state = State::default();
    state.queue = songs(3);
    state.queue.insert(1, display_track(&public()));
    let mut next = |current: usize, repeat: &str, ended: bool| {
        state.index = current;
        state.repeat = repeat.into();
        next_on_its_own(&state, current, ended)
    };
    // A song ending, a failure or the paused successor passes the station.
    assert_eq!(next(0, "off", true), Some(2));
    assert_eq!(next(0, "all", false), Some(2));
    // Repeat-one stays on the current row, which is not a move.
    assert_eq!(next(1, "one", true), Some(1));
    assert_eq!(next(0, "one", true), Some(0));
    // At the end of the queue, and around it with repeat-all.
    state.queue.swap(1, 3);
    state.index = 2;
    state.repeat = "off".into();
    assert_eq!(next_on_its_own(&state, 2, true), None);
    state.repeat = "all".into();
    assert_eq!(next_on_its_own(&state, 2, true), Some(0));
    state.queue = vec![display_track(&public())];
    state.index = 0;
    assert_eq!(next_on_its_own(&state, 0, true), Some(0));
}

/// The station sits between two songs and the first one ends.
fn before_the_station() -> State {
    let mut state = tuned_state();
    state.index = 0;
    state.status = "playing".into();
    state
}

#[tokio::test]
async fn a_song_that_ends_passes_the_station_by() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = before_the_station();
    // No caller mark, as in the engine's own output task.
    player.advance(1, true);
    assert_eq!(player.inner.state.lock().unwrap().index, 2);
}

#[tokio::test]
async fn pause_after_this_song_does_not_select_the_station() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = before_the_station();
    let mut state = player.inner.state.lock().unwrap();
    for repeat in ["off", "one"] {
        state.repeat = repeat.into();
        state.pause_after_entry_id = Some("one".into());
        assert_eq!(super::super::take_pause_successor(&mut state), Some(2));
    }
}

#[test]
fn a_failed_song_is_not_followed_by_the_station() {
    let mut state = before_the_station();
    assert_eq!(
        super::super::failed_track_successor(&mut state),
        Ok(Some(2))
    );
    assert!(!state.failed_occurrence_ids.contains("station"));
}

fn unmarked() -> Track {
    let mut copy = display_track(&public());
    copy.provenance = Value::Null;
    copy
}

#[tokio::test]
async fn an_unmarked_station_row_is_refused_dropped_and_never_saved() {
    let data = tempfile::tempdir().unwrap();
    let (store, player) = service(data.path());
    for command in [
        json!({"action":"play","tracks":[unmarked()],"index":0}),
        json!({"action":"queue","mode":"replace","tracks":[unmarked()]}),
        json!({"action":"queue","mode":"append","tracks":[unmarked()]}),
    ] {
        assert!(player.execute(command).await.is_err());
    }
    assert!(player.inner.state.lock().unwrap().queue.is_empty());
    // Restart and engine switch: an old file holds the row.
    let mut saved =
        json!({"tracks":[unmarked()],"position":3.0,"volume":1.0,"repeat":"off","shuffle":false});
    let mut restored = State::default();
    super::super::restore_view_state(&mut restored, &saved, &store).unwrap();
    assert!(restored.queue.is_empty());
    // A row that got in some other way is left out of what is written.
    {
        let mut state = player.inner.state.lock().unwrap();
        state.queue = vec![songs(1).remove(0), unmarked()];
        state.entries = vec!["one".into(), "two".into()];
    }
    assert_eq!(player.snapshot_queue().unwrap()["queueTotal"], 1);
    saved = player.checkpoint_for_backup().unwrap().queue.unwrap();
    assert_eq!(saved["tracks"].as_array().unwrap().len(), 1);
    // Saved, it is an ordinary station of the owner's.
    burrata_providers::radio::add_radio_station(public(), &store).unwrap();
    assert!(!unmarked_station(&store, &unmarked()));
}

#[tokio::test]
async fn removing_the_current_row_forgets_the_reconnect_count() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let mut state = tuned_state();
    state.recovery = 2;
    *player.inner.state.lock().unwrap() = state;
    player
        .execute(json!({"action":"remove","index":1}))
        .await
        .unwrap();
    assert_eq!(player.inner.state.lock().unwrap().recovery, 0);
}

#[derive(Clone, Copy, Debug)]
enum Layout {
    /// [a, station, b] with `a` current.
    StationAfter,
    /// [a, station, b] with `b` current.
    StationBefore,
}

/// A queue whose current song has the station beside it, in the given playback state.
fn beside_the_station(layout: Layout, status: &str) -> State {
    let mut state = tuned_state();
    state.index = match layout {
        Layout::StationAfter => 0,
        Layout::StationBefore => 2,
    };
    state.status = status.into();
    state.output_ready = status == "playing";
    // The owner had listened to the station earlier; that is not a wish to hear it now.
    state.play_intent = None;
    state
}

/// What the owner's own command does: the entry left selected, and whether the station opens.
fn cases(layout: Layout, status: &str) -> Vec<(Value, &'static str, bool)> {
    let (current, at, toward) = match layout {
        Layout::StationAfter => ("one", 0, "next"),
        Layout::StationBefore => ("three", 2, "previous"),
    };
    let other = match layout {
        Layout::StationAfter => (2, "three"),
        Layout::StationBefore => (0, "one"),
    };
    let mut add = serde_json::to_value(&songs(4)[3]).unwrap();
    add["id"] = "local:added".into();
    let mut cases = vec![
        (json!({"action":toward}), "station", true),
        (json!({"action":"select","index":1}), "station", true),
        (json!({"action":"select","index":other.0}), other.1, false),
        (json!({"action":"resume"}), current, false),
        (json!({"action":"pause"}), current, false),
        (json!({"action":"stop"}), current, false),
        (json!({"action":"remove","index":at}), "station", false),
        (
            json!({"action":"remove_many","indices":[other.0]}),
            current,
            false,
        ),
        (json!({"action":"remove","index":other.0}), current, false),
        (json!({"action":"reorder","from":at,"to":1}), current, false),
        (json!({"action":"shuffle","enabled":true}), current, false),
        (json!({"action":"repeat","mode":"all"}), current, false),
        (
            json!({"action":"queue","mode":"append","tracks":[add]}),
            current,
            false,
        ),
    ];
    // This way the current row goes only while idle, and by naming it.
    if status == "idle" {
        cases.push((
            json!({"action":"remove_many","indices":[at],"expectedEntryId":current}),
            "station",
            false,
        ));
    }
    cases
}

/// Every queue command, in every playback state, with the station before or after the current
/// song, by the owner and by someone else.
#[tokio::test]
async fn the_station_is_opened_only_when_its_owner_asks_for_it() {
    for layout in [Layout::StationAfter, Layout::StationBefore] {
        for status in ["idle", "paused", "playing"] {
            for (command, selected, opens) in cases(layout, status) {
                for owner in [true, false] {
                    let data = tempfile::tempdir().unwrap();
                    let (_, player) = service(data.path());
                    *player.inner.state.lock().unwrap() = beside_the_station(layout, status);
                    let before = player.inner.state.lock().unwrap().entries.clone();
                    let current = before[player.inner.state.lock().unwrap().index].clone();
                    let run = player.execute(command.clone());
                    let result = if owner {
                        run.await
                    } else {
                        burrata_store::storage::NOT_OWNER.scope((), run).await
                    };
                    let what = format!("{layout:?} {status} owner={owner} {command}");
                    if owner && opens {
                        for _ in 0..200 {
                            if !player.inner.state.lock().unwrap().sources.is_empty() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        assert_eq!(
                            player.inner.state.lock().unwrap().sources,
                            [public().stream_url],
                            "{what}"
                        );
                    }
                    let state = player.inner.state.lock().unwrap();
                    let now = state.entries.get(state.index).cloned().unwrap_or_default();
                    let station_opened = state.opened.iter().any(|entry| entry == "station");
                    if owner {
                        assert!(result.is_ok(), "{what}: {result:?}");
                        assert_eq!(now, selected, "{what}");
                        assert_eq!(station_opened, opens, "{what}");
                    } else {
                        assert!(!station_opened, "{what}");
                        if selected == "station" {
                            assert_eq!(result.unwrap_err(), OWNER_STATION, "{what}");
                            assert_eq!(now, current, "{what}");
                            assert_eq!(state.entries, before, "{what}");
                        } else {
                            assert_eq!(now, selected, "{what}");
                        }
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn undoing_an_addition_never_plays_or_hands_over_the_station() {
    for status in ["idle", "paused"] {
        for owner in [true, false] {
            let data = tempfile::tempdir().unwrap();
            let (_, player) = service(data.path());
            let mut state = tuned_state();
            state.queue.truncate(2);
            state.entries.truncate(2);
            state.index = 0;
            *player.inner.state.lock().unwrap() = state;
            let added = player
                .execute(json!({"action":"queue","mode":"append","origin":"userQueued","tracks":songs(2)}))
                .await
                .unwrap();
            let token = added["queueUndo"]["token"].as_str().unwrap().to_owned();
            let before = {
                let mut state = player.inner.state.lock().unwrap();
                state.index = 2;
                state.status = status.into();
                state.entries.clone()
            };
            let run = player.execute(json!({"action":"restore_queue","token":token}));
            let result = if owner {
                run.await
            } else {
                burrata_store::storage::NOT_OWNER.scope((), run).await
            };
            let state = player.inner.state.lock().unwrap();
            assert!(state.opened.is_empty(), "{status} {owner}");
            if status == "paused" {
                // Added songs go right after the current one, so the paused row is the second of
                // them. Undo keeps it; only the other one goes.
                result.unwrap();
                assert_eq!(
                    state.entries,
                    [before[0].clone(), before[2].clone(), before[3].clone()],
                    "{owner}"
                );
                assert_eq!(state.index, 1);
            } else if owner {
                result.unwrap();
                assert_eq!(state.entries, ["one", "station"]);
            } else {
                assert_eq!(result.unwrap_err(), OWNER_STATION);
                assert_eq!((state.entries.clone(), state.index), (before, 2));
                assert!(state.queue_addition_undo.is_some(), "the token is kept");
            }
        }
    }
}

/// `[song, station]` with the song current, as after the owner's tune and a step back.
fn song_then_station() -> State {
    let mut state = tuned_state();
    state.queue.truncate(2);
    state.entries.truncate(2);
    state.index = 0;
    state
}

#[tokio::test]
async fn a_rejected_command_neither_grants_nor_revokes() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    *player.inner.state.lock().unwrap() = song_then_station();
    let stale = |index: usize| json!({"action":"select","index":index,"expectedQueueRevision":99,"expectedEntryId":"gone"});
    assert!(player.execute(stale(1)).await.is_err());
    assert_eq!(player.inner.state.lock().unwrap().play_intent, None);
    player
        .execute(json!({"action":"remove","index":0}))
        .await
        .unwrap();
    assert!(player.inner.state.lock().unwrap().opened.is_empty());
    // A sounding station keeps its permission to reconnect.
    let mut state = tuned_state();
    state.play_intent = Some("station".into());
    *player.inner.state.lock().unwrap() = state;
    assert!(player.execute(stale(0)).await.is_err());
    assert_eq!(
        player.inner.state.lock().unwrap().play_intent.as_deref(),
        Some("station")
    );
}

/// A saved station's row has no mark. Once it is no longer saved it is protected like any other.
#[tokio::test]
async fn a_station_removed_from_the_saved_ones_cannot_be_resumed_by_others() {
    let data = tempfile::tempdir().unwrap();
    let (store, player) = service(data.path());
    burrata_providers::radio::add_radio_station(public(), &store).unwrap();
    let mut state = tuned_state();
    state.queue[1] = unmarked();
    state.directory_tune = None;
    state.output_ready = true;
    state.store = Some(store.clone());
    *player.inner.state.lock().unwrap() = state;
    burrata_providers::radio::remove_radio_station(ID.to_string(), &store).unwrap();
    let error = burrata_store::storage::NOT_OWNER
        .scope((), player.execute(json!({"action":"resume"})))
        .await
        .unwrap_err();
    assert_eq!(error, OWNER_STATION);
    assert_eq!(player.inner.state.lock().unwrap().status, "paused");
}

#[tokio::test]
async fn a_sounding_station_reconnects_and_an_unasked_start_stays_silent() {
    let data = tempfile::tempdir().unwrap();
    let (_, player) = service(data.path());
    let mut state = tuned_state();
    state.play_intent = Some("station".into());
    *player.inner.state.lock().unwrap() = state;
    // Reconnect and output restart go straight to the single start.
    player.start(None, 0., true);
    assert_eq!(player.inner.state.lock().unwrap().opened, ["station"]);
    {
        let mut state = player.inner.state.lock().unwrap();
        state.play_intent = None;
        state.opened.clear();
    }
    player.start(None, 0., false);
    let state = player.inner.state.lock().unwrap();
    assert!(state.opened.is_empty());
    assert_eq!((state.index, state.status.as_str()), (1, "paused"));
}

/// A library list is queued by reference and read from the store when a row is started, past the
/// check on submitted tracks. A station in it that is not saved still needs the owner's choice.
#[tokio::test]
async fn a_library_manifest_holding_an_unsaved_station_opens_nothing() {
    let data = tempfile::tempdir().unwrap();
    let (store, player) = service(data.path());
    let station = unmarked();
    store.cache_track(&station).unwrap();
    let rows = vec![burrata_store::storage::TrackPrefixEntry {
        listing_id: station.id.clone(),
        playlist_position: None,
    }];
    let manifest = store.create_playback_view_manifest(&rows).unwrap();
    // The list is accepted; the row is read from the store and then refused at the one start.
    player
        .execute(json!({"action":"play","queueManifestId":manifest,"index":0}))
        .await
        .unwrap();
    let state = player.inner.state.lock().unwrap();
    assert_eq!(state.track().unwrap().id, station.id);
    assert_eq!((state.index, state.status.as_str()), (0, "paused"));
    assert!(state.opened.is_empty() && state.sources.is_empty());
}

/// Moving an old browser session over installs a new state. It knows the saved stations too.
#[tokio::test]
async fn a_migrated_session_still_protects_a_station_that_stops_being_saved() {
    let data = tempfile::tempdir().unwrap();
    let (store, player) = service(data.path());
    burrata_providers::radio::add_radio_station(public(), &store).unwrap();
    player
        .inner
        .migration_pending
        .store(true, std::sync::atomic::Ordering::Release);
    player
        .migrate_native_playback(
            json!({"tracks":[unmarked()],"entryIds":["station"],"currentEntryId":"station","queueRevision":1,"index":0,"position":0.0,"volume":1.0,"repeat":"off","shuffle":false}),
        )
        .await
        .unwrap();
    burrata_providers::radio::remove_radio_station(ID.to_string(), &store).unwrap();
    let error = burrata_store::storage::NOT_OWNER
        .scope((), player.execute(json!({"action":"resume"})))
        .await
        .unwrap_err();
    assert_eq!(error, OWNER_STATION);
}

/// A state made without a store cannot tell, and then treats a directory station as unsaved.
#[test]
fn without_a_store_an_unmarked_directory_station_is_not_trusted() {
    let state = State::default();
    assert!(state.unsaved(&unmarked()));
    assert!(!state.unsaved(&songs(1)[0]));
}

/// Browser to native: a song saved near its end settles onto the saved station after it.
#[tokio::test]
async fn migration_settles_onto_a_saved_station_without_skipping_it() {
    let data = tempfile::tempdir().unwrap();
    let (store, player) = service(data.path());
    burrata_providers::radio::add_radio_station(public(), &store).unwrap();
    let mut song = songs(1).remove(0);
    song.duration_seconds = Some(100.);
    player
        .inner
        .migration_pending
        .store(true, std::sync::atomic::Ordering::Release);
    player
        .migrate_native_playback(json!({
            "tracks":[song, unmarked(), songs(2).remove(1)],
            "entryIds":["one","station","three"],"currentEntryId":"one","queueRevision":1,
            "index":0,"position":99.8,"volume":1.0,"repeat":"off","shuffle":false
        }))
        .await
        .unwrap();
    let state = player.inner.state.lock().unwrap();
    assert_eq!((state.index, state.position), (1, 0.));
    assert!(state.opened.is_empty());
}
