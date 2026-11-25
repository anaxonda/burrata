# November todo: working checklist

Source: `nov-todo` plus items raised while working on it (2026-11-24). Status: [ ] open, [~] in progress, [x] done and verified in the running app.

## Library performance
- [~] Library track search CPU spike (multi-second → ~0.2–0.4 s per page with optimized SQLite in a debug build; release expected lower) / multi-second "beatles" delay: debounce (done), persisted `search_text` + backfill (done), covering index `catalog_listings_library_cover`, search fallback via rowid subquery, ID-only page sorting (written, not yet built). Target <100 ms per request on the real library copy.
- [~] Artists/albums first load ~10 s (written: serve previous projection + background rebuild worker + `library-entities-refreshed` event) after any library change: `storage_library::refresh` rebuilds the whole projection inside the request while holding the single DB lock. Rebuild in the background, serve the previous projection, don't block other requests.
- [~] `library_stats` 7 s: replaced full load with COUNT queries (written, not built).
- [~] Hide duplicates option in library: written (persisted `dup_key`/`dup_pref`, `hideLibraryDuplicates` setting, toolbar toggle); not built.

## Playback reliability
- [x] YouTube extraction broken by YouTube player `b485e332` for yt-dlp ≤ 2026.10.26 (challenge solving fails → "Audio source access was denied"). Fixed by updating through the app (user pressed Update; 2026.11.23 extracts without challenge warnings; Tiny Desk plays).
- [~] Show a helpful "update yt-dlp" message (written in `safe_extractor_error`; toast action button pending) when a failure is likely caused by an outdated extractor (challenge-solving failure and an update is available).
- [~] MCP tools: get_youtube_support_status, check_youtube_support_update, update_youtube_support, list_library_entities (written, not built).
- [ ] Failure before first audio skips instead of trying the next source (`recover_failure` → `failed_track_skip`); Monochrome timeout classified Global scope blocks fallback; "access denied" text rewritten before `should_retry_same_candidate` sees it; primary error returns before fallback starts.
- [ ] Mid-stream failure of long YouTube videos (Will Liverman Tiny Desk, `youtube:_l1DbqVacBc`): refresh the same video and resume at position instead of skipping.
- [ ] Candidate-search timeouts (SoundCloud 15–20 s) consume the 20 s startup budget.
- [ ] Spotify 429 surfaces as "Track not found".
- [ ] Monochrome catalog tracks never use Monochrome audio; release-level artist list used as track artist (`parse_monochrome_release_tracks`).
- [ ] Blackbird: `import:` row with null duration fails while the `lastfm:` row plays.

## Classical
- [ ] Spotify classical matching: Spotify credits composer + performers with no roles; treat a credit matching the catalogue-implied composer (BWV→Bach, K/KV→Mozart, RV→Vivaldi, HWV→Handel, …) as composer, not a required performer.
- [ ] Title gate rejects correct classical uploads (e.g. "BWV 846" vs "BWV 846/1", composer-prefixed titles).
- [ ] Works view: three tiers (MusicBrainz work ID, file tags, title-recognised by composer + catalogue number); composer → works browsing; work page with performances; two-line work/movement rows; composer separate from performers.
- [ ] Subsonic: parse OpenSubsonic `contributors` / `displayComposer` (composer roles), ignored today.
- [ ] "It Is What It Is (Losing Dub)" — The Bug / YL Hooi: no album membership (Bandcamp capture has album only in `importMetadata`; joined "A / B" credit not split).

## UI
- [ ] Monochrome discography: text visible above the sticky bar (CSS written, verify).
- [~] Radio: higher-resolution station icon as full-screen cover when no track is known.
- [~] Seek-bar bookmarks (right-click to add at current time; name, rename, notes; shown on seek bar) + library filter showing bookmarks and notes.
- [~] Open Spotify web links in Burrata from the OS (argv on first launch + tauri-plugin-single-instance hand-off; opt-out BURRATA_MULTI_INSTANCE=1 for isolated/smoke launches) (single-instance + argv/deep link; paste already works).
- [~] Settings cleanup (implementation agent running from the audit proposal): hide engineering knobs, merge related settings, one-line copy with details on demand, consistent row layout, reorganise Connections (screenshot audit + proposal first).
- [~] Long multi-composer credits: show first credits + "+N more".
- [~] Skip notices in plain language with "Try another source" / "Details".
- [ ] Library toolbar grouping as filters grow.

