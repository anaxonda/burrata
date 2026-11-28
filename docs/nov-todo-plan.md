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
- [ ] Fix the Library tracks toolbar at narrow window widths: wrap or reflow the filter, Hide duplicates, Sources, sort, direction, Filters, and count controls so they remain readable and usable without overlapping or clipping. Verify with the sidebar collapsed and expanded.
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
- [ ] Matching engine: written map (docs/matching-engine.md) and deeper study before a fragility audit; then audit a broad non-classical sample.
- [~] Flexible mode: same-release candidate with a one-sided "Live" tag or extra credited performer should play (BWV 1001 Live).
- [ ] Latency: cache verified Monochrome sources per recording; Bandcamp/SoundCloud searches in parallel; A/B a non-SABR yt-dlp client.
- [~] Search view slow to open: lazy SearchPanel chunk is compiled on demand by the dev server on first open after each launch (dev cache is per launch); release ships a prebuilt 76 KB chunk. To verify: time first open in the release build; instrument view switches if still slow.
- [~] Radio art generalised: resolver returns the best icon even when small (cache v3); ArtworkImage shows sources much smaller than their frame at ≤2× natural size, centred, instead of stretching; a failed artwork URL counts as missing so the fallback applies (radio → resolved station art). France Inter case: dead favicon (410) + 48 px icon.
- [~] Bookmarks failed for tracks without a detection source (Spotify/catalog/import): fall back to a hashed recording-ID key; stale error cleared on success.
- [x] Matching engine map written: docs/matching-engine.md (top risk to fix first: classical PlainCaption path can loosen pop titles).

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
Commit `5e73877` subsequently added the horizontal overflow cue for the Library tabs and fixed the Backup & restore card sizing with the queue panel open. `navigate_ui` still expects the full composer name. See the takeover notes below for the remaining MusicBrainz playback failures.

