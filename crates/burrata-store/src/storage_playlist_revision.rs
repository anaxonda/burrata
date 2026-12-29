//! What a playlist holds, in one value to compare with later, and a replacement that only happens while it still does.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// Everything of a playlist that replacing it could take: its name, the songs in order, the sections, what is written
/// on each entry and the entry notes. Takes the same few queries for a playlist of any length.
pub(super) fn playlist_revision(conn: &Connection, collection_id: &str) -> Result<String> {
    let name: String = conn
        .query_row(
            "SELECT name FROM collections WHERE id=?1 AND deleted_at IS NULL",
            [collection_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?
        .ok_or("Collection not found")?;
    let rows = ordered_occurrence_rows(conn, collection_id)?;
    // Songs and sections, as a replacement of a playlist file's songs compares them.
    let contents = playlist_contents(conn, collection_id)?;
    let songs = contents
        .iter()
        .filter(|line| !line.starts_with("section ") && !line.starts_with("entry "))
        .collect::<Vec<_>>();
    let hierarchy: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key='playlistHierarchy.v1'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    let hierarchy = hierarchy
        .map(|raw| {
            serde_json::from_str::<burrata_core::playlist_hierarchy::PlaylistHierarchy>(&raw)
                .map_err(err)
        })
        .transpose()?
        .unwrap_or_default();
    let placement = hierarchy
        .playlists
        .iter()
        .find(|playlist| playlist.collection_id == collection_id);
    let mut sections = placement.map_or_else(Vec::new, |placement| placement.sections.clone());
    sections.sort_by_key(|section| section.position);
    let section_index = sections
        .iter()
        .enumerate()
        .map(|(index, section)| (section.id.as_str(), index))
        .collect::<HashMap<_, _>>();
    let metadata = placement
        .map(|placement| placement.occurrences.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|occurrence| (occurrence.id.as_str(), occurrence))
        .collect::<HashMap<_, _>>();
    // Every entry note of this playlist at once: the keys are `<playlist>/<occurrence>`, and `0` follows `/`.
    let mut notes_by_key = conn
        .prepare(
            "SELECT target_key,body,position_seconds FROM notes
             WHERE target_kind='playlist_entry' AND target_key>=?1 AND target_key<?2",
        )
        .map_err(err)?
        .query_map(
            [format!("{collection_id}/"), format!("{collection_id}0")],
            |row| {
                let note = (row.get::<_, String>(1)?, row.get::<_, Option<f64>>(2)?);
                Ok((row.get::<_, String>(0)?, note))
            },
        )
        .map_err(err)?
        .collect::<rusqlite::Result<HashMap<String, (String, Option<f64>)>>>()
        .map_err(err)?;
    let mut annotations = Vec::new();
    let mut notes = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(entry) = metadata.get(row.occurrence_id.as_str()) {
            let section = entry
                .section_id
                .as_deref()
                .and_then(|id| section_index.get(id));
            if section.is_some()
                || entry.note.is_some()
                || !entry.cue_points.is_empty()
                || entry.playback_range.is_some()
            {
                annotations.push((
                    index,
                    section,
                    &entry.note,
                    &entry.cue_points,
                    &entry.playback_range,
                ));
            }
        }
        if let Some(note) = notes_by_key.remove(&format!("{collection_id}/{}", row.occurrence_id)) {
            notes.push((index, note));
        }
    }
    let section_names = sections
        .iter()
        .map(|section| section.name.as_str())
        .collect::<Vec<_>>();
    let value = json(&(name, songs, section_names, annotations, notes))?;
    Ok(Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// What became of a replacement that asked for a revision.
#[derive(Debug, Clone, PartialEq)]
pub enum Replacement {
    /// Replaced; the revision that was committed. Empty when none was asked for.
    Committed(String),
    /// The playlist is no longer as expected. Nothing was changed.
    Changed,
    /// An entry that would go carries a note, cue points or a playback range. Nothing was changed.
    WouldLoseAnnotations,
}

impl Store {
    /// Return only a conflict that needs filling. Bind a new or replacement playlist
    /// in its creation transaction so a retry finds the same unfinished collection.
    pub fn conflict_playlist(
        &self,
        source: &str,
        digest: &str,
        name: &str,
        tracks: &[Track],
    ) -> Result<Option<String>> {
        let key = format!("playlistMirrorConflict.v1.{source}");
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let recorded: Option<String> = tx
            .query_row("SELECT value FROM settings WHERE key=?1", [&key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(err)?;
        // Only an explicitly unfinished, still empty playlist may be filled on retry.
        // Old records cannot distinguish an interrupted creation from a deliberate clear.
        if let Some((recorded_digest, id, complete)) = recorded.and_then(|value| {
            serde_json::from_str::<(String, String, bool)>(&value)
                .ok()
                .or_else(|| {
                    serde_json::from_str::<(String, String)>(&value)
                        .ok()
                        .map(|(hash, id)| (hash, id, true))
                })
        }) {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL)",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if exists && recorded_digest == digest {
                let held = playlist_contents(&tx, &id)?;
                let mut songs = held
                    .iter()
                    .filter(|line| !line.starts_with("section ") && !line.starts_with("entry "))
                    .peekable();
                if songs.peek().is_none() {
                    return Ok((!complete && held.is_empty()).then_some(id));
                }
                if songs.eq(tracks.iter().map(|track| &track.id)) {
                    return Ok(None);
                }
                // Keep an edited conflict and atomically bind its replacement below.
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO collections(id,name) VALUES(?1,?2)",
            params![id, name.trim()],
        )
        .map_err(err)?;
        tx.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, json(&(digest, &id, false))?],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(Some(id))
    }

    pub fn fill_mirror_conflict(
        &self,
        source: &str,
        digest: &str,
        id: &str,
        tracks: &[Track],
        sections: Option<(
            &[burrata_core::portable_playlist::NamedItem],
            &[Option<String>],
        )>,
    ) -> Result<bool> {
        self.copy_guest_playlist_entries(source, id)?;
        let guard = ReplaceGuard {
            contents: Some(&[]),
            conflict: Some((source, digest)),
            ..Default::default()
        };
        let result = self.replace_guarded(id, tracks, sections, guard)?;
        Ok(matches!(result, Replacement::Committed(_)))
    }

    pub fn playlist_revision(&self, collection_id: &str) -> Result<String> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        playlist_revision(&tx, collection_id)
    }

    /// Replaces the songs, and the sections when given, and renames the playlist when given, but only while its
    /// revision is still `expected` and no annotated entry would go: all in one transaction.
    pub fn replace_playlist_if_revision(
        &self,
        collection_id: &str,
        tracks: &[Track],
        sections: Option<(
            &[burrata_core::portable_playlist::NamedItem],
            &[Option<String>],
        )>,
        rename: Option<&str>,
        expected: &str,
    ) -> Result<Replacement> {
        let guard = ReplaceGuard {
            conflict: None,
            contents: None,
            revision: Some(expected),
            rename,
            keep_annotated: true,
        };
        self.replace_guarded(collection_id, tracks, sections, guard)
    }

    fn replace_guarded(
        &self,
        collection_id: &str,
        tracks: &[Track],
        sections: Option<(
            &[burrata_core::portable_playlist::NamedItem],
            &[Option<String>],
        )>,
        guard: ReplaceGuard<'_>,
    ) -> Result<Replacement> {
        match sections {
            Some((sections, assignments)) => self.replace_playlist_sections_inner(
                collection_id,
                tracks,
                sections,
                assignments,
                guard,
            ),
            None => self.replace_playlist_entries_inner(
                collection_id,
                tracks,
                &HashMap::new(),
                guard,
                None,
            ),
        }
    }
}

/// What must still hold for a playlist to be replaced, and the name it is given with it.
#[derive(Default, Clone, Copy)]
pub(super) struct ReplaceGuard<'a> {
    pub(super) conflict: Option<(&'a str, &'a str)>,
    pub(super) contents: Option<&'a [String]>,
    pub(super) revision: Option<&'a str>,
    pub(super) rename: Option<&'a str>,
    /// Refuse to drop an entry that carries something of its own: whoever removed its song may not have seen it.
    pub(super) keep_annotated: bool,
}

impl ReplaceGuard<'_> {
    pub(super) fn holds(&self, conn: &Connection, collection_id: &str) -> Result<bool> {
        if self
            .contents
            .is_some_and(|ids| playlist_contents(conn, collection_id).as_deref() != Ok(ids))
        {
            return Ok(false);
        }
        if let Some((source, digest)) = self.conflict {
            // Both callers roll back this transaction unless the entries commit too.
            let updated = conn
                .execute(
                    "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
                    params![
                        json(&(digest, collection_id, true))?,
                        format!("playlistMirrorConflict.v1.{source}"),
                        json(&(digest, collection_id, false))?
                    ],
                )
                .map_err(err)?;
            return Ok(updated == 1);
        }
        match self.revision {
            Some(expected) => Ok(playlist_revision(conn, collection_id)? == expected),
            None => Ok(true),
        }
    }

    /// Whether writing exactly the entries `kept` would drop an entry that has to stay.
    pub(super) fn loses_annotations(
        &self,
        conn: &Connection,
        collection_id: &str,
        kept: &[String],
    ) -> Result<bool> {
        if !self.keep_annotated {
            return Ok(false);
        }
        let kept = kept.iter().map(String::as_str).collect::<HashSet<_>>();
        // FIFO reuse cannot tell which duplicate the editor removed.
        let rows = ordered_occurrence_rows(conn, collection_id)?;
        let reduced = rows
            .iter()
            .filter(|row| !kept.contains(row.occurrence_id.as_str()))
            .map(|row| row.listing_id.as_str())
            .collect::<HashSet<_>>();
        if reduced.is_empty() {
            return Ok(false);
        }
        let at_risk = rows
            .iter()
            .filter(|row| reduced.contains(row.listing_id.as_str()))
            .map(|row| row.occurrence_id.as_str())
            .collect::<HashSet<_>>();
        let noted = conn
            .prepare(
                "SELECT target_key FROM notes WHERE target_kind='playlist_entry' AND target_key>=?1 AND target_key<?2",
            )
            .map_err(err)?
            .query_map(
                [format!("{collection_id}/"), format!("{collection_id}0")],
                |row| row.get::<_, String>(0),
            )
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        if noted.iter().any(|key| {
            key.rsplit_once('/')
                .is_some_and(|(_, id)| at_risk.contains(id))
        }) {
            return Ok(true);
        }
        let hierarchy: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key='playlistHierarchy.v1'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(raw) = hierarchy else {
            return Ok(false);
        };
        let hierarchy: burrata_core::playlist_hierarchy::PlaylistHierarchy =
            serde_json::from_str(&raw).map_err(err)?;
        Ok(hierarchy
            .playlists
            .iter()
            .filter(|playlist| playlist.collection_id == collection_id)
            .flat_map(|playlist| &playlist.occurrences)
            .any(|entry| {
                at_risk.contains(entry.id.as_str())
                    && (entry.note.is_some()
                        || !entry.cue_points.is_empty()
                        || entry.playback_range.is_some())
            }))
    }

    /// Renames, then returns the revision about to be committed; empty for a replacement that did not ask for one.
    pub(super) fn finish(&self, conn: &Connection, collection_id: &str) -> Result<String> {
        if let Some(name) = self.rename {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 120 {
                return Err("Collection name must contain 1–120 characters".into());
            }
            conn.execute(
                "UPDATE collections SET name=?1 WHERE id=?2 AND deleted_at IS NULL",
                params![name, collection_id],
            )
            .map_err(err)?;
            Store::record_playlist_rename(conn, collection_id, name)?;
        }
        if self.revision.is_none() {
            return Ok(String::new());
        }
        playlist_revision(conn, collection_id)
    }
}

