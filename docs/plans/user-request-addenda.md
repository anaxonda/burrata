# Plan addition (doc-only, on `nav-identity`): the Downloads playlist (user report, 2026-11-30)

The **missing new downloads** half of this is already in the plan, at line 66: completed downloads aren't added to the ordered entries that the visible list uses. Earlier evidence showed 97 legacy memberships against 72 ordered entries. The user confirms it's still happening: the recent Rita Payés downloads aren't in the Downloads playlist.

Add the **new** half as a sub-bullet of that item (in Next item 3):
- [ ] **Entries whose files were deleted from disk.** The Downloads playlist still lists many tracks whose files have since been deleted. Required behaviour:
  - Before showing the playlist, and when files change, check each entry's local asset.
  - Mark entries whose file is gone as "Missing file", with Locate, Re-download and Remove actions.
  - Offer a one-step **"Remove missing"** bulk action, in the same spirit as the user's all-at-once preference.
  - Don't silently delete playlist rows. Never delete user data. Keep the library or track record, whose source identity enables re-download, separate from the file's presence.
  - Reconcile ordered entries and legacy memberships in the same pass. **Claude reviews the design first,** because this touches playlist data integrity.

Record only; no code now.

## Addendum (user report, 2026-11-30): legacy chapter playlists
A playlist "Gia Fu // Sueño Afro-Cubano (vinyl session) — Chapters (82b3247d)" holds one chapter track (*El Diapazón*), marked Missing file.

**What it is:** a *legacy* auto-created playlist from older chapter-download jobs. The suffix is the job ID prefix. Current code no longer creates these (`docs/chart-playlist-imports.md:831-833`; `storage.rs:18470` is only a test fixture). It only ever held the chapters selected in that job.

- [ ] Extend the Downloads missing-file handling to **legacy "— Chapters (…)" playlists**:
  - detect them;
  - mark the missing chapter files;
  - offer "Remove playlist" or "Re-download missing chapters" from the stored `provenance.chapter` (source URL and range);
  - never delete automatically.
- [ ] Any future downloaded-chapter list gets a clear name, such as "Downloaded chapters: <title>".

## Addendum 2 (user report, 2026-11-30, verified live by Claude): a chapter track plays the whole parent video, with wrong metadata
- **Track:** `chapter:youtube:G2SCdfq4ZvA:chapter-5-…`, "El Diapazón", `provenance.chapter.startSeconds=1556`, `endSeconds=1835` (279 s), `localAvailability: missing` (legacy job 82b3247d).
- **Observed (playback_state):** the native engine streams `youtube:G2SCdfq4ZvA` with duration 2804 s, starting at position 0. The player title and artist show "El Diapazón", while the "Chapter:" line tracks the parent video's chapters (Conjunto Gloria Latina, then Juan Formell…).
- [ ] **Playback correctness (basic functionality, high priority within item 3):** when a chapter track's local file is missing, or the track is played from its source, playback **must** apply the chapter range from `provenance.chapter` (start/end), via `playback_range`. Seek to the start, end at the end, and report a duration of `end-start`.
  - If the range can't be applied, show the **parent's** metadata (video title, uploader) rather than the chapter's, and never claim the chapter identity for out-of-range audio.
  - Derive a missing `playback_range` from `provenance.chapter` at load time, for legacy chapter rows.
  - **Fixture:** a chapter track with a missing asset plays only its range from the stream, and reports a duration of 279 s.
  - **Claude reviews the design**, because it touches playback acceptance.

## Addendum 3 (user, 2026-11-30): a playbar display toggle for chapters and detected tracks
**What exists today:** a "Playbar artwork options" ▧ dropdown in the player's right-hand controls (`App.svelte` ~10392). It appears only when detected-track artwork is available, and offers **Set artwork / Detected track artwork** (`detectedArtworkMode`). Fullscreen Now Playing has the same choice (`NowPlayingView.svelte:131`). There's **no title toggle**: the main line always shows the queued track's title and artist, and the "Chapter:" line shows the current source chapter.

- [ ] **Right-click the playbar cover art** to open one display menu. Keep the ▧ button for discoverability and keyboard access, opening the same menu. The menu holds:
  - **Title:** "Current chapter or detected track" vs "Full video or set". This controls the main title and artist line whenever the source is a long video or set with chapters or detected tracks.
  - **Artwork:** the existing Set / Detected track choice, moved into this menu.
  - The choice is remembered and applies to fullscreen Now Playing as well.
- **This doesn't replace the chapter-range playback bug fix (Addendum 2).** A chapter *track* must still play only its range.

