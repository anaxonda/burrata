# Unified music folders (desktop, daemon, Android)

Status: staged. Stage 1 below is implemented; later stages are planned.

## Goal
One list of music folders and one folder browser on every platform. A folder is either a filesystem root
(desktop, daemon) or a folder granted through Android's Storage Access Framework (SAF). Files in a folder are
ordinary library tracks, so every track action works.

## Model
- Root ids: path roots keep their uuid; SAF grants appear as `saf:<folderId>` in `list_directory_roots`
  (`kind: "saf"`, name = the grant's readable label, never a path).
- `browse_directory`, `list_directory_children`, `start_directory_scan`/`get_directory_scan` and
  `remove_directory_root` accept both kinds. The SAF kind is served in `burrata-service::saf_library` from the host's
  document listing (relative paths only; locators stay opaque and never reach clients).
- A browsed SAF file carries its full `track` and `assetId` once indexed (`track: null` until then). Indexing reuses
  the existing SAF import (tags, duration, artwork read through the open document, `saf` asset locator) in batches
  in the background; progress uses the same fields as a path root's `DirectoryScan`.
- `list_saf_library_folders`/`scan_/import_/remove_saf_library_folder` remain for compatibility; the UI stops using them.

## Stages
1. Rust: SAF roots behind the shared directory tools (this change). Tests: `saf_library::tests::browse_page_*`.
2. UI: one "Music folders" list in Settings > Library (picker per platform: desktop folder picker, Android SAF
   picker), one Folders view (roots, sub-folders, files; breadcrumb and back), artist/album links from local files,
   remove the separate Android folder UI.
3. Android playlist files (implemented): `SafLibraryHost::write` (Kotlin `SafLibrary.writeFile`), setting `playlistFolderId`,
   and a one-way copy of the managed `.m3u`/`.m3u8` files from the local mirror directory into the chosen granted folder
   after every `sync_playlists` (unchanged files skipped). The folder is chosen with the same picker as Music folders.
   Not bidirectional: edits made to the copies are not read back.
4. Export menu fold: one "Playlist file" entry with "Save as file..." (M3U8 / Mixxx) and "Keep a copy up to date".

## Acceptance
- Roots list shows path and SAF roots together; removing a SAF root releases the grant and keeps library records.
- Browsing never exposes a locator or path to a client that may not see host paths.
- Indexing is resumable (batches skip documents already imported) and never blocks browsing.
