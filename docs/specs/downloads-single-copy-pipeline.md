# Downloads and retags: one copy on disk

Binding rule: a track exists as exactly one file in the library. Scratch copies live only while a
write is in progress and are removed on every exit path; startup and the cleanup tools remove
stragglers after a crash.

## Downloads (fresh files)

1. The provider writes into `.burrata-staging/<job>/` (or an `attempt-*` folder under it), on the
   library's filesystem.
2. `finalize_download_inner` probes and verifies the staged file, then tags that file **in place**
   (rename to `tagged-<uuid>.<ext>` inside the job folder, no copy). A remux (different container)
   still writes a new file because the codec work needs a second output.
3. The tagged file is hard-linked into the library and the staged name removed (`journaled_publish`);
   Android renames. The publication journal makes the step crash-safe.
4. Soulseek sources (ticketed copies the purge proves are a different inode from the published file) are still copied, not renamed. After a verified publish the job's own `source.*` and an emptied job folder are removed
   (`discard_published_source_copy`). Soulseek's recovery copy under `.burrata-staging/transfers/`
   is never renamed or removed here: the purge machinery in `slskd.rs` retires it, together with
   slskd's own download, only after it verified the published file.
5. A crash or failure while writing costs only the staging file; the download is repeated. A refused
   download (duration gate, unsupported file) leaves its source untouched for retry and creates no
   tagged copy. Library files are never touched by a failing download.

## Retags of files already in the library

The library file is the only copy of the audio, so it is not written in place. `analyze_and_retag_asset*`
and `embed_lyrics` stage `.burrata-retag-<uuid>.<ext>` next to the file, write tags there, fsync it
(`commit_staged_replacement`), then atomically rename over the original. The original is never
removed first; if anything fails the original is unchanged and only the scratch file is deleted. The
scratch file is removed on success (no tag change), failure and error alike;
`recover_retag_journals` deletes a partial scratch copy and its journal left by a crash.

## Leftovers from older versions or crashes

`preview_orphaned_retag_temps` / `remove_orphaned_retag_temps` (CLI `files leftovers`,
`files remove-leftovers`) report and delete, after user confirmation: old `.burrata-retag-*` copies
that duplicate a present file or a record whose file is gone, staging folders of completed jobs (and empty folders of failed or cancelled ones), and
the `.chapter-source-cache`. Copies younger than a day or named by a journal are never removed.