## Addendum 4 (user report, 2026-11-30, investigated read-only by a Sonnet agent and confirmed by Claude): tracks whose downloads are gone fail to play
- **Case:** Lamomali, *Lamomali Totem*. Library rows `catalog:musicbrainz:…` were downloaded on 2026-10-22, and **the files no longer exist** (none under `~/Music`). `localAvailability: missing`, and each row keeps `provenance.acquisition` (for example `youtube:2OY1SiTm6Kc` for *Il neige à Bamako*).
- **Flow:**
  - `reconcile_stale_local_asset` (`playback_sources.rs:4042-4119`) drops the stale asset.
  - The track isn't pinned (`source_resolution_is_pinned`, `:5252`), so it gets a fresh provider search plus the strict identity check.
  - Candidates fail, for example *Bel ami*: someone else's SoundCloud upload with no artist metadata, 211 s against 228 s.
  - The toast reports "resolved audio source identity does not match this recording" (`:8094`). The working *Totem* is a different row, a Spotify stream that was never downloaded.
- [ ] **Use the recorded acquisition source first when the local file is gone.** Try `provenance.acquisition` (the exact source that was downloaded) as the first candidate. It still goes through the normal identity verification; it's never accepted blindly. **Claude writes the spec, because it touches playback acceptance.**
- [ ] **Honest failure message.** When the file is gone **and** no stream verifies, say so: "Your downloaded file is no longer on disk, and no matching online source was found", with **Re-download**, **Locate file** and **Choose a source** actions.
- [ ] **Replace the "Missing file" badge.** The user said: "it's not really useful to say 'missing file'". Show availability in terms of what will happen and what the user can do:
  - if the track can still stream, show nothing alarming; at most a subtle "Not on disk · streams" hint;
  - if it can't, show "Not available" with Re-download / Locate in the row menu;
  - offer a bulk "Re-download all not on disk" for an album or playlist.
  
  Keep this consistent with the Downloads playlist missing-entries item.

## Addendum 5 (Claude traced it, 2026-11-30): a correct Topic upload is rejected by the full identity check. **Supersedes the diagnosis in Addendum 4.**
- **Operation `native-be2a5ad4-…`** (*Bel ami*, Lamomali, catalog duration 228.001 s; the local file is gone).
- **YouTube candidate 1, `sgmPxoES4r8`:** `topicUploader: true`, `resolvedChannelIdPresent: true`, duration 228. `resolved_recording_assessment` gives **title agree, artists agree, runtime agree**, `extraPerformerCount: 4`, `missingPerformerCount: 0`. Yet `full_identity_check` returns **`ok: false, proofKind: none`**, with `candidateTitleArtistCreditPresent: false`.
- **Likely cause, to be confirmed in code:** the extra performers credited by YouTube (the Lamomali collective's members) are treated as a version or credit conflict, and the Topic and channel evidence isn't enough to prove identity without a title artist credit.
- **Impact:** catalog or downloaded tracks by collectives and full-band credits fail whenever they're streamed, for example after a download is deleted. The user's manual YouTube Music album pick works because the exact-selection path bypasses this check.
- [ ] **Fix (high-stakes; Claude writes the spec):** accept extra performers that are a superset of the catalog credit **when** all of these hold:
  - title, primary artist and runtime agree (±2 s);
  - the uploader is a Topic or official artist channel;
  - no version conflict.
  
  Keep rejecting when there's a runtime or version conflict. **Fixtures:** this exact trace (accept), a live or remix version with extra performers (reject), and a namesake (reject).
- [ ] **Also:** for catalog tracks with an **ISRC** (these rows have FR11Y25000x0…), try an ISRC-exact YouTube Music lookup before the free-text search.
- The Addendum 4 items (use the recorded acquisition source first, an honest message, replacing the "Missing file" badge) still stand.

### Addendum 5, confirmed in code (Claude, 2026-11-30)
**The rejection reason is `ParsingIncomplete`.** It is *not* the extra performers by themselves.
- In `recording_match.rs:5938-5960`, `uncertainty = facts.parsing_incomplete || …` sets the relationship to **Unresolved**, so the action becomes **Enrich**, never Accept, and `verify_with_playback_alias_context_traced` returns no proof. Without proof, `full_identity_check` reports `ok: false` (`playback_sources.rs` ~8019).
- `parsing_incomplete` (`recording_match.rs:5139`) is true when **any** request or candidate text couldn't be fully parsed, or when `identityMetadataUncertain`, or when `request_credit_source_uncertain` is set. The trace shows `identityMetadataUncertain: false`, so it was either a text that didn't parse completely, most likely the Topic upload's multi-artist credit line ("Lamomali · -M- · Toumani Diabaté · Sidiki Diabaté · Fatoumata Diawara"), or an uncertain catalog credit source.
- The four extra performers then also block the `catalog_annotation_gloss_identity` exception, which requires `extra_performers.is_empty()`.

**Spec direction (Claude writes it):** a Topic upload whose full extractor metadata agrees on title, primary artist and runtime (within 2 s), with a credit list that is a superset of the catalog's (the catalog's primary performer is present and nothing is missing), shouldn't be held at Unresolved just because a multi-artist credit line didn't parse completely.
- Add diagnostics that name *which* text was incomplete.
- Fixtures: this exact trace accepts; a live or remix version with extra performers rejects; a namesake rejects.

