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

## Stragglers

There is no cleanup tool or notice. Pipeline guarantees instead: a retag scratch file is removed on every
exit path, and `recover_retag_journals` runs at startup and deletes the partial scratch copy (and its
journal) of an interrupted retag automatically; a staged download is consumed by the in-place tag or
removed after publication. Copies left by older versions are removed by hand.

## Chapter downloads fetch a time range (branch 2)

A chapter download no longer fetches the whole source and keeps a copy of it for the next chapter. yt-dlp is given `--download-sections "*from-to"` for the span of the chosen chapters (padded 2 s each side, `chapter_download_range` in `acquisition.rs`), and the exact cut (`split_chapter`) is made on the partial file with the chapter times rebased to its start (`rebase_chapter`). Choosing every chapter, a Soulseek file or no chapter keeps the whole-file path. The `.chapter-source-cache` directory and its in-memory cache are removed; leftovers are deleted when the next download starts.
