//! Process-local scheduling. Only committed rows from the writer can wake a peer.
//! Receipts and the durable pending markers remain the recovery mechanism.
use super::*;
use std::time::{Duration, Instant};

pub struct Changes {
    sender: String,
    streams: Vec<(String, String, String, i64)>,
}

impl Changes {
    pub fn pending(&self, link: &SyncPeer, categories: &[String]) -> bool {
        self.streams.iter().any(|(name, origin, source, seq)| {
            source != &link.peer_id
                && stream_allowed(name, categories)
                && link
                    .vv
                    .get(&cursor(&self.sender, name, origin))
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0)
                    < *seq
        })
    }
}

#[derive(Default)]
pub(in crate::storage) struct Deferred {
    // Only new collections created by a paged exchange enter this map.
    lists: BTreeMap<String, (String, Instant)>,
}

impl Deferred {
    pub(in crate::storage) fn reset(&mut self) {
        self.lists.clear();
    }
}

impl Store {
    pub fn sync_watch_writes(&self, wake: Arc<dyn Fn(bool) + Send + Sync>) -> Result<()> {
        for domain in self.sync_domains.lock().map_err(err)?.iter() {
            domain.watch_writes(wake.clone())?;
        }
        let conn = self.lock_connection()?;
        conn.create_scalar_function(
            "wake_sync",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |ctx| {
                wake(ctx.get::<bool>(0)?);
                Ok(0)
            },
        )
        .map_err(err)?;
        conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS sync_changes(stream TEXT,origin TEXT,source TEXT,seq INTEGER,PRIMARY KEY(stream,origin,source));
            CREATE TEMP TRIGGER IF NOT EXISTS sync_signal AFTER INSERT ON main.sync_outbox BEGIN
            INSERT OR REPLACE INTO sync_changes VALUES(NEW.stream,NEW.origin,coalesce((SELECT peer FROM sync_source),''),NEW.seq);
            SELECT wake_sync(1); END;").map_err(err)?;
        for table in [
            "automation_change_feed",
            "track_bookmarks",
            "notes",
            "library_entity_saves",
            "verified_playback_sources",
            "settings",
            "playlist_guest_entries",
            "radio_favorite_links",
        ] {
            for event in ["INSERT", "UPDATE", "DELETE"] {
                conn.execute_batch(&format!("CREATE TEMP TRIGGER IF NOT EXISTS sync_wake_{table}_{event} AFTER {event} ON main.{table} BEGIN SELECT wake_sync(0); END;")).map_err(err)?;
            }
        }
        Ok(())
    }

    pub fn sync_take_changes(&self) -> Result<Changes> {
        let conn = self.lock_connection()?;
        let sender = sync_device_id_in(&conn)?;
        let mut stmt=conn.prepare("SELECT c.stream,c.origin,c.source,c.seq FROM temp.sync_changes c JOIN sync_outbox o ON o.seq=c.seq").map_err(err)?;
        let streams = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        conn.execute("DELETE FROM temp.sync_changes", [])
            .map_err(err)?;
        Ok(Changes { sender, streams })
    }

    pub fn sync_restore_epoch(&self) -> u64 {
        *self.sync_epoch.borrow()
    }

    pub fn sync_watch_restore(&self) -> tokio::sync::watch::Receiver<u64> {
        self.sync_epoch.subscribe()
    }