## Planned Search improvements (2026-11-26)
MusicBrainz remains the public catalog for works, credits, and recording identity. Public search and lookup require no user account or API key and are subject to the [MusicBrainz API limits](https://musicbrainz.org/doc/MusicBrainz_API/Rate_Limiting).

### Agreed implementation round

| Workstream | Deliverable | Parallel assignment |
| --- | --- | --- |
| Shared catalog identity | Reuse verified links across Search, artists, albums, discography, and track lists. Resolve exact URLs first and verify promising unmatched candidates in the background. Preserve namesakes, aliases, joint credits, performances, and editions. Keep verified links with their evidence and let transient failures retry. | Terra catalog identity |
| Merged Search | Give Merged catalogs a separate remembered toggle. Preserve provider selections, rank across providers, keep visible rows stable as providers respond, and preserve focus and scroll. Put sources and editions in the existing “…” menu. | Terra Search UI |
| Shared artist navigation | Open the shared view by default from Search and artist credits, including Library. Load verified catalogs independently of Search's provider selection and preserve the current tab, scroll, focus, and playback as they arrive. Offer provider filters and “Open in,” “Find on,” and “Show merged artist” in the artist menu. | Terra artist UI |
| Top Tracks | Show YouTube Music first where available. Offer Spotify and Last.fm in the source dropdown, with an available source as fallback. Load the initial shelf promptly, paginate on demand, and preserve exact video IDs for playback. | Terra YouTube Music data, integrated by artist UI |
| Lidarr metadata | Make Lidarr the default for supported MusicBrainz-backed searches and lookups. Apply inline links where available and bound the wait. Use direct MusicBrainz as fallback for unavailable or incomplete results and unsupported fields. Preserve MusicBrainz identities. | Terra metadata backend |
| Provider coverage | Keep YouTube and YouTube Music separately selectable. Verify Official Artist Channel and Topic associations. Check Bandcamp storefronts, SoundCloud profiles and uploads, and Monochrome-to-Tidal IDs. Include Hermanos Gutiérrez, BLACKPINK, Djrum, and Björk in the test set. | Terra catalog identity and metadata backend |
| Playback verification | Enrich sparse Last.fm tracks and verify *Tres Hermanos* against the official 3:21 album audio. Prefer verified local copies and exact recordings. Preserve opt-in alternate edition handling and measure cold, prepared, and repeat playback. | Terra playback |
| Tubifarry research and trial | Compare Burrata's current planner with a bounded artist-plus-album fallback using a distinctive track or release year and the candidate's own album link. Test edition-stripped and Soulseek query variants separately. Compare recoveries, wrong editions, extra requests, and time to an exact match. | Terra research, integrated by playback if the trial supports it |
| UI follow-ups | Fix the narrow Library toolbar and expanded Now Playing artwork. Add the planned true fullscreen mode with hover controls and Escape. | Terra UI after Search or artist work, with separate file ownership |
| Qualification | Test Search, artist, and album journeys with delayed and unavailable providers, saved-library badges, local playback, and wrong-identity controls. Measure first results, verified merge, correct artist navigation, and first audio separately. Rerun the playback corpus and qualify a release build. | Codex integration and Luna testing |
| Separate backlog | Expand public iTunes Search beyond tracks in its own round. Signed-in Apple Music remains on hold. Continue BrainzMash investigation when access can be verified. | Separate follow-ups |

Agree on the identity and route interfaces before parallel edits. Give Search and artist UI one owner each. Run Lidarr and Tubifarry work independently of UI integration, using shared fixtures for provider outages and ambiguous identities. Integrate and run targeted tests before the release build.

### Reconciliation and implementation guardrails

- [x] Reconcile the committed branch and captured worktree with the published v0.1.65 history in an isolated checkout. The local `codex/reconciled-v0.1.65` branch contains both histories and the captured changes. Native Cargo check, frontend diagnostics, 180 focused frontend tests, 145 extension tests, and 12 MCP tests passed.
- [ ] Before release, qualify the reconciled build with the playback corpus and live Search, artist, and album journeys. Set the next release version.
- [x] Check release CI's AcoustID secret scope. The authenticated GitHub Actions secret-name list for `anaxonda/burrata` did not contain `BURRATA_ACOUSTID_CLIENT_KEY` on November 27. The repository is user-owned and the release workflow uses no environment secret scope. A release built in CI currently falls back to user-supplied AcoustID keys. A local build can use the existing git-ignored application-key configuration.
- [ ] Keep independent stable row IDs during progressive grouping and ranking. Test two groups joining with selection or focus on one of the rows, along with source picker preference migration and scroll preservation.
- [ ] Resolve verified catalog links in both directions. For entry from a provider-specific artist, try exact provider links and cached mappings before a bounded lookup for a MusicBrainz or other linked identity. Keep distinct Monochrome and Tidal IDs in separate namespaces unless an exact mapping has been verified.
- [ ] Read album and valid recording MBID from Last.fm track details when available and preserve user edits. Corroborate the evidence before using it for playback. Cover sparse responses without a usable duration.
- [ ] Distinguish automatic playback routing from an explicit source choice. If an automatically chosen YouTube Music video fails, try another verified source for the same recording. For an explicit source choice, offer “Try another source.” Test unavailable and restricted videos, local copies, and edition fences.
- [ ] Bound Lidarr response bytes and time before parsing or forwarding large discographies. Route recording search and missing ISRC or track-level relationship fields to direct MusicBrainz. Test Bach-sized responses and fallback while other catalogs continue loading.
- [ ] Use the actual Library pane width for toolbar layout and verify with sidebar and auxiliary panel combinations. Use faster builds for iteration and the production release profile for final latency measurements.
- [ ] Reconcile stale checklist statuses with code and live evidence before release. Distinguish implemented changes from verified behavior and retain historical measurements. Keep shared iTunes HTTP client, storefront and backoff work with the iTunes follow-up. Bound any expanded playback metadata crosswalks and measure their useful recoveries.

- [~] Keep remembered per-source selection and add separate Deezer and public iTunes Search sources. Implemented as track catalogs on the working branch. iTunes Search currently uses the US storefront. Deezer supplies missing details on demand when a result is played.
- [ ] Expand public iTunes Search beyond tracks to all applicable music entity types, including artists and albums, with artist and release browsing where the public API supports it. User requested planning only on 2026-11-27.
- [ ] Playback for any catalog row uses the best-aligned metadata behind the scenes (Deezer/Monochrome/iTunes crosswalk), MusicBrainz stays the anchor for classical/credits/fingerprint verification.
- [~] Use the official Lidarr metadata API first for supported MusicBrainz-backed search and artist/release lookups. Prefer cached verified links, apply exact provider URLs returned in search results immediately, and fall back to direct MusicBrainz for timeouts, unavailable responses, or fields Lidarr does not provide. Bound the Lidarr wait so it cannot stall other catalogs. Preserve MusicBrainz IDs and edition distinctions. Verify usage requirements, freshness, coverage, and response sizes. Evaluate BrainzMash separately once access is understood.
- Notes: Spotify search needs OAuth (user sign-in or app client credentials) — not a no-account option. Apple Music API has ISRC but needs a paid Apple developer token; the public iTunes Search API has no ISRC. Discogs search needs a token.
- [ ] **Signed-in Apple Music provider (on hold):** Add an optional Apple Music connection alongside Spotify and YouTube. Let users select Apple Music in Search, use catalog metadata such as ISRC for matching, and browse, import, and refresh their personal library and playlists. Validate the supported authentication flow, subscription requirements, and classical metadata coverage before implementation. Play Apple Music results through Burrata's existing source matching, with direct Apple Music playback out of scope. Any later playlist write-back requires review.

Public iTunes Search is separate from signed-in Apple Music. Burrata also uses Deezer track search in playlist enrichment and a cached Deezer ISRC lookup in playback.

Signed-in Apple Music has two open prerequisites. Burrata needs an Apple Developer team and a developer-token setup that keeps the private signing key off users' devices. The cross-platform MusicKit authorization flow also needs qualification before it can be exposed in Connections. Confirm Apple permits the proposed reuse of Apple catalog metadata to match audio from other providers before using it that way. Authorized library and playlist browsing can be evaluated separately. [Apple developer tokens](https://developer.apple.com/documentation/applemusicapi/generating-developer-tokens) · [User authorization](https://developer.apple.com/documentation/applemusicapi/user-authentication-for-musickit) · [Apple program agreement](https://developer.apple.com/support/terms/apple-developer-program-license-agreement/)

- [x] **Merged global Search.** "All catalogs (merged)" is optional and remembers the selected sources. Enabled public catalogs participate initially. Connected sources can be added in the picker. Results appear as their sources respond. Typed URLs, release groups, and corroborated ISRCs group results within their own types. The row can display MusicBrainz metadata and play a verified local, YouTube Music, or Monochrome variant from the group. Each source remains selectable. See the [shared Search and discography design](playback-matching-research-2026-11-26.md#merged-global-search-and-shared-identities).
- [ ] **Improve merged Search, artist pages, and discography together.** Share verified artist, release family, edition, and recording identities across Search, artist navigation, album cards, and track lists. Rank merged Search results across providers as pages arrive. Use accent-insensitive names and aliases to rank and shortlist candidates. Verify identities through explicit links or bounded background checks with corroborated primary credits, then cache the evidence. Preserve namesakes, aliases, ensembles, distinct performances, and edition choices. Test multiple valid IDs from the same provider so arrival order cannot pick the artist identity.
- [ ] Open the shared artist page by default from every artist entry point, including single-source Search and album and track credits. Show the page immediately with available content, then add verified catalogs as they resolve. Keep provider and edition filters and exact playback choices available. Global Search merging remains a separate mode.
- [ ] Move the artist header's “Find on Spotify” button into the existing “…” menu. Offer “Open in” for verified provider profiles and “Find on” for supported provider searches when no verified link exists. On a provider-specific artist page, include “Show merged artist” in the same menu to return to the default shared view for that artist. Keep provider-specific browsing available from the shared view.
- [ ] Put merged-result sources and editions in an expandable section of the existing “…” menu, rather than a disclosure row beneath every item. Preserve source and edition selection, including explicit playback choices for tracks.
- [ ] Keep merged Search rows stable while sources load. Update a visible row in place when another provider joins it, preserve focus and scroll position, and test with deliberately delayed provider responses.
- [x] Fix merged Search results failing to queue. The actual Queue results button queued 174 tracks in order in the earlier isolated desktop build. On the optimized follow-up, playing “Truck Drivin' Man” from merged `buck owens` Search with continuation enabled loaded 175 queue entries. When it reached the end, the native player advanced to the next displayed result, “My Last Chance with You,” at queue index 54.
- [x] Move “Merged catalogs” out of the Sources picker into a separate button or toggle for the merged Search mode. Keep the Sources picker limited to actual catalog providers, and retain the user's provider selections and mode preference.
- [ ] Make artist names clickable throughout Search results, including merged album rows such as Hermanos Gutiérrez. Open the appropriate shared artist page using the available provider identity, with a sensible artist search fallback where no identity is available.

- [x] **YouTube Music artist and album browsing.** The public catalog supports artist, album, and track Search, along with artist discography and ordered release tracks. A track opens its exact video ID after checking for a verified local copy. See the [YouTube Music research](playback-matching-research-2026-11-26.md#youtube-music-as-a-separate-catalog).
- [ ] Keep YouTube Music and regular YouTube as separate selectable sources with their own result types and IDs. Use explicit MusicBrainz YouTube Music artist relationships when available. Treat an Official Artist Channel and a YouTube Music Topic artist as distinct IDs and link them on the shared artist page only after verifying the association.
- [~] Default the shared artist page's Top Tracks to YouTube Music when available. Give the shelf a source dropdown for YouTube Music, Spotify, and Last.fm where available, with an available source shown if YouTube Music has no results. Show the initial YouTube Music shelf promptly, follow the Top songs link and its continuations on demand, and preserve exact video IDs for direct playback.
- [~] Fix verification for sparse Last.fm Top Tracks rows. The corroborated ISRC bridge and guard tests pass. Use the artist identity to look up corroborating album, runtime, featured credits, and recording identifiers where available. For the regression case, confirm that “Tres Hermanos” by Hermanos Gutiérrez resolves to the official 3:21 album audio featuring Dan Auerbach from *El Bueno Y El Malo* (`2bLn6K3v7SU`). Keep the 3:32 music video and remixes distinct, and verify that ambiguous matches still require review. Reuse verified YouTube Music video IDs for direct playback when available.
- [x] **Shared artist discography.** The artist page loads linked catalogs independently. The same grouping logic as Search uses MusicBrainz URL relations and release group membership. The source filter and edition picker keep each track list accessible. Unlinked artist identities and editions stay visible as separate results. See the [combined discography design](playback-matching-research-2026-11-26.md#combined-artist-discography-design).

The catalog views use explicit artist and release links. A matching title nominates a candidate for bounded background verification. Shared discography can verify a unique candidate from linked artists by comparing complete ordered track lists, durations, and version markers. YouTube Music often lacks ISRC data, so verified cross-catalog starting points cover only part of its results. Signed-in Apple Music stays on hold.

- [ ] Qualify more public artist and release links across platforms, including same-name artists, separate live dates, and the 1955 and 1981 Bach recordings. Measure duplicates grouped and distinct editions kept visible.
- [ ] Include Bandcamp, SoundCloud, and Monochrome in shared identity and playback checks. Test MusicBrainz and Lidarr artist URL relationships against actual provider results. Use Djrum to exercise Bandcamp artist URLs, SoundCloud profiles, and Tidal artist links. Keep Bandcamp label storefronts and SoundCloud label, uploader, remix, and DJ-set results distinct from the credited artist and recording. Verify whether Monochrome IDs map to Tidal IDs before joining, including the Hermanos Gutiérrez mismatch. Check Search, shared artist navigation, and playable variants.
- [ ] Resolve the Hermanos Gutiérrez shared-discography gap. The MusicBrainz digital release and YouTube Music album have the same 10 tracks in order and durations differ by one second each. The MusicBrainz release links Bandcamp but has no Spotify or YouTube Music album URL, and its artist links a different official YouTube channel from YouTube Music’s artist channel. Verify Spotify’s album track list, then use corroborated release and artist evidence to group the album while retaining the same-titled single separately.
- [ ] Benchmark cold and prepared playback across multiple verified releases, and run the historical failure retest on this build. A single fast result does not establish aggregate latency.
- [ ] Qualify the same user journeys through Search, artist pages, and albums. Measure time to the correct artist and first audio separately, and record wrong-artist and wrong-edition starts. Include slow and unavailable providers and a saved recording that should play its local copy. Verify that saved tracks have the existing library checkmark wherever these flows expose library membership.
- [~] Trial Tubifarry-inspired candidate discovery where it adds to Burrata's existing planner. Start with exact artist and album, then try a bounded fallback using a distinctive track or release year and the candidate's own album link. Preserve edition data for verification. Test edition-stripped variants and special Soulseek query rules separately against time to an exact match, recoveries, and wrong-edition candidates. See the [Tubifarry research](playback-matching-research-2026-11-26.md#tubifarry-comparison-2026-11-27).

### Shared catalog follow-up implementation

The follow-up is on `codex/merged-catalog-plan`, based on `codex/reconciled-v0.1.65`. The Search toggle and preference migration, provider menus, shared artist routes, Top Tracks selector and continuation, Lidarr routing, Search queue order, library badges, pane-width toolbar, and Now Playing changes are in the implementation branch. The measurements in the next section still describe the earlier build.

The artist crosswalk uses exact MusicBrainz URL relationships and verifies a linked official YouTube channel through its YouTube Music artist header before adding the typed music artist ID. Hermanos Gutiérrez's official channel `UC-XWcJGMTGq9Id_qGeSHA9A` points to `UC80iwcArxltADbfXSS9oGCQ` in the header. The same check connects BLACKPINK's `UCOmHUn--16B90oW2L6FRR3A` and `UCkbbMCA40i18i7UdjayMPAg`. Shared discography can also compare complete ordered track lists of unique same-title candidates from linked artists. It keeps the underlying provider editions available.

For Hermanos Gutiérrez, the MusicBrainz artist page and the captured Lidarr response list Spotify `73mSg0dykFyhvU96tb5xQV`, the artist's Bandcamp storefront, the official YouTube channel, and Tidal `9835680`. Neither lists a SoundCloud profile. The Tidal URL alone does not establish a Monochrome match. The optimized desktop build's live Search placed the official Bandcamp, Discogs, YouTube Music, and MusicBrainz entries in one result, visible in its Sources and editions menu. Similar-name Discogs and Monochrome rows remained separate. Opening that result selected the verified YouTube Music identity and defaulted Top Tracks to YouTube Music. Spotify was listed as a linked catalog on the shared page. The live discography still showed separate MusicBrainz and YouTube Music cards for *Los Ojos Del Cóndor*. [MusicBrainz artist](https://musicbrainz.org/artist/82b922a4-410d-4b89-ac2e-c0d1f00136cd) · [Lidarr artist response](https://api.lidarr.audio/api/v0.4/artist/82b922a4-410d-4b89-ac2e-c0d1f00136cd)

The native read of both *Los Ojos Del Cóndor* album track lists found ten complete, identically ordered titles and credits, with runtimes one second apart. Filtering to that title in the older optimized desktop build still showed two albums. The follow-up keeps the same edition proof and fixes background probe scheduling so candidates continue beyond the first batch and transient reads retry within a per-pair limit. It prioritizes the current filter and sort with at most eight pairs per view. The 51 focused artist and edition-proof tests passed. Live discography requalification is pending.

The focused native checks passed, including the frozen matching corpus, exact YouTube release selection, live-version rejection, Flexible alternative policy, and Last.fm ISRC guards. The final frontend suite at source commit `05d8d66` passed all 1,977 tests across 180 files, including 107 SearchPanel tests. Svelte reported zero errors or warnings. Chromium fixture checks verified the Library toolbar at 640 px and the full portrait and landscape foreground artwork at 640 and 1440 px, including the sidebar drawer.

The isolated custom-protocol debug build registered the automation endpoint and then crashed in a Tokio worker in a TLS handshake. It stayed available for testing when launched with a larger Rust worker stack. That debug run reported `shell.interactive` 1.526 s after WebView navigation and completed the eight-provider Buck Owens Search in 15.163 s. Search inspection exposed an internal picker value that the bridge rejected. The fix now reports the public merged or all-provider scope and passes the focused tests. The complete Search time includes waiting for all selected sources and is separate from first visible results.

In a separate isolated X11 window, pressing the actual **Queue results** button after merged Buck Owens Search queued all 174 loaded tracks. The first queue entries matched the displayed order. The isolated native catalog commands also returned 18 YouTube Music release rows for Hermanos Gutiérrez with a continuation and 145 MusicBrainz release rows for BLACKPINK. These reads establish provider access. A disposable saved-WAV control reached source-ready in 57 ms and first audio in 251 ms on the native debug engine. This confirms the local playback path and does not measure online resolution or release performance.

The optimized Linux build at source commit `05d8d66` completed in 23m 28s and ran with the default Rust worker configuration. Its SHA-256 is `fc99966c5196ec64e1fcff8c1c763dc4ea3d09257131928f2ca6f6f4601fa67e`. In the isolated 34-track profile, native setup took 20 ms, frontend mounting ended 258 ms after WebView navigation, and the shell reported interactive at 1.183 s. Merged `buck owens` Search first exposed results at 725 ms and completed with 175 rows at 6.989 s. The exact YouTube Music “Truck Drivin' Man” row started audio in 875 ms. After seeking to two seconds before the end, the native player advanced to the next displayed track, “My Last Chance with You.” The transition operation reported 5.991 s to first audio, including 5.758 s to source-ready. The seek makes this a controlled continuation test.

The same release binary completed all 34 first attempts in the historical failure roster. The player reported 22 exact variants unavailable or unverified, five with no match, and three resolver or source timeouts. Four started audio in 4.240–6.605 s, but the native match records classified all four as probable and none as exact. The 196-second Tiësto remix request started a 224-second source. The BLACKPINK live MusicBrainz result still rejected the exact YouTube Music candidate that played from its own release page. Deezer independently locates the same ISRC and 242-second recording at position 11 on *BLACKPINK 2021 'THE SHOW' LIVE*. These are results from a historical failure set and do not estimate overall catalog success. [Deezer ISRC lookup](https://api.deezer.com/track/isrc:KRA402100085)

The offscreen resolver trace found the Deezer crosswalk in 6 ms. It spent the full 2.5 s exact-release lookup budget before starting the ordinary YouTube search. A fresh album-filtered query using the artist-prefixed album title once found the unique official release in 829 ms and its ordered shelf in 526 ms, confirming `1SHFdmiLHiY` at track 11. The mixed query repeated the artist name and returned no exact album in 1.060 s. The follow-up tries the album filter first for independently identified artist-prefixed releases, with the existing exact source verification and mixed-search fallback. A separate guard requires opt-in for materially different lengths on explicitly versioned performances and mixes. Both changes still need qualification on a new executable.

Three sampled failures have specific YouTube Music release evidence. BLACKPINK's official shelf labels track 11 as live while the same verified-channel video's extracted title omits the live label. For the Strokes, *The Singles - Volume 01* lists the Rough Trade B-side at track 2, separately from the standard version at track 5. Deezer's ISRC lookup corroborates track 2 at 199 seconds. The release run offered the standard official video. Kunzel's *The Stokowski Sound* has “Clair de lune” at track 4 with video `eKcPmuUMud8`. A prior AcoustID comparison matched that same video to the requested MusicBrainz recording, while this build offered it only as a near match. The release run did not capture which verifier check rejected it. Bounded YouTube Music album searches did not find the requested Kate Bush or Fela DJ-mix editions. Fela's standard *Expensive Shit* shelf has the full 11:01 track, versus 3:23 for the requested mix segment. [BLACKPINK album](https://music.youtube.com/browse/MPREb_1kG83YrPTtl) · [The Strokes album](https://music.youtube.com/browse/MPREb_gcsQXrNLqPe) · [Kunzel album](https://music.youtube.com/browse/MPREb_5rV37vn6LkE) · [Fela album recording](https://www.youtube.com/watch?v=RHR0tKRxiyY)

The official *Elegantly Wasted* music video supplies a 480 × 360 standard thumbnail and a 1280 × 720 high-resolution thumbnail. Both contain the full title and performers. The old square foreground could cut off 280 source pixels on each side of the high-resolution image, consistent with the reported missing text and faces. The foreground now fits the entire selected asset. In the actual Now Playing component fixture, the two images remained fully within separate frames at 640 × 900 and 1440 × 900 in side-by-side mode. [Official video](https://www.youtube.com/watch?v=24uC02FZBCY) · [High-resolution thumbnail](https://i.ytimg.com/vi/24uC02FZBCY/maxresdefault.jpg)

The current release gates include cold and repeat playback, the frozen matcher corpus, the Buck Owens Search queue continuation and manual queue actions, the Hermanos and BLACKPINK shared pages, the distinct Bach recordings, provider coverage including Djrum and Björk, and narrow-window and true fullscreen checks. The Tubifarry comparison remains a discovery experiment until it demonstrates a useful recovery under the existing edition checks.

### Shared catalog implementation checks

The production frontend builds with zero Svelte diagnostics. The final frontend suite passed all 1,954 tests across 177 files. Nine focused native tests passed, including exact YouTube video selection, no-ISRC release verification, the catalog registry, and fingerprint provenance. Chromium fixture checks exercised merged Search, the source picker, the shared artist route, and an exact edition switch at desktop and 390 px widths. They caught a false unavailable-source label. The correction and regression test passed. These checks used controlled catalog rows.

The optimized Linux playback test binary built in 22m 11s with the production frontend and Cargo's `custom-protocol` feature. Its SHA-256 is `b007eb36f375df606fda688a16d99a4dfeb56b7feb5256b65b07cebe05b2928c`. The binary predates the source-status label, catalog-link capability registration, and typed artist automation corrections. Those touch the catalog views and desktop bridge.

In an isolated, muted profile, the YouTube Music Search row for BLACKPINK's *DDU-DU DDU-DU* from *2021 'THE SHOW' LIVE* started the intended 242-second video, `1SHFdmiLHiY`. The same native operation reported **1.380 s to source-ready** and **1.893 s to first audio**. The player position advanced after first audio. This is one direct-source measurement. The MusicBrainz request for that live recording had failed identity verification in the previous sample, so there is no same-entry-point latency comparison. Kunzel's exact row did not appear on the first YouTube Music Search page for the checked query. Typed YouTube Music discography data included the BLACKPINK live release and separate studio, single, and live entries.

The live Moby test exposed missing main-window permission for the two optional catalog-links commands. The capability and generated permissions now include both commands. The opened artist's MusicBrainz link identifies the exact corresponding YouTube Music artist. The corrected Linux build completed in 22m 08s. Its SHA-256 is `f1753d9759a06db67700ed4ac4647e9ff4866b7024d36a05045b8fbe01191c55`. On that build, merged Moby Search loaded five catalogs without provider errors, and the confirmed Moby row showed three sources after identity lookup. The typed BLACKPINK discography opened on YouTube Music and displayed the exact live release. The MusicBrainz Moby artist page showed its linked catalogs and retained the separate MusicBrainz and YouTube Music *Future Quiet* entries because the available evidence did not identify a shared edition. The isolated profile reported 27 ms native setup and 1.027 s from WebView navigation to `shell.interactive`.

- [ ] Make the artist name clickable in Library track rows, opening the appropriate artist page while preserving the track row playback and selection controls.

- [ ] Add an optional true full-screen mode to the existing full-screen player view. Reveal a [] control on mouse movement or hover to enter it. Hide the playback bar during inactivity and reveal it when the pointer moves over its area. Escape exits true full-screen mode. Preserve access to the existing playback controls and return to the preceding full-screen player view on exit.
- [x] Fix cropped foreground artwork in expanded Now Playing. The renderer now fits the entire foreground image while the ambient background fills the view. The official “Elegantly Wasted” thumbnails and a 600 × 600 fixture retained all four edges at 640 and 1440 px in single and side-by-side modes.

## Codex takeover (2026-11-26)

[Burrata v0.1.65](https://github.com/anaxonda/burrata/releases/tag/v0.1.65) is the latest public release and the version installed locally. GitHub published it November 24 from `905606bc`. The working branch `codex/playback-reliability-20261114` is at `5e73877` and still declares `0.1.59`. The branches share `86c38945` (`v0.1.54`), with 19 commits on the published side and 15 on the working side. Both histories touched 261 of the same paths, including playback, Search, storage, and MCP. Review the integration against the published tag before qualifying a new release so the shipped fixes survive.

On `5e73877`, Codex verified 1,944 frontend tests, 145 browser companion tests, 13 MCP tests, and zero Svelte diagnostics. Full native and installer qualification remain open. Release CI passes `BURRATA_ACOUSTID_CLIENT_KEY` from a repository secret. Its configuration remains unverified. Playlist enrichment was reported at 142 filled, 117 skipped as ambiguous, and 12 remaining. Its completion remains unverified.

### Release binary startup

Claude recorded 3.6 s from launch to a mounted frontend on the normal profile, with the shell reporting interactive 1.7 s after WebView navigation. The retained native trace for the clean restart shows 190 ms of native setup. The earlier 14.3 s figure came from waiting for the MCP check and includes time beyond the shell interactivity mark.

Codex ran the existing Linux release binary three times per profile. The library copy used a read-only SQLite snapshot of the normal profile's library database, fresh XDG directories and caches, an isolated Music root, and enrichment disabled in the copy. Each set reused its temporary profile between launches. Launch to readiness is the first local status response containing the frontend's startup marks, so it includes polling and response time. The page timing comes from the frontend itself.

| Profile | Launch to readiness (ms) | Page to shell interactive (ms) | Native setup (ms) |
| --- | --- | --- | --- |
| Initially empty | 1,391 / 1,538 / 1,281 | 866 / 964 / 848 | 34 / 22 / 12 |
| Library database copy | 2,687 / 1,811 / 2,214 | 1,789 / 1,010 / 1,131 | 114 / 82 / 90 |

The first library-copy launch corroborates the roughly 1.7 s page-to-interactive figure. The exact 3.6 s launch figure was measured under different conditions and did not recur in the isolated runs. The published installer was not retimed. First opening Search, Search results, and library-page timings on this release binary remain open.

### MusicBrainz playback failures

The [frozen baseline](fixtures/matching-corpus/corpus-v1.live-stats.json) recorded 22 cold playback failures from 58 MusicBrainz Search results. Claude's intermediate sweep had 19, and the recovered final live sweep from the `9f589bc` debug build had **18 of 58**. Across all sources the final sweep had 27 failures in 142 attempts, down from 34. The 138 rows with matching track IDs and entry points had no new cold failures. Four Subsonic and Jellyfin fixture IDs changed, and all four final attempts played. These are playback attempts from returned Search rows. Separately, the [November 23 audit](playback-audit-2026-11-23.md) records intermittent MusicBrainz provider search errors on the installed app.

| Final outcome | Count | Examples |
| --- | ---: | --- |
| Recording identity mismatch | 11 | BLACKPINK's 2021 YG Palm Stage live recording, Bad Bunny's DJ-mix entry, Hans Zimmer's *Time* (Live in Prague), and the MusicBrainz row for *Totem* |
| No match | 5 | *Running Up That Hill*, *Porcelain*, *Opus*, *Naima*, *Master of Puppets* |
| Startup timeout | 2 | Max Richter's *On the Nature of Daylight*, Fela Kuti's *Water No Get Enemy* |

The BLACKPINK ISRC was found and added to the search, but the available candidate still failed verification for the requested live version. No Deezer crosswalk was found for the Bad Bunny DJ-mix recording. These support specific version mismatches. The other failure codes alone are insufficient to establish whether the exact upload exists. The final sweep fixed Kunzel's *Clair de lune* with AcoustID and the Spotify Library entry for *Totem*. The MusicBrainz Search entry for *Totem* still failed. The [matching-engine notes](matching-engine.md#9-evidence-added-after-the-matching-corpus-playback-reliability) describe the identity checks in use.

### Planned MusicBrainz playback follow-up

- [~] **Prefer the exact edition for any catalog recording.** Use an explicit source link when available. Otherwise use an unambiguous ISRC to look up distributor metadata such as title, credits, release, disc and track position, and duration. Use that metadata to find a candidate on an enabled playback source, then verify the source item independently before saving the mapping for reuse. Use edition, event, and mix names to narrow searches when identifiers are missing. Keep provider attempts bounded so a slow lookup cannot consume the entire startup budget. The working branch adds a bounded Deezer-to-YouTube Music release lookup for disc-one tracks and a release-context query for recordings without an ISRC. Live qualification remains open.
- [~] **Allow alternate editions by opt-in.** The existing Flexible settings keep other performances and other remixes or edits off by default. The player labels an accepted alternative. The resolver should prefer a verified exact recording and keep unrelated recordings ineligible. Verify the full behavior during the playback follow-up.
- [ ] **Use the five checked cases as initial regression tests for the general resolver.** *Totem* covers a known ISRC and ambiguous upload credits. BLACKPINK covers a known ISRC and a specific concert release. The Max Richter, Fela Kuti, and Kate Bush mix entries cover edition-specific searches without an ISRC and opt-in alternatives. Confirm that playback diagnostics belong to the requested operation. Implement the rules using catalog evidence, without track-specific exceptions.
- [ ] Verify the sampled cases with edition substitutions off and on, and run the frozen matching regression corpus for any matching changes. Use an isolated profile for playback qualification.

### Release retest (2026-11-26)

See the [playback matching research](playback-matching-research-2026-11-26.md) for the current evidence, experiment design, and build decision.

Use the five sampled recordings to validate the playback harness, then retest all 34 unique historical cold failures. The later 142-track sweep still failed on 27 of the same entries, so the retest includes the seven recoveries as controls. Measure first audio on the new release binary in an isolated profile. Correlate each result with its playback operation and check the selected recording before counting it as a pass. Record any alternate-edition tests separately from the default edition policy.

The current source passed the frozen matcher replay (137 cases, 426 checks, zero differences) and the focused search-planner test for using a named mix release without an ISRC. These checks do not exercise live source discovery or first-audio latency.

The Linux test executable was built with the bundled frontend and Cargo's optimized `release` profile. SHA-256: `aa769b2c10c23c3af549de509413a4ed710fb431d919dba380235299e12a800f`. The live pilot uses this executable. The standalone matcher checks include the source-only relocation of ISRC selection into the shared identity module.

The first live pilot completed on all five requested entries. Kate Bush's DJ mix returned no match. Fela Kuti, Max Richter, and BLACKPINK failed recording verification. *Totem* reached audio in 10.1 seconds on an ambiguously credited YouTube upload, which did not count as a verified pass. The pilot confirms the need for the full sweep and source-level diagnostics before changing matching policy.

The first full isolated pass recorded all 34 cases: 9 started audio, 17 failed recording verification, 5 returned no match, 2 timed out, and 1 had an unclassified terminal failure. Retained audio fingerprints identify the requested MusicBrainz recordings for *Totem*, Kunzel's *Clair de lune*, IU's *Through the Night*, and the MusicBrainz release-row request for Fela Kuti's *Go Slow*. For *Last Nite*, the fingerprint points to the official video recording associated with *Is This It*, while the request named the Rough Trade B-side. Some timing fields could carry over between operations. A subsequent recheck using operation-scoped timing still rejected the BLACKPINK candidate and timed out for *Totem*. Those two operations produced no first-audio measurement. The worktree now records a bounded outcome for the release lookup and preserves its phase names in exported diagnostics.
