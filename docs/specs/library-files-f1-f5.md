# Claude spec (binding): library files (relink, organize, root check, Soulseek placement), 2026-12-01

This comes from the user's reports:
- many downloaded files are gone from `~/Music/dj` (Lamomali, the Bulgarian choir, *Mi Gente*, the chapter file);
- the flat layout;
- the Soulseek metadata gap;
- "move everything at once".

**Ground rules:** never delete or overwrite user audio; every move is previewable, batched and undoable; work on a new branch `library-files` from `playback-acceptance`; one review request per section.

## F1. Library root self-check (cheap, first)
- **When:** at startup, *after* the window is interactive, so it doesn't count against the 1 s target. Sample a bounded set of asset paths per root (up to 200, stat only).
- **Trigger:** if the configured music root is missing, **or** 30% or more of sampled assets under a root are missing, show a non-blocking banner: "Many downloaded files are missing from `<root>`. [Locate moved folder…] [Show missing] [Dismiss]".
- **Locate moved folder:** the user picks a directory, and F2's planner previews the relinks.
- **Diagnostics:** counts only, no paths in logs.

## F2. Bulk relink (`relocate_assets(oldRoot, newRoot)`), the API from the plan's A4
- **Preview:** for each missing asset under `oldRoot`, look for `newRoot/<same relative path>`. Accept a match only when **size and SHA-256 equal the recorded asset**. Fall back to a filename-plus-size scan of `newRoot` (bounded) with the hash check.
- **Report:** relinkable, ambiguous (several matches; skipped and listed) and not found.
- **Apply:** one transaction updating the asset paths, with a reversible move log (old path, then new path). There are no file operations, because the files are already in place.
- **Undo:** restores the previous paths from the log.
- **Reuse** the `locate_missing_track_file` validation (canonicalize, the audio check, the hash, collision rejection).

## F3. Organize existing downloads (the batch move; the user wants it "all at once")
- **Preview, building on `preview_download_moves`:** the target paths use the selected layout, which F5 aligns. Statuses: ready, already organized, missing source, occupied destination, active download, unsafe.
  - The summary shows *N to move, M skipped (and why)*.
  - Per-item review appears **only** for conflicts.
- **Apply:** a background job with progress and cancellation. Per file:
  1. copy to a temp file in the destination directory;
  2. fsync;
  3. rename into place;
  4. update the DB path in the same step;
  5. remove the source only after the DB commit succeeds.
  
  Never overwrite (an occupied destination is skipped). An active download or a playing track is skipped and retried at the end. A crash mid-batch leaves either the old or the new path valid, never neither: recovery reconciles the log on the next start.
- **Undo last organize:** reverse the move log, with the same safety rules.
- **Scope:** only Burrata-registered assets inside the configured music root. Never touch unregistered user files.

## F4. Soulseek: metadata before placement
When a Soulseek transfer completes, read the file's embedded tags (artist, album, album artist, track and disc, date, MBIDs, duration) and merge them into the library row **before** computing the destination path:
- fill only missing fields;
- never overwrite manual edits;
- keep the source identity.

Then place the file. Add a one-time repair for existing Soulseek rows missing artist or album: fill from the file's tags if the file exists; otherwise from the asset record's stored tags.

## F5. Layout alignment (the user's spec)
- `Album Artist/Album (Year)/NN - Title`, with the multi-disc prefix `01-01`.
- `Various Artists/Album (Year)/NN - Artist - Title`.
- Singles as `01 - Title`.
- Plain `Album (Year)` folders: disambiguate **only on a real collision** (a different release MBID in the folder), using the MusicBrainz disambiguation first and a short ID as a last resort.
- Write `ORIGINALDATE`.
- Layout labels describe the structure.
- Existing saved settings migrate, with a minimum-version note per Engineering 6d.

**Order:** F1, F2, F4, F5, F3. Organizing comes last, after the metadata and layout are right.

**Gate:** each section's fixtures plus one Linux run. F3 also needs a crash-recovery fixture (killed between the copy and the DB commit, and between the DB commit and removing the source).
