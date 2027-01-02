//! Reading the saved queue without ever losing it: what cannot be read is kept under a
//! second key before anything is saved over it, and while the database cannot be read
//! nothing is saved at all.
use super::*;

/// Enough for a full queue many times over.
const KEPT_LIMIT: u64 = 64 * 1024 * 1024;
const KEPT_KEY: &str = "nativePlaybackQueue.v1.unreadable";

/// The database was busy or failed, or the original could not be kept.
#[derive(Debug)]
pub(super) struct Unread;

pub(super) fn unread_state(store: &Arc<Store>) -> State {
    eprintln!(
        "burrata: the saved playback queue cannot be read yet; nothing is saved until it can"
    );
    State {
        saved_queue_note: Some(json!({"notReadYet": true})),
        ..State::for_store(store)
    }
}

/// What the saved text amounts to.
enum Saved {
    Nothing,
    Whole(Box<State>),
    /// Without this many entries.
    Partly(Box<State>, usize),
    Unreadable,
}

/// The state to start from. Anything not taken into it has been kept first.
pub(super) fn load(store: &Arc<Store>) -> Result<State, Unread> {
    load_keeping(store, KEPT_LIMIT)
}

fn load_keeping(store: &Arc<Store>, limit: u64) -> Result<State, Unread> {
    let (state, note) = match read(store)? {
        Saved::Nothing => return Ok(State::for_store(store)),
        Saved::Whole(state) => return Ok(*state),
        Saved::Partly(state, left_out) => (
            *state,
            json!({"entriesLeftOut": left_out, "originalKeptUnder": KEPT_KEY}),
        ),
        Saved::Unreadable => (
            State {
                message: "Saved playback state could not be restored".into(),
                ..State::for_store(store)
            },
            json!({"unreadable": true, "originalKeptUnder": KEPT_KEY}),
        ),
    };
    store.keep_saved_playback(limit).map_err(|_| Unread)?;
    eprintln!("burrata: part or all of the saved playback queue could not be read; the original is kept under {KEPT_KEY}");
    Ok(State {
        saved_queue_note: Some(note),
        ..state
    })
}

fn read(store: &Arc<Store>) -> Result<Saved, Unread> {
    let [session, queue] = store.saved_playback_text().map_err(|_| Unread)?;
    let parse = |raw: &Option<Vec<u8>>| -> Result<Value, serde_json::Error> {
        raw.as_deref()
            .map_or(Ok(Value::Null), serde_json::from_slice)
    };
    let Ok(mut saved) = parse(&session) else {
        return Ok(Saved::Unreadable);
    };
    if saved.is_null() {
        // No session: nothing is saved, unless a queue with songs is there all the same.
        return Ok(match parse(&queue) {
            Ok(queue) if queue["tracks"].as_array().is_none_or(Vec::is_empty) => Saved::Nothing,
            _ => Saved::Unreadable,
        });
    }
    if saved.get("tracks").and_then(Value::as_array).is_none() {
        match parse(&queue) {
            Ok(queue) if merge_persisted_queue(&mut saved, &queue).is_ok() => {}
            _ => return Ok(Saved::Unreadable),
        }
    }
    let left_out = drop_unreadable_entries(&mut saved);
    // A view the queue refers to and the database no longer has is lost for good; not
    // being able to ask is not.
    if let Some(manifests) = saved["queueManifestRefs"].as_object() {
        for manifest in manifests.values().filter_map(Value::as_str) {
            if !store
                .has_playback_view_manifest(manifest)
                .map_err(|_| Unread)?
            {
                return Ok(Saved::Unreadable);
            }
        }
    }
    let mut state = State::for_store(store);
    Ok(match restore_view_state(&mut state, &saved, store) {
        Err(_) => Saved::Unreadable,
        Ok(()) if left_out > 0 => Saved::Partly(Box::new(state), left_out),
        Ok(()) => Saved::Whole(Box::new(state)),
    })
}