## Addendum 6 (Claude traced it, 2026-11-30): a downloaded track without a duration fails to start
- **Case:** *Mi Gente (Extended Mix)*, UNIBÄL, from the "Local downloads" playlist. The file is gone and the **library row has no duration**.
- **Trace, operation `8bb3a1d7`:**
  - **Pass 1, 0–8.8 s, no catalog duration** (`expectedDurationMissingOrInvalid: 20`): the correct SoundCloud upload (`cekuji/mi-gente-extended-mix`, 306.9 s; title, artist and version agree) reached only *probable* and was rejected.
  - **Pass 2, 8.8 s, catalog duration 306.885** obtained: the same upload **verified** at 9.1 s.
  - The operation was cancelled at 10.0 s, when the user started the next track. The earlier "Playback startup timed out" is consistent with the same slow path.
- [ ] **Keep the duration on downloaded or registered tracks.** When a download is registered, copy the file's duration into the library row, and fill it in for existing rows from their asset record.
- [ ] **Get the duration first.** Run the catalog or duration lookup *before* the first verification pass, not after a blind pass fails. That way the first pass can verify, and the startup budget isn't spent on a pass that can't succeed.
- **User note (2026-11-30):** "it could be an old track that didn't have duration saved." The fixes must cover legacy rows:
  - [ ] **Backfill from the asset record.** When a library row has no duration, fill it from its local asset record's stored duration, even if the file itself is gone (asset records keep it; for example a Lamomali asset kept 193.6 s). Do it in a one-time migration or backfill, plus on load for rows that are still missing it.
  - [ ] **Duration lookup before the first pass.** If neither the row nor an asset record has a duration, run the catalog duration lookup *before* the first verification pass, so no startup time is spent on a blind pass. Old entries never need re-downloading just to get a length.

## Addendum 7 (Claude-verified, 2026-11-30): an exact YouTube Music album track fails because the entry links to the music video
- **Case:** YouTube Music album *De Tu Casa a la Mía* (Uxía, Javier Ruibal). Track 1, catalog duration 235 s; trackId `youtube:kCaRsCZSlXQ`. Operation `29273b9c-…`.
- **Verified with `inspect_audio_source`:** `kCaRsCZSlXQ` is the **official music video** ("UXÍA & JAVIER RUIBAL – De tu casa a la mÍa", uploader *Uxía Oficial*), **274 s**.
- **Chain:**
  - the pinned direct path (visionos) fails at `explicit_youtube_metadata_matches` (`playback_sources.rs:5603`, fresh duration within 2 s) in 510 ms, with **no rejection event logged**;
  - the mweb extractor times out after 8.5 s;
  - unpinned YouTube finds 0 eligible candidates;
  - the SoundCloud candidate `uxia-music/de-tu-casa-a-la-mia` (234.3 s, gate accepted) fails extraction in 53 ms with category **unknown**;
  - the terminal message is "could not stream the selected YouTube Music upload" (`playback_failure.rs` ~100).
  
  Track 2 succeeded on the same path: 183 s against 184 s.
- [ ] **Exact YouTube Music selection with a length mismatch (Claude writes the spec, because it touches playback acceptance).** For an exact album selection, the video ID is the user's explicit choice:
  - prefer the album's audio-track counterpart, if the YouTube Music data provides one;
  - otherwise play the selected video, labelled with its real length ("music video version, 4:34");
  - never fail on length alone.
