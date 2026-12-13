# Notes on classical works and recordings

Binding model for notes on the Composers (work) page. Notes stay one shared
path: `set_note` / `get_notes` / `delete_note` / `list_notes` (desktop `notes_*`
commands are thin wrappers over the same `burrata_service::notes` functions).

- Work: note kind `work`, key = the work key the Composers page groups
  recordings under (`<composer key>|c:<catalogue>` or `|w:<work id>` or
  `|t:<folded title>`). Arguments: `workKey` (+ optional `label`).
- Recording of a work (a grouping of movements by album + performers): kind
  `work_recording`, key = `<workKey>` U+001F `<recording key>`. Arguments:
  `workKey`, `recordingKey` (+ `label`).
- Movements are ordinary `track` notes on the movement track (recording identity,
  or `versionOnly`), reached from the movement row menu: the work page uses the
  shared `TrackMenu`, so "Add note..." and every other track action is the same
  as in Library.
- Recording and work menus use the shared `TrackMenu` in group mode; actions
  apply to every movement of the recording (all tracks of the work).
- Storage: the `notes` table CHECK is widened to the seven kinds on open. Older
  tables are copied row-for-row into the wider table in one transaction; no note
  is dropped. Older clients ignore unknown kinds during device sync.
- Markers: work note card on the work page, a note marker on recording rows,
  movement rows use the normal track note markers.