## Added to nov-todo later
- [~] Toast messages: never auto-dismissed (`expiry` was unused). Written: transient notices dismiss after 6–12 s (held on hover/focus), stack floats above the player instead of pushing content.
- [~] App startup time: installed 0.1.65 = 7.8 s to interactive (backend 0.31 s). Root cause: synchronous get_restore_work_policy loaded the whole library on the main thread to count radio-song preparation; fixed (async + radio songs only). Debug build 10.2 s → 3.3 s. Remaining: other sync commands waiting on the store lock (agent converting to async).
- [~] Fetch correct cover art when a track is playing and has no art (src/lib/playing-cover.ts).
- [~] Playing from track lists / search results: answered — search plays one track unless "Play remaining loaded search results" is checked (off by default, remembered); library/playlist/history lists continue through the displayed list. TODO: make the search option more visible near results.
- [ ] Optimise playback latency for every supported source; make the matching engine less fragile.

## Added to nov-todo (second batch)
- [ ] Latency research: what stream/candidate info is cached and reusable (playback agent; persist verified candidate per recording, reuse format lists until expiry).
- [~] Sidebar: hide online sources (Spotify, YouTube, Traxsource, …) unless a playlist was imported from them or the user is signed in; README lists supported sources (UI agent).
- [ ] Classical: randomized cross-composer playback sample from MusicBrainz, Spotify, YouTube, Monochrome should play (classical agent + post-build test run).
- [ ] "Jupiter (The Planets)" — LSO/Previn: "Playback candidate search timed out; soundcloud: search timed out" (playback agent, per-provider budgets).
- [~] Search option label "Continue with next results" is confusing → clearer "queue the rest of the results" wording (UI agent).
- [ ] Monochrome album "'Allegro' – Berlin Philharmoniker plays Bach, Beethoven & Mozart" (2025, 80 tracks) won't play (playback agent, Monochrome per-track artists + direct audio).
- [~] Hide duplicates "doesn't work": the running dev app still has the old backend (frontend hot-reloads); recheck after the build.
- [~] AI summary quality: prompt rewritten to never announce the item type and to cover the work, performers and recording (composition date/context, performers, recording date/place, reception); web search uses raised to 3; summary cache version bumped 5→6 so old summaries regenerate.
- [~] Radio station page shows stale "last identified track" long after (UI agent: only current, or "identified N h ago" then hide).
- [~] Radio "Edit stream URL" / "Remove station" into a "…" menu (UI agent).

- [~] Bookmarks in backup/restore: `track_bookmarks` TableSpec + restore loop remapping recording IDs (not built).

## Status after verification (2026-11-25)
- Verified live: hide duplicates, bookmarks tab, Works tab, sidebar source hiding, radio "Paused" label, settings layout, yt-dlp update via the app, Tiny Desk 5 min + seek, MusicBrainz Clair de lune / Eine kleine Nachtmusik / Hallelujah, Spotify Bach Inventions 1–2 and Brandenburg 1, YouTube classical sample (5/5), Monochrome-ID sample (4/4 via YouTube; Monochrome is disabled in the user's Play-from list).
- Startup: setup ~0.94 s with no main-thread stalls >100 ms (debug); shell interactive 2.2–3.5 s (debug), limited by ~1 s store-lock holds in track_page_rows.
- Open: Spotify "BWV 1001 … – Live" (Schneider) is rejected because Spotify's title has "- Live" and the YouTube upload credits an extra performer; accepting it needs a new same-release proof (policy decision).
- Open: blank webview seen once during a run while another agent hot-reloaded App.svelte; not reproduced since.

## Release-build measurements (2026-11-25, user profile)
- Launch → frontend mounted: 3.3 s (installed 0.1.65: 7.8 s); shell interactive 1.9 s; backend setup 0.15 s.
- Library page "beatles" 200 rows ≈ 0.23 s (1 row ≈ 0.13 s); no filter 200 rows ≈ 0.35 s; artists/albums 30–40 ms warm.
- Verified live after fixes: Spotify link hand-off to the running app (single instance), full-screen radio art (Radio Nova high-res logo), seek-bar bookmark marker, floating playback error toast (persists with Retry by design; transient notices auto-dismiss).
- Blank window: only seen while another agent hot-reloaded App.svelte in the dev server; not reproduced in 8+ relaunches or the bundled release build.