    // Called under the exchange gate. Never extend an existing deadline, including
    // when a second sender is delivering entries for the same playlist.
    pub fn sync_apply_page(
        &self,
        peer: &str,
        connections: bool,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
        more: bool,
    ) -> Result<ApplyOutcome> {
        self.sync_apply_page_checked(
            peer,
            connections,
            ops,
            categories,
            collect,
            more,
            &|| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_apply_page_checked(
        &self,
        peer: &str,
        connections: bool,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
        more: bool,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<ApplyOutcome> {
        if collect {
            self.sync_admit_peer(peer)?;
        }
        let more = more && categories.iter().any(|c| c == CATEGORY_LIBRARY);
        // A header may arrive alone. Keep it pending until the last page's
        // entries have their durable marker, even while that page is applying.
        let flush = more && self.sync_page_playlists(peer, ops, true)?;
        let mut outcome =
            self.sync_apply_peer_with_checked(peer, connections, ops, categories, collect, check)?;
        if flush || (!more && self.sync_page_playlists(peer, ops, false)?) {
            // The last page can be empty, or contain only records for another list.
            let (_, organization, shown) = self.sync_retry_unmaterialized_with_changes()?;
            outcome.shown.library |= shown.library;
            outcome.shown.history |= shown.history;
            outcome.playlist_organization_changed |= organization;
        }
        Ok(outcome)
    }

    fn sync_page_playlists(&self, peer: &str, ops: &[SyncOp], more: bool) -> Result<bool> {
        let conn = self.lock_connection()?;
        let mut pending = self.sync_deferred.lock().map_err(err)?;
        let before = pending.lists.len();
        if !more {
            pending.lists.retain(|_, (owner, _)| owner != peer);
        }
        for op in ops {
            let id = match op.kind.as_str() {
                KIND_PLAYLIST => op.key.as_str(),
                KIND_ENTRY => match op.key.split_once('/') {
                    Some((pid, _)) => pid,
                    None => continue,
                },
                _ => continue,
            };
            if !more || (op.deleted && op.kind == KIND_PLAYLIST) {
                pending.lists.remove(id);
                continue;
            }
            if op.kind != KIND_PLAYLIST
                || pending.lists.contains_key(id)
                || validate_op(op).is_err()
            {
                continue;
            }
            let known:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1) OR EXISTS(SELECT 1 FROM sync_records WHERE kind=?2 AND key=?1) OR EXISTS(SELECT 1 FROM sync_meta WHERE key='unmat:entries|'||?1)",params![id,KIND_PLAYLIST],|r|r.get(0)).map_err(err)?;
            if !known {
                pending.lists.insert(
                    id.to_owned(),
                    (peer.to_owned(), Instant::now() + Duration::from_secs(5)),
                );
            }
        }
        Ok(before > pending.lists.len())
    }

    /// Playlist files must wait for both header-only pages and committed
    /// entries whose rebuild has not finished (including after restart).
    pub fn sync_pending_playlists(&self) -> Result<HashSet<String>> {
        let conn = self.lock_connection()?;
        let mut pending: HashSet<String> = self
            .sync_deferred
            .lock()
            .map_err(err)?
            .lists
            .keys()
            .cloned()
            .collect();
        let mut stmt = conn
            .prepare("SELECT key FROM sync_meta WHERE key GLOB 'unmat:entries|*'")
            .map_err(err)?;
        for key in stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)? {
            pending.insert(key.map_err(err)?["unmat:entries|".len()..].to_owned());
        }
        Ok(pending)
    }

    pub fn sync_next_rebuild(&self) -> Option<Instant> {
        self.sync_deferred
            .lock()
            .ok()?
            .lists
            .values()
            .map(|(_, until)| *until)
            .min()
    }

    pub fn sync_finish_pages(&self, peer: Option<&str>) -> Result<bool> {
        let mut pending = self.sync_deferred.lock().map_err(err)?;
        let before = pending.lists.len();
        pending
            .lists
            .retain(|_, (owner, until)| Some(owner.as_str()) != peer && Instant::now() < *until);
        Ok(before != pending.lists.len())
    }

    pub(super) fn postponed(&self, pid: &str) -> bool {
        self.sync_deferred.lock().is_ok_and(|p| {
            p.lists
                .get(pid)
                .is_some_and(|(_, until)| Instant::now() < *until)
        })
    }

    pub(in crate::storage) fn before_playlist_edit(&self, pid: &str) -> Result<()> {
        // Wait for an in-flight flush, including the gap between removing
        // eligibility and retiring its durable marker.
        let _flush = self.sync_flush.lock().map_err(err)?;
        if self
            .sync_deferred
            .lock()
            .map_err(err)?
            .lists
            .remove(pid)
            .is_some()
            // Ordinary pending merges have a baseline for concurrent edits.
            // Only a postponed first build must finish before the edit.
            || self.sync_meta(&format!("unmat:entries|{pid}"))?.as_deref() == Some("deferred")
        {
            self.rebuild_playlist_entries(pid)?;
            self.materialize_playlist_section_assignments(Some(pid))?;
            self.replay_entry_notes(pid)?;
        }
        Ok(())
    }
}
