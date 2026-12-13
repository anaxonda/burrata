# Android storage: MediaStore export and Storage Access Framework folders

Status: design, not implemented. Binding once the coordinator approves. Scope: Android app only; desktop and daemon behaviour do not change.

## Goals

1. A finished download ends up in the phone's public `Download/Burrata/<Artist>/<Album>/` without a broad storage permission (API 29+).
2. The user can choose any other folder for downloads, music and imports with the system folder picker (Storage Access Framework, SAF), without typing a path and without "all files access".
3. One copy of each file. Deleting a track in Burrata deletes the exported file, after the usual confirmation.

## Constraints that shape the design

- The daemon is Rust and works with `std::fs` paths. `/sdcard/Download/...` is not writable from the app process without all-files access (scoped storage), and a SAF tree URI is not a path.
- `safe_copy::directory` refuses any path that crosses a symlink, so the private music directory must stay the canonical `/data/user/<n>/<pkg>/files/Music` path.
- The library indexes files by path and hash. The player and the indexer must be able to read whatever the library entry points at.

## Part A: export to Download/Burrata via MediaStore

Flow (download pipeline unchanged up to publication):

1. The daemon downloads and verifies into the private `files/Music/<Artist>/<Album>/` as today (this stays the staging copy and the playable source until export succeeds).
2. After `finalize_download` publishes there, the daemon calls an Android export hook (a `StorageExporter` trait object set by `android-shell`) with `{ sourcePath, relativePath: "Download/Burrata/<Artist>/<Album>/", displayName, mimeType, sha256 }`.
3. Kotlin inserts a row into `MediaStore.Downloads` (`RELATIVE_PATH`, `DISPLAY_NAME`, `MIME_TYPE`, `IS_PENDING=1`), streams the file into the returned URI, verifies size and SHA-256 by reading it back, clears `IS_PENDING`, and returns `{ contentUri, resolvedPath }`.
4. Only after a verified export does the daemon move the library entry: the track's file record gains `storage = "mediastore"`, `contentUri`, and `path = resolvedPath` (the `/storage/emulated/0/Download/Burrata/...` path that MediaStore reports through `_data` or the volume-relative path). The private staging file is then deleted. If export fails, the private copy stays the library file and the job is marked completed with a warning; nothing is lost.

Reading the exported file: the app owns files it inserted into MediaStore, so it can open them through its `ContentResolver` without a permission. The path form is not directly readable by `std::fs` in all Android versions. Therefore the daemon reads exported files through a `StorageReader` hook (Kotlin returns a detached file descriptor for a content URI; Rust wraps it with `File::from_raw_fd`). The engine, tag reader, hashing and streaming server use this one open function, so no other code needs to know about MediaStore.

Deleting: the existing delete-track path calls `StorageExporter::delete(contentUri)` for `storage = "mediastore"` records, after the existing confirmation. A file the user removed outside Burrata becomes a "missing file" through the normal missing-file flow.

Failure and recovery:
- A crash between steps 3 and 4 leaves a pending MediaStore row and a private file. Startup recovery lists rows with `IS_PENDING=1` owned by the app (query by `OWNER_PACKAGE_NAME`) and either completes the export (hash matches the private copy) or deletes the pending row.
- Re-export is idempotent by `(relativePath, displayName, sha256)`: an existing verified row is reused.

## Part B: choosing folders with SAF

The existing picker returns a path derived from the tree document id, which only works with all-files access. Replace it so no broad permission is needed:

1. `ACTION_OPEN_DOCUMENT_TREE`; on result `takePersistableUriPermission(READ|WRITE)`; store the tree URI and a readable name (`Download/Burrata`, from the tree document id, never a raw URI) in the settings entry for that purpose (music folder, download folder, import source, export target).
2. Two access modes, chosen per purpose:
   - Read-only sources (music library scan, import): the daemon scans through a `StorageReader`-style `DocumentTree` hook (Kotlin walks `DocumentsContract` children and returns names, sizes, modified times and file descriptors). Library entries store the document URI and a path-like label. This is the same `StorageReader` open function as Part A.
   - Writable targets (download folder): downloads are written to private staging first, then copied into the tree through `DocumentsContract.createDocument`, verified, and the staging copy deleted (same pattern as Part A, a different destination). "Move, not copy" holds because the staging file is removed after verification.
3. The folder prompts in the UI call one `FolderField` (already shared): on Android it calls the bridge `pickFolder(purpose)` and shows the readable name; the stored value is a URI, not a path. Desktop keeps the native dialog and path; web keeps typing.
4. A lost grant (user revoked it, folder deleted) surfaces as a normal "folder unavailable" state with a "Choose again" action, never a crash.

## Phasing

1. `StorageReader` open hook in the daemon plus Kotlin implementation, used by the player, tag reader and indexer for URI-backed files (no behaviour change for path files).
2. MediaStore export (Part A) with tests: unit tests for the Rust side using a fake exporter, and a phone check with one short test file (clean up afterwards).
3. SAF tree for read sources, then writable targets.
4. Remove the all-files-access path of the old picker.

