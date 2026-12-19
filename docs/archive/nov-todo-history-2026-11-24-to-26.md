# November todo history (November 24–26)

Historical record. The checkboxes below describe the state at the time. See the [active plan](../nov-todo-plan.md) for current decisions.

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
- [~] Fix the Library tracks toolbar at narrow window widths: the current source uses the main-pane container width to reflow the controls, and narrow-width fixtures exist. Verify the final release with the sidebar collapsed and expanded and the queue panel open.
- [ ] On hold. Investigate the overlap in the upper Library header and tab strip reported in the November 27 desktop screenshot, around the back/forward and new-tab controls, Library title, and Tracks/Artists/Albums tabs. Reproduce at the reported roughly 960 px window width with the sidebar expanded. Verify clearance and focus indicators across nearby pane widths before closing the item.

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

## Follow-ups from review (2026-11-25)
- [ ] Rename Library "Works" → "Composers"; styled like Artists/Albums with the same filter/sort controls; composer page like an artist page with MusicBrainz/Spotify links; works by catalogue number; work page with recordings (complete vs partial). Remove composer chips.
- [ ] Classical pieces in Tracks/Albums: two-line work/movement display, composer separate; "Classical" filter.
- [ ] Bookmarks page: compact rows; filter, sort, group-by-track toggle.
- [ ] Works/Composers slow to load (e.g. returning from Bookmarks): pre-filter via search_text, cache parsed index.
- [ ] Matching engine: written map (matching-engine.md) and deeper study before a fragility audit; then audit a broad non-classical sample.
- [~] Flexible mode: same-release candidate with a one-sided "Live" tag or extra credited performer should play (BWV 1001 Live).
- [ ] Latency: cache verified Monochrome sources per recording; Bandcamp/SoundCloud searches in parallel; A/B a non-SABR yt-dlp client.
- [~] Search view slow to open: lazy SearchPanel chunk is compiled on demand by the dev server on first open after each launch (dev cache is per launch); release ships a prebuilt 76 KB chunk. To verify: time first open in the release build; instrument view switches if still slow.
- [~] Radio art generalised: resolver returns the best icon even when small (cache v3); ArtworkImage shows sources much smaller than their frame at ≤2× natural size, centred, instead of stretching; a failed artwork URL counts as missing so the fallback applies (radio → resolved station art). France Inter case: dead favicon (410) + 48 px icon.
- [~] Bookmarks failed for tracks without a detection source (Spotify/catalog/import): fall back to a hashed recording-ID key; stale error cleared on success.
- [x] Matching engine map written: matching-engine.md (top risk to fix first: classical PlainCaption path can loosen pop titles).