fn json(value: &impl serde::Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            title: id.into(),
            ..Default::default()
        }
    }

    thread_local! {
        static STATEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn count_statement(_: &str) {
        STATEMENTS.with(|count| count.set(count.get() + 1));
    }

    #[test]
    fn a_revision_takes_the_same_few_queries_for_any_length() {
        let counts = [1_000, 10_000].map(|length| {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
            let id = store.create_collection("Long").unwrap().id;
            let tracks = (0..length)
                .map(|index| track(&index.to_string()))
                .collect::<Vec<_>>();
            store.replace_playlist_entries(&id, &tracks).unwrap();
            for entry in &store.list_playlist_occurrences(&id).unwrap()[..3] {
                let key = format!("{id}/{}", entry.occurrence_id);
                store
                    .set_note("playlist_entry", &key, "", "note", None)
                    .unwrap();
            }
            store
                .lock_connection()
                .unwrap()
                .trace(Some(count_statement));
            STATEMENTS.with(|count| count.set(0));
            store.playlist_revision(&id).unwrap();
            let count = STATEMENTS.with(std::cell::Cell::get);
            store.lock_connection().unwrap().trace(None);
            count
        });
        assert_eq!(counts[0], counts[1]);
        assert!(counts[0] < 16, "{counts:?}");
    }

    #[test]
    fn a_replacement_needs_the_revision_it_was_decided_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        let id = store.create_collection("Mix").unwrap().id;
        let [a, b] = ["a", "b"].map(track);
        store
            .replace_playlist_entries(&id, &[a.clone(), b.clone()])
            .unwrap();
        let replace = |expected: &str| {
            store
                .replace_playlist_if_revision(
                    &id,
                    std::slice::from_ref(&a),
                    None,
                    Some("Mine"),
                    expected,
                )
                .unwrap()
        };

        // An entry note or a new name after the decision stops the replacement.
        let read = store.playlist_revision(&id).unwrap();
        let entry = store.list_playlist_occurrences(&id).unwrap()[1]
            .occurrence_id
            .clone();
        store
            .set_note("playlist_entry", &format!("{id}/{entry}"), "", "keep", None)
            .unwrap();
        assert_eq!(replace(&read), Replacement::Changed);
        let read = store.playlist_revision(&id).unwrap();
        store.rename_collection(&id, "Other").unwrap();
        assert_eq!(replace(&read), Replacement::Changed);
        assert_eq!(store.list_playlist_occurrences(&id).unwrap().len(), 2);

        // The entry that would go has the note, even with the right revision.
        let read = store.playlist_revision(&id).unwrap();
        assert_eq!(replace(&read), Replacement::WouldLoseAnnotations);
        assert_eq!(store.playlist_revision(&id).unwrap(), read);
        store
            .delete_note("playlist_entry", &format!("{id}/{entry}"))
            .unwrap();
        let read = store.playlist_revision(&id).unwrap();
        let committed = replace(&read);
        let after = store.playlist_revision(&id).unwrap();
        assert_eq!(committed, Replacement::Committed(after));
        assert!(store
            .list_collections()
            .unwrap()
            .iter()
            .any(|collection| collection.name == "Mine"));
        assert_eq!(store.list_playlist_occurrences(&id).unwrap().len(), 1);
    }
}