- [ ] Emit an explicit rejection event with the fresh and expected durations when `explicit_youtube_metadata_matches` fails.
- [ ] Investigate the instant SoundCloud extraction failure (53 ms, category unknown), and the 8.5 s mweb extraction timeout.
- [ ] Use an accurate terminal message for this case.
- **User decision (2026-11-30), binding:** "if it is in the official yt-music album it should be accepted." A track selected from an official YouTube Music album **is accepted** whatever the length mismatch with the catalog. Prefer the album's audio-track counterpart when one exists; otherwise play the linked video, labelled with its real length. This replaces the earlier "never fail on length alone" wording with an explicit accept rule.
- [ ] **A second false negative in the same attempt:** the fallback YouTube search returned the official **3:55 audio track** ("De Tu Casa a la Mía", album art, credited Uxía and Javier Ruibal; seen in the user's screenshot, result 6). Yet the operation reported `durationDeltaLe5s: 2, eligible: 0`. Find out why the candidate gate rejected an exact-length, correctly credited audio track. Add it as a fixture.

## Addendum 8 (Claude-verified, 2026-11-30): Track Info's "On this device" lists deleted files
- **Case:** *Pilentze Pee*, `spotify:1npXx6gwd9ZLUPHmjUo5cR`. Track Info shows **"On this device · 3 files"**, with FLAC details and "Use this file" or "Current" buttons. `list_track_files` returns three asset records, and **all three paths no longer exist** on disk (checked). Two share the hash `f9bf6e961831…`: the same audio recorded twice.
- **Contrast:** the track itself is correctly `localAvailability: missing`, and playback correctly streamed the official Topic upload.
- [ ] **Track Info "On this device" must check that files exist** (stat each path, cheaply, on open):
  - show only files that exist, under "On this device";
  - group the gone records separately as "Previously downloaded (no longer on disk)", with **Locate**, **Re-download** and **Remove record** actions; never "Use this file";
  - deduplicate records with the same hash and path family.
- [ ] Keep it consistent with the replacement for the "Missing file" badge and with the Downloads missing-entries handling, using one shared availability check.

## Addendum 9 (user, 2026-12-01)
- **Item 4, speed:** besides the ~1 s startup, measure and cut **in-app navigation latency**: view switches, opening artist, album and release pages, search-as-you-type, library tab and filter changes, queue and history.
  - Add timing marks per navigation (route start, first content, settled), collected via the automation bridge.
  - Set budgets: cached views ≤100 ms to first content; network-backed pages show cached or skeleton content in ≤150 ms.
  - Find the slow paths: large list rendering (virtualize), repeated IPC round-trips (batch), unmemoized derived state in `App.svelte`, synchronous storage queries on the UI path.
  - Pursue the gains even where they're uncertain; report the before and after numbers.
- **6b crate split:** step-by-step. Analysis first (module dependency graph, cycles, an estimate from CI timings), then extract `burrata-core` (matching) and measure, then continue one crate per gated step.
- **Item 5 decisions:**
  - ownership = the same recording by evidence (ISRC, MBID or a verified match), regardless of source or edition; albums show "N of M owned";
  - the local copy plays first unless the user explicitly chose a source;
  - album downloads skip owned tracks by default, with "Download anyway".
  - Before building anything, check which of these already exist.
- **Release:** a public release plus a local install of the latest version, only after the whole plan (engineering included) is complete. Pre-approved.
- **Order confirmed (user, 2026-12-01):**
  - Item 4 comes before the 6b crate split.
  - The `App.svelte` code split is done inside item 4.
  - The crate-split **analysis** (read-only) runs during item 4. The code moves come after item 4.
  - The 6a API items can slot in anywhere.
- **Item 5 audit (Codex, `.cache/codex-item5-audit-20261201.md`).** Item 5 is reduced to the gaps:
  1. Cross-provider ownership is partial. `storage_local_matches.rs` exists but is used only by artist playback; extend it to search, release and playlist views.
  2. "N of M owned" on album and edition cards is missing.
  3. Local-first playback is mostly done; close the cross-provider coverage gaps.
  4. Skipping owned tracks on album download is missing: a preflight in the `App.svelte` release-download loop, plus "Download anyway".
  5. Evidence-based local grouping in search is partial.
- **6b crate split (Codex's analysis, `.cache/codex-crate-split-analysis-20261201.md`).** It's heavily entangled (hundreds of backward edges, 28 Tauri modules), and the CI saving is estimated at 0–44 s against a 306 s native step. **Recommendation: shelve it until the server work resumes** (the user's decision is pending). Linux Checks parallelization was added instead (Codex Task 3b).
- **6b crate split, kept (user, 2026-12-01).**
  - **When:** after item 4 and the 6a API items, in a freeze window where it's the only active branch.
  - **Order:** `burrata-core` (matching and policy) first, made locally testable; then outward, with the full suite green after each step.
  - **Speed-ups:**
    - a local `cargo check --tests` gate before every push (trial running);
    - pure moves with `pub use` re-exports first, inversions as separate small steps;
    - two agents on separate crates once `core` is out;
    - mold for the CI test jobs only.
  - The release slips about 1–2 days as a result.

## Addendum 10: live-check results on installed main 0a049bb (2026-12-01)
- ✅ **El Diapazón:** plays only its chapter (279 s, not 2804 s).
- ✅ **Pilentze Pee:** plays from the Topic upload despite the deleted download.
- ✅ **De Tu Casa a la Mía:** plays the official audio `BLgl1Ci6CTI` (234 s) in 5.8 s, an exact accept (S1 and S3 confirmed).
- ❌ **Bel ami:** the S8 candidate-order bug (spec `.cache/claude-spec-playback-s8-candidate-order-20261201.md`; agy).
- ⚠️ **Mi Gente (Extended Mix), UNIBĀL** (`beatport:30573340`, file missing, row duration 307 s from the asset):
  - **It plays,** from SoundCloud `2412472458`, but **first audio came at 28.4 s, past the 20 s startup budget.** The first request reported "superseded", and recovery then retried with trigger `source_resolution`. Extraction took only about 3 s.
  - **Item 4 follow-up (agy, after S8):** find where the other ~24 s went (the S4 recorded-acquisition attempt? Beatport? the supersede and recovery path?). Make a missing-download replay start within budget.
  - **Also review the confidence:** the accepted SoundCloud candidate is `low` confidence (0.70, `metadataOnly`, with 0% artist-token match in the title). That's acceptable at Flexible, but check that the uploader or metadata artist matched.

## Addendum 11 (user, 2026-12-01): a collapsible left sidebar at any width
- Today the sidebar collapses to an icon rail only when the viewport is narrow (screenshot: rail with ≡, search and library icons).
- **Required:** let the user **collapse the full sidebar to that same icon rail at any window width, and expand it again.**
  - Use the existing ≡ button in the rail, plus a collapse button or chevron in the expanded sidebar.
  - **Keyboard:** Ctrl+B (and Cmd+B on macOS).
  - **The state persists** (frontend preference, kept by backup and restore). Automatic narrow-viewport collapse still applies, but the user's explicit choice wins when the window is wide.
  - Animate with transform or width only. Content reflows without jank, there's no layout shift in the player bar, and focus moves sensibly with correct aria-expanded/aria-controls.
- **Owner:** agy, together with the item 4 frontend `App.svelte` work (it's the shell layout). Fixtures cover a wide-window collapse and expand, persistence across reload, narrow auto-collapse, keyboard shortcut and accessibility.
- **Order revision (user, 2026-12-01):** the crate split starts once the in-flight Rust branches are merged (a Rust-only freeze). Frontend work runs in parallel. Item 4's Rust part is already done (backend speed, in integration-2).

## Addendum 12: Mi Gente 28 s start, diagnosis and fix (2026-12-01; codex4, approved)
- **Cause:**
  - the initial startup used nearly the whole 20 s window;
  - a startup "source rescue" then granted a **fresh 10 s window** (`playback.rs` `restart_deadline`) instead of using the original deadline;
  - the rescue's new generation was also reported to the automation waiter as **"superseded"**, because the rescue doesn't count as a recovery.
  - The S4 recorded-acquisition attempt (a cap of min(6 s, a third of the remaining time)) and a possible late Beatport refresh add seconds, but don't explain the ~25 s outside extraction.
- **Fix (in progress, codex4, branch `codex4-mi-gente`):**
  1. **One absolute first-audio deadline** carried from the play through the resolver, rescue and decoder. For missing-download automatic playback, **reserve part of the window for an alternate provider** and hand off early when the primary stalls. Explicit sources and post-first-audio recovery are unchanged.
  2. **The rescue is an owned restart of the same operation**, so the original waiter gets the real first-audio or terminal receipt, never a false "superseded". A genuine new play still supersedes.
  3. **S4 is tried at most once per operation**, using a per-operation marker, and keeps its sub-budget. Beatport refresh happens only when it can still help within the budget.
  4. **Phase timestamps** per operation and generation: preflight, S4, searches, catalog refresh, extraction, verification, source ready, rescue, first PCM.
  5. **Matching policy is unchanged.** For the low-confidence SoundCloud accept, record the evidence origin (uploader versus structured credit) in the sanitized receipt, as diagnostics only.
- **Fixtures:**
  - an offline Mi Gente case (deleted file, 307 s asset duration, a stalled first source, then SoundCloud with ~3 s extraction) → **first PCM within the original 20 s**;
  - all sources stalled → one deadline result, with no fresh window and no late audio;
  - a real rescue transition → no false "superseded", while a genuine new play still supersedes.
- **Acceptance:** a live re-check of Mi Gente on the installed app, with first audio well under 20 s.