## Next round (agreed with user 2026-11-25)
### Latency
- [ ] Skip yt-dlp for a chosen YouTube candidate: verify from search metadata + InnerTube player data, stream via the direct visionos path; yt-dlp as fallback (~5 s).
- [ ] Spotify role/credit lookup in parallel with search instead of before it (~3.7 s).
- [ ] Verified source per recording: check why it didn't apply to the matched case; extend to Monochrome.
- [ ] Remaining provider searches in parallel; stop early on a strong candidate (~2 s).
- [ ] Residual 403-then-recover on matched YouTube starts (~0.9 s).
### Matching
- [ ] Fence classical title rules to classical requests (catalogue number or credited composer); negative pop-title tests (e.g. "In My Life" vs "Artist - My Life").
- [ ] Wide test corpus: many genres; every UI entry point (library, playlists, search results per source, Spotify/MusicBrainz/Discogs/Monochrome artist & album pages, radio song captures, history, imports, Subsonic/Jellyfin); cold vs warm (stream cached / verified source cached vs not); legacy rows. Frozen accept/reject decisions as regression cases; extend the held-out gate beyond 8 synthetic cases and through aliases/projections/pipeline.
- [ ] Flexible consistency without loosening: allow_different_lengths non-monotonic; unknown-length asymmetry; competing-version guard never runs in Flexible.
- [ ] Channel/uploader names not proof in Exact/Strict.
- [ ] Generalise provider-specific hacks (Traxsource rules, hard-coded credit fix); Monochrome resolver honours options + aliases.
- [ ] Version vocabulary: "(X Version)" catch-all; "live" beats "remix" ordering.
- [ ] Better pre-extraction ranking so 2 extraction attempts aren't wasted.
- [ ] Two user-facing matching modes: Strict (today's Balanced) and Flexible; Exact internal only; migrate Exact users to Strict. Default for new users: Flexible (user decision 2026-11-25).
### Legacy data
- [x] Audit (2026-11-25): import 1553 rows lack duration/credits/ISRC/catalog (1322 have no source URL: bare chart/text imports); lastfm 600 lack album/ISRC/credits (104 no duration); beatport 100 no duration; youtube 273 no duration; radio_song 43 no duration.
- [ ] Scope (user decision 2026-11-25): only tracks in user-created sidebar playlists (not remote-account-bound, not import-created): 26 playlists, 388 tracks; 93 missing duration (74 import, 15 radio_song, 3 beatport, 1 catalog), 301 missing structured credits.
- [ ] Background enrichment job for those rows: throttled, pausable (automatic-work controls), exact title+artist matches only via Spotify catalog identity (prepare_playback_catalog_identity), MusicBrainz, Bandcamp; fills duration/ISRC/album/credits as enrichment, never overwriting manual edits; progress reported.
- [ ] Prove it: cold playback sample of legacy rows before vs after enrichment; include legacy rows in the matching corpus.
- [x] Composers section (Works → Composers, composer/work pages, MusicBrainz/Spotify links), classical two-line rows + "Classical works only" filter, compact Bookmarks with sort/group, Works slow-load fix — implemented (frontend 1930 tests pass; storage.rs compile check pending in latency round).
- [ ] Queue erased when a different track is played (user report): split queue into "Next up" (Play next / Add to queue items, preserved) and context (the list played from, replaced). Undo on context replacement of a long queue. Needs per-entry origin in the native playback queue (playback.rs) + queue UI; after the latency round.

## MusicBrainz playback (agreed 2026-11-25)
- [x] MB recording → ISRC → Deezer public ISRC lookup (no account) for canonical distributor title/artist/album/duration; cache. (ISRC searched directly on YouTube found the right track for only 2/10 library ISRCs.)
- [x] YouTube search with Deezer metadata + YouTube Music album/position same-release check.
- [ ] AcoustID fingerprint verification for uncertain candidates only (~1–2 s once; cached; client-side rate limiter well under the published limit; backoff; skip gracefully when unavailable). Built-in application key embedded at build (build.rs: BURRATA_ACOUSTID_CLIENT_KEY env or git-ignored /env file; `connections::effective_acoustid_key` — user key overrides). Free tier is non-commercial.
- [ ] MusicBrainz-style normalisation rules from corpus failures (22/58 MB search failures).
- [ ] "Play anyway" for metadata-only mismatches; remember the choice per recording.
- [ ] Background pre-resolution of visible MusicBrainz search results.
- [~] AcoustID key plumbing written (build.rs + connections.rs helper + test); /env git-ignored. Compile + embed check pending.

## Status 2026-11-26 (commits 23586e2 … 39fe6dd)
Done and verified live: Composers/Bookmarks redesign; matched-playback latency (cold ~5–6 s → median cold ~1.3 s in the corpus sweep, warm ~0.55 s); Flexible same-release; Strict/Flexible modes (Flexible default); classical fence; 137-case regression corpus (0 differences) with live sweeps showing 0 regressions and cold failures 34 → 27/142; MusicBrainz round (Deezer ISRC crosswalk, YouTube Music album position, AcoustID fingerprint with built-in key — Kunzel confirmed and plays, Totem "-M-" fix); Play anyway (offered for metadata-only near misses, choose/clear verified); prepared MusicBrainz results reused (0.3 s vs 9.5 s); queue Next up + Undo + persistence; playlist enrichment (user playlists only; running, pausable); fast whole-word Search library results ("bach" 3.1 s → 0.29 s backend, no mid-word noise); MCP reach for queue/composers/bookmarks/settings targets; UI polish round.
Commit `5e73877` subsequently added the horizontal overflow cue for the Library tabs and fixed the Backup & restore card sizing with the queue panel open. `navigate_ui` still expects the full composer name. See the [active plan](../nov-todo-plan.md#musicbrainz-playback-failures) for the remaining MusicBrainz playback failures.
