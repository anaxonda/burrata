//! What a playlist holds, in one value to compare with later, and a replacement that only happens while it still does.

use super::*;
use sha2::{Digest, Sha256};

/// A playlist as it was at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistRevision {
    /// The section names, and by entry position what is written on each entry in the playlist's layout. No ids, so
    /// that a copy of a playlist can be compared with it.
    pub layout: String,
    pub has_entry_notes: bool,
    pub name: String,
    /// Covers the name, the songs in order, the layout and the entry notes.
    pub revision: String,
}

pub(super) fn playlist_revision(
    conn: &Connection,
    collection_id: &str,
) -> Result<PlaylistRevision> {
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
    let mut annotations = Vec::new();
    let mut notes = Vec::new();
    let mut note = conn
        .prepare(
            "SELECT body,position_seconds FROM notes WHERE target_kind='playlist_entry' AND target_key=?1",
        )
        .map_err(err)?;
    for (index, row) in rows.iter().enumerate() {
        let metadata = placement.and_then(|placement| {
            placement
                .occurrences
                .iter()
                .find(|occurrence| occurrence.id == row.occurrence_id)
        });
        if let Some(metadata) = metadata {
            let section = metadata
                .section_id
                .as_ref()
                .and_then(|id| sections.iter().position(|section| &section.id == id));
            if section.is_some()
                || metadata.note.is_some()
                || !metadata.cue_points.is_empty()
                || metadata.playback_range.is_some()
            {
                annotations.push((
                    index,
                    section,
                    &metadata.note,
                    &metadata.cue_points,
                    &metadata.playback_range,
                ));
            }
        }
        let key = format!("{collection_id}/{}", row.occurrence_id);
        let entry_note: Option<(String, Option<f64>)> = note
            .query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(err)?;
        if let Some(entry_note) = entry_note {
            notes.push((index, entry_note));
        }
    }
    let section_names = sections
        .iter()
        .map(|section| section.name.as_str())
        .collect::<Vec<_>>();
    let layout = json(&(section_names, annotations))?;
    let revision = Sha256::digest(json(&(&name, songs, &layout, &notes))?.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(PlaylistRevision {
        layout,
        has_entry_notes: !notes.is_empty(),
        name,
        revision,
    })
}

impl Store {
    pub fn playlist_revision(&self, collection_id: &str) -> Result<PlaylistRevision> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        playlist_revision(&tx, collection_id)
    }

    /// Replaces the songs, and the sections when given, and renames the playlist when given, but only while its
    /// revision is still `expected`: all in one transaction. Returns the revision it committed, or `None` when the
    /// playlist is no longer as expected and nothing was changed.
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
    ) -> Result<Option<String>> {
        let guard = ReplaceGuard {
            contents: None,
            revision: Some(expected),
            rename,
        };
        match sections {
            Some((sections, assignments)) => self.replace_playlist_sections_inner(
                collection_id,
                tracks,
                sections,
                assignments,
                guard,
            ),
            None => {
                self.replace_playlist_entries_inner(collection_id, tracks, &HashMap::new(), guard)
            }
        }
    }
}

/// What must still hold for a playlist to be replaced, and the name it is given with it.
#[derive(Default, Clone, Copy)]
pub(super) struct ReplaceGuard<'a> {
    pub(super) contents: Option<&'a [String]>,
    pub(super) revision: Option<&'a str>,
    pub(super) rename: Option<&'a str>,
}

impl ReplaceGuard<'_> {
    pub(super) fn holds(&self, conn: &Connection, collection_id: &str) -> Result<bool> {
        if self
            .contents
            .is_some_and(|ids| playlist_contents(conn, collection_id).as_deref() != Ok(ids))
        {
            return Ok(false);
        }
        match self.revision {
            Some(expected) => Ok(playlist_revision(conn, collection_id)?.revision == expected),
            None => Ok(true),
        }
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
        }
        if self.revision.is_none() {
            return Ok(String::new());
        }
        Ok(playlist_revision(conn, collection_id)?.revision)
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
            id: id.into(),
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
                .map(|index| track(&format!("fixture:{index}")))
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
        let [a, b] = ["fixture:a", "fixture:b"].map(track);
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
        assert_eq!(replace(&read.revision), None);
        let read = store.playlist_revision(&id).unwrap();
        assert!(read.has_entry_notes);
        store.rename_collection(&id, "Other").unwrap();
        assert_eq!(replace(&read.revision), None);
        assert_eq!(store.list_playlist_occurrences(&id).unwrap().len(), 2);

        let read = store.playlist_revision(&id).unwrap();
        let committed = replace(&read.revision).unwrap();
        let after = store.playlist_revision(&id).unwrap();
        assert_eq!(after.revision, committed);
        assert_eq!(after.name, "Mine");
        assert_eq!(store.list_playlist_occurrences(&id).unwrap().len(), 1);
    }
}