/// Take out the entries that cannot be read, keeping the order, and the current song and
/// its position. If the current one goes, the next readable one is current, from its start.
/// Returns how many went; none if there is nothing readable to keep.
fn drop_unreadable_entries(saved: &mut Value) -> usize {
    let Some(tracks) = saved["tracks"].as_array() else {
        return 0;
    };
    let ids = saved.get("entryIds").and_then(Value::as_array);
    if ids.is_some_and(|ids| ids.len() != tracks.len()) {
        return 0;
    }
    let mut seen = HashSet::new();
    let keep: Vec<bool> = tracks
        .iter()
        .enumerate()
        .map(|(index, raw)| {
            let entry = ids.map(|ids| ids[index].as_str().unwrap_or_default());
            if entry.is_some_and(|entry| entry.trim().is_empty() || !seen.insert(entry)) {
                return false;
            }
            if entry.is_some_and(|entry| saved["queueManifestRefs"].get(entry).is_some()) {
                return raw["id"].as_str().is_some_and(|id| !id.is_empty());
            }
            let mut track = raw.clone();
            crate::metadata_normalization::repair_legacy_youtube_caption(&mut track);
            serde_json::from_value::<Track>(track).is_ok()
        })
        .collect();
    let left = keep.iter().filter(|keep| **keep).count();
    let dropped = keep.len() - left;
    if dropped == 0 || left == 0 {
        return 0;
    }
    let current = match ids {
        Some(ids) => ids.iter().position(|id| *id == saved["currentEntryId"]),
        None => Some((saved["index"].as_u64().unwrap_or(0) as usize).min(keep.len() - 1)),
    };
    let readable = |values: &[Value]| -> Vec<Value> {
        values
            .iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(value, _)| value.clone())
            .collect()
    };
    let chosen = ids.map(|ids| readable(ids)).unwrap_or_default();
    let tracks = readable(tracks);
    if let Some(current) = current {
        let index = keep[..current]
            .iter()
            .filter(|keep| **keep)
            .count()
            .min(left - 1);
        saved["index"] = json!(index);
        if !keep[current] {
            saved["position"] = json!(0);
            saved["finished"] = json!(false);
        }
        if let Some(id) = chosen.get(index) {
            saved["currentEntryId"] = id.clone();
        }
    }
    saved["tracks"] = Value::Array(tracks);
    let still = |id: &str| chosen.iter().any(|kept| kept == id);
    if let Some(order) = saved
        .get_mut("unshuffledEntryIds")
        .and_then(Value::as_array_mut)
    {
        order.retain(|id| id.as_str().is_some_and(still));
    }
    if let Some(manifests) = saved
        .get_mut("queueManifestRefs")
        .and_then(Value::as_object_mut)
    {
        manifests.retain(|id, _| still(id));
    }
    if saved.get("entryIds").is_some() {
        saved["entryIds"] = Value::Array(chosen);
    }
    dropped
}