## Tests

- Rust: fake `StorageExporter`/`StorageReader` covering success, export failure (private copy kept), crash recovery of a pending row, delete removing the export, idempotent re-export.
- vitest: `FolderField` shows the readable name; a revoked folder shows "Choose again".
- Phone: one short test file downloaded, exported to `Download/Burrata`, played from the exported copy, deleted from Burrata (file gone), no personal folders opened by the tests.

## Open questions for the coordinator

- Is the library entry for an exported file allowed to carry a content URI (new `storage` field), or must it be a path? This spec assumes a URI plus `StorageReader`, because a plain path is not readable on all Android versions without all-files access.
- Should "choose another folder" for downloads copy into the tree (this spec) or only be available when the user grants all-files access?

## Decisions recorded (coordinator answers)

- A file record may carry a generic storage locator (`kind` + `locator` + readable `label`) in the shared store
  (`asset_locators`, local only, never synced). Desktop records stay plain paths. A synced record from another
  device is never treated as a local file.
- "Choose another folder" for downloads copies finished files into the chosen SAF tree; the library file stays in
  app storage and a `saf` locator records the copy. `delete_track_file` removes both.
- No all-files access anywhere. The picker returns a readable name and the app keeps a persisted tree grant.

## Library folders through SAF (phased, not yet built)

1. Grant: `ACTION_OPEN_DOCUMENT_TREE`, persisted read grant, saved as a library root `{kind: "saf", locator: treeUri, label}`.
2. List: Kotlin walks the tree with `DocumentsContract.buildChildDocumentsUriUsingTree` (id, name, mime, size,
   modified); Rust gets batches through JNI and never builds filesystem paths.
3. Import: audio files become listings whose asset has a `saf` locator (document URI). Tags, duration and artwork
   are read from a ParcelFileDescriptor opened by `ContentResolver`, passed to Rust as `/proc/self/fd/N`.
4. Playback and ffmpeg: the same fd path (`/proc/self/fd/N`) so decoders see a normal file; fd lifetime is owned by
   the Kotlin side until the reader closes it.
5. Rescan: compare size and modified time; a missing document shows the existing "missing files" notice
   (Locate / Remove chosen by the user); nothing is ever removed automatically.
6. Lost grant (permission lapse): the root shows "Choose the folder again"; records stay.

### Status: phases 1 and 2 built (debug)

- Phase 1: `BurrataAndroid.pickLibraryFolder()` (read-only persisted tree grant, readable name) and `SafLibrary.kt`
  (`saf-library.json` keeps id, tree URI, label; a lost grant hides the folder).
- Phase 2: `SafLibrary.scan` walks the tree with DocumentsContract and returns audio documents; the shared
  `saf_library` module (host trait, `parse_listing`) gives three tools: `list_saf_library_folders`,
  `scan_saf_library_folder` (read only, nothing imported) and `remove_saf_library_folder`.
- Next (phase 3): import scanned documents as listings with `saf` locators, tags and duration from a file descriptor.

### Status: phases 3 to 5 built and verified on a phone (debug, 2026-12-13)

- Phase 3 (import): `import_saf_library_folder` reads tags and duration through the open document
  (`/proc/self/fd/N`), hashes it, and saves an asset with a `saf` locator and the pseudo-path
  `saf://<folderId>/<relative path>`. An untagged file is titled by its file name.
- Phase 4 (playback and jobs): `burrata_core::local_source` opens `saf://` paths through the host (seeking works because the
  result is a `File`); ffmpeg fallback decode, loudness and analysis use `open_for_child` / `stage`.
  Verified on the phone with a debug test folder: import, play and seek of a 3 s tone.
- Phase 5 (missing files and delete): code that holds the database lock never calls the host (that deadlocked startup:
  the opener reads the asset locator from the same store). It reads the outcome of `refresh_availability`, which opens
  every `saf` asset through the host with no lock held (daemon start, in the background, and after each import) and records which ones are gone
  (`local_source::set_saf_missing`). `delete_track_file` removes a granted-folder document through
  `DocumentsContract.deleteDocument` (same dry-run plus confirmation token as the desktop; the host refuses anything
  outside the granted folders). The picker asks for read and write for a library folder and falls back to read-only
  when the provider refuses; a read-only grant reports "grant it again to allow deleting files".
- Forgetting a missing record also forgets its locator, so the same document can be imported again.
- The debug test folder (`DebugSafProvider`, receiver `DEBUG_ADD_TEST_FOLDER`) lives only in `src/debug`; a contract test keeps it out of the release manifest.
- Not covered yet: the system folder picker UI itself (not browsed on a user's phone), a rescan that compares size and modified time, the "Choose the folder again" prompt for a lapsed grant.