impl PlaybackService {
    /// Whether saving is allowed, trying the read again if it has not worked yet.
    pub(super) fn saved_queue_is_read(&self) -> bool {
        if !self.inner.saved_queue_unread.load(Ordering::Acquire) {
            return true;
        }
        let persistence = self
            .inner
            .persistence
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !self.inner.saved_queue_unread.load(Ordering::Acquire) {
            return true;
        }
        let Ok(loaded) = load(&self.inner.store) else {
            return false;
        };
        let taken = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.queue.is_empty() && state.queue_revision == 0 && state.station.is_none() {
                let (revision, generation) = (state.revision, state.generation);
                *state = loaded;
                state.revision = revision + 1;
                state.generation = generation;
                true
            } else {
                // A new queue was made meanwhile: the saved one is kept, not replaced
                // silently.
                if self.inner.store.keep_saved_playback(KEPT_LIMIT).is_err() {
                    return false;
                }
                state.saved_queue_note = Some(json!({"originalKeptUnder": KEPT_KEY}));
                false
            }
        };
        self.inner
            .saved_queue_unread
            .store(false, Ordering::Release);
        drop(persistence);
        if taken {
            self.publish();
        }
        true
    }

    /// The queue appears once the database answers, without waiting for a change to save.
    pub(super) fn retry_saved_queue(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        burrata_core::rt::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let Some(service) = weak.upgrade() else { break };
                if !service.inner.saved_queue_unread.load(Ordering::Acquire) {
                    break;
                }
                service.persist();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUEUE: &str = "nativePlaybackQueue.v1";
    const SESSION: &str = "nativePlaybackSession.v1";

    fn library() -> (tempfile::TempDir, Arc<Store>) {
        let data = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::storage_open::open_store(&data.path().join("library.sqlite")).unwrap());
        (data, store)
    }

    fn sql(data: &tempfile::TempDir) -> rusqlite::Connection {
        rusqlite::Connection::open(data.path().join("library.sqlite")).unwrap()
    }

    fn put(data: &tempfile::TempDir, key: &str, text: &str) {
        sql(data)
            .execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
                [key, text],
            )
            .unwrap();
    }

    fn text(data: &tempfile::TempDir, key: &str) -> Option<String> {
        sql(data)
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .ok()
    }

    fn track(id: &str) -> Value {
        serde_json::to_value(Track {
            id: id.into(),
            duration_seconds: Some(200.),
            ..Default::default()
        })
        .unwrap()
    }

    /// Entries e0, e1, ... for the given tracks.
    fn save(data: &tempfile::TempDir, tracks: Vec<Value>, current: usize) {
        let ids: Vec<String> = (0..tracks.len()).map(|index| format!("e{index}")).collect();
        put(
            data,
            QUEUE,
            &json!({"tracks": tracks, "entryIds": ids, "queueRevision": 7}).to_string(),
        );
        put(
            data,
            SESSION,
            &json!({"index": current, "currentEntryId": ids[current], "queueRevision": 7,
                    "position": 23.5, "volume": 0.3, "repeat": "all", "shuffle": false,
                    "finished": false})
            .to_string(),
        );
    }

    fn songs(state: &State) -> Vec<&str> {
        state.queue.iter().map(|track| track.id.as_str()).collect()
    }

    #[test]
    fn no_saved_queue_is_not_an_unreadable_one() {
        let (data, store) = library();
        let state = load(&store).unwrap();
        assert!(state.queue.is_empty() && state.saved_queue_note.is_none());
        put(&data, SESSION, "null");
        put(&data, QUEUE, "null");
        assert!(load(&store).unwrap().saved_queue_note.is_none());
        assert_eq!(text(&data, KEPT_KEY), None);
    }

    #[test]
    fn an_unreadable_queue_is_kept_unchanged_and_the_newest_copy_wins() {
        let (data, store) = library();
        save(&data, vec![track("a")], 0);
        for broken in ["{\"tracks\": [ cut off", "{\"tracks\":7}"] {
            put(&data, QUEUE, broken);
            let session = text(&data, SESSION).unwrap();
            let state = load(&store).unwrap();
            assert!(state.queue.is_empty());
            assert_eq!(state.saved_queue_note.unwrap()["unreadable"], true);
            store
                .save_playback_checkpoint(Some(&json!({"tracks": []})), Some(&json!({})))
                .unwrap();
            assert_eq!(text(&data, KEPT_KEY).unwrap(), broken);
            assert_eq!(
                text(&data, "nativePlaybackSession.v1.unreadable").unwrap(),
                session
            );
            save(&data, vec![track("a")], 0);
        }
    }

    #[test]
    fn a_bad_entry_costs_only_itself() {
        let bad = json!({"id": "x"});
        // (current, the current song after, the position after)
        for (current, song, position) in [(2, "c", 23.5), (0, "a", 23.5), (1, "c", 0.)] {
            let (data, store) = library();
            save(
                &data,
                vec![track("a"), bad.clone(), track("c"), track("d")],
                current,
            );
            let original = text(&data, QUEUE).unwrap();
            let state = load(&store).unwrap();
            assert_eq!(songs(&state), ["a", "c", "d"]);
            assert_eq!(state.entries, ["e0", "e2", "e3"]);
            assert_eq!(state.queue[state.index].id, song, "{current}");
            assert_eq!(state.position, position, "{current}");
            assert_eq!(state.saved_queue_note.unwrap()["entriesLeftOut"], 1);
            assert_eq!(text(&data, KEPT_KEY).unwrap(), original);
        }
        // The last one was current: the one before it takes its place.
        let (data, store) = library();
        save(&data, vec![track("a"), bad], 1);
        let state = load(&store).unwrap();
        assert_eq!(songs(&state), ["a"]);
        assert_eq!((state.index, state.position), (0, 0.));
    }

    #[test]
    fn a_read_error_or_no_room_for_the_copy_changes_nothing() {
        let (data, store) = library();
        save(&data, vec![track("a")], 0);
        let original = text(&data, QUEUE).unwrap();
        sql(&data)
            .execute_batch("ALTER TABLE settings RENAME TO away")
            .unwrap();
        assert!(load(&store).is_err());
        sql(&data)
            .execute_batch("ALTER TABLE away RENAME TO settings")
            .unwrap();
        assert_eq!(songs(&load(&store).unwrap()), ["a"]);
        assert_eq!(text(&data, QUEUE).unwrap(), original);
        put(&data, QUEUE, "broken");
        assert!(load_keeping(&store, 3).is_err());
        assert_eq!(text(&data, QUEUE).unwrap(), "broken");
        assert_eq!(text(&data, KEPT_KEY), None);
    }

    struct Host;
    impl crate::host::EngineHost for Host {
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

    fn player(data: &tempfile::TempDir, store: &Arc<Store>) -> Arc<PlaybackService> {
        let connections = Arc::new(
            burrata_providers::connections::ConnectionManager::with_keyring(
                store.clone(),
                burrata_providers::connections::MemoryCredentialStore::new(),
            ),
        );
        let history = Arc::new(
            PlaybackHistory::open_with_barrier(
                &data.path().join("history.sqlite"),
                store.library_write_barrier(),
            )
            .unwrap(),
        );
        PlaybackService::new(
            Arc::new(Host),
            crate::RecordingEventSink::new(),
            store.clone(),
            Arc::new(AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections,
            )),
            history,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn the_player_saves_nothing_until_it_has_read_the_saved_queue() {
        for made_a_queue_meanwhile in [false, true] {
            let (data, store) = library();
            store
                .save_playback_checkpoint_and_engine(None, None, Some(&json!("native")))
                .unwrap();
            let player = player(&data, &store);
            save(&data, vec![track("a"), track("b")], 1);
            let original = text(&data, QUEUE).unwrap();
            // As after a failed read at start.
            player
                .inner
                .saved_queue_unread
                .store(true, Ordering::Release);
            if made_a_queue_meanwhile {
                let mut state = player.inner.state.lock().unwrap();
                restore_state(
                    &mut state,
                    &json!({"tracks": [track("new")], "position": 0, "volume": 0.5,
                            "repeat": "off", "shuffle": false}),
                )
                .unwrap();
            }
            sql(&data)
                .execute_batch("ALTER TABLE settings RENAME TO away")
                .unwrap();
            player.flush_checkpoint_for_exit();
            assert!(player.checkpoint_for_backup().is_err());
            sql(&data)
                .execute_batch("ALTER TABLE away RENAME TO settings")
                .unwrap();
            assert_eq!(text(&data, QUEUE).unwrap(), original);
            player.flush_checkpoint_for_exit();
            let state = player.inner.state.lock().unwrap();
            if made_a_queue_meanwhile {
                assert_eq!(songs(&state), ["new"]);
                assert_eq!(text(&data, KEPT_KEY).unwrap(), original);
                assert_ne!(text(&data, QUEUE).unwrap(), original);
            } else {
                assert_eq!(songs(&state), ["a", "b"]);
                assert_eq!((state.index, state.position), (1, 23.5));
            }
        }
    }
}
