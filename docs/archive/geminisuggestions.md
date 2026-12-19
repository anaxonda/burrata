# Suggestions and Audit Notes for `docs/nov-todo-plan.md`

## Audit Update (2026-11-28)

Audit of [nov-todo-plan.md](../nov-todo-plan.md) (354 lines) and [shared-matching-audit.md](../shared-matching-audit.md) against the current git state and codebase as of 2026-11-28.

> [!NOTE]
> Several 2026-11-27 items below were subsequently addressed on `codex/reconciled-v0.1.65` / `codex/merged-catalog-plan` and in the working tree: Monochrome vs. Tidal ID separation in `catalog-identity.ts`, independent `mergedMode` toggle and stable row keys in `SearchPanel.svelte`, bidirectional `catalog_artist_crosswalk.rs`, Lidarr 2 MiB / 1.5 s bounds, `main-pane` CSS container queries in `desktop-layout.css`, `Top tracks` source dropdown/pagination plumbing, and `playbackLastfmCandidates` extraction in `artists.rs`. The sections below capture the remaining and newly introduced problems.

### 1. Critical Process & Git Hygiene Problems

1. **Workspace branch contradicts the plan's reconciliation state:**
   - [nov-todo-plan.md](../nov-todo-plan.md) L147 marks `[x]` that work was reconciled onto `codex/reconciled-v0.1.65`, and L196 states follow-up work lives on `codex/merged-catalog-plan`.
   - In reality, the active workspace is still checked out on `codex/playback-reliability-20261114` (`5e73877`, pre-reconciliation) with **60 modified + 24 untracked files** uncommitted, and it has diverged from `codex/merged-catalog-plan` (`a895ad6`) on 9 tracked files (`+618 / -77` lines) plus new/edited code such as `release_group()` in [lidarr_metadata.rs](../../src-tauri/src/lidarr_metadata.rs) that is not on `codex/merged-catalog-plan`.
   - L315 also records that the November 28 binary (`de309888...`) was built *"on the current worktree"* rather than a clean commit.
   - **Action:** Reconcile the current working tree onto `codex/merged-catalog-plan` (or a clean descendant branch) with discrete commits before starting the next UI/matching round, and anchor every qualified binary to a clean git SHA.
2. **Top-half vs. bottom-half checklist drift remains:**
   - Lines 6–9, 13–15, 19, 25–26, 59, and 108 still show `[ ]` / `[~]` / *"not built"* even though the same items are verified or superseded in lines 120–325. Archive lines 1–122 so the active plan has a single source of truth.

### 2. Contradictions & Design Tensions

1. **Expanded Now Playing artwork default flip-flop (L237 vs. L347):**
   - L237 marked `[x]` switching expanded Now Playing ([NowPlayingView.svelte](../../src/NowPlayingView.svelte)) to `fit="contain"` so 16:9 thumbnails (*Elegantly Wasted*, `1280×720`) wouldn't crop faces/text.
   - L347 now asks to restore crop-to-fill (`Fill`) by default with a `Show full artwork` opt-in.
   - Flipping back to `Fill` re-introduces the 280 px side-cropping bug on 16:9 artwork and still does **not** fix the *Juicebox* (`xHAeTCdJPQs`) letterbox bars baked into the YouTube thumbnail pixels. The proper fix for *Juicebox* is L348 (preferring Cover Art Archive / release art over YouTube video thumbnails, or trimming baked-in pillarbox bars), rather than reverting the global default back to cropping.
2. **Library header / tab-strip overlap (L39 vs. L321 vs. L344):**
   - L39 has an "On hold" ~960 px header/tab overlap item, L321 marks ~955 px checked, and L344 opens a new ~658 px header/tab spacing item.
   - In [desktop-layout.css](../../src/desktop-layout.css), `main > header` wraps only at `@container main-pane (max-width: 600px)`. At ~960 px window width with an expanded ~260 px sidebar (or ~658 px with a collapsed 64 px sidebar), `main-pane` lands around **594–700 px** (right above the `600px` rule), while `.library-view-tabs` in [style.css](../../src/style.css) has only `4px` top padding and a right-edge fade mask. Consolidate L39 and L344 into one `main-pane` container-query audit covering 550–750 px (including with Queue/Info open).
3. **Parallel UI/catalog work vs. shared matching contract (L338 vs. L151/L170/L339):**
   - [shared-matching-audit.md](../shared-matching-audit.md) lays out an explicit order, but L338–354 queues large UI and grouping changes alongside it. Gate album/artist grouping UI changes on steps 1–2 of the shared contract landing first.

### 3. Code-Verified Bugs & Gaps in Planned Items

1. **Merged grouping lost same-provider distinct-ID protection ([catalog-identity.ts](../../src/lib/catalog-identity.ts)):**
   - `compatible()` no longer prevents two items from the **same** provider with **different** `entity.id` values from merging if they share a normalized external link (e.g., two artists/channels sharing a Bandcamp label URL or YouTube link). Restore the same-provider distinct-ID guard in `compatible()` and cover it in [shared-matching-audit.md](../shared-matching-audit.md).
2. **Lidarr routing rejects multi-artist releases & incurs double latency on classical/joint albums ([lidarr_metadata.rs](../../src-tauri/src/lidarr_metadata.rs), [artists.rs](../../src-tauri/src/artists.rs)):**
   - `lidarr_metadata::album` (`artists.len() != 1`) and `release_group` (`track["ArtistId"] != artist_id`) return `None` for *all* joint-credit albums and compilations. Because `artists.rs` awaits Lidarr first (up to 1.5 s) before falling back to MusicBrainz, joint releases (*PARTYNEXTDOOR & Drake*) and compilations pay Lidarr + MusicBrainz latency sequentially.
   - `lidarr_metadata::get` caps responses at `MAX_BODY = 2 MiB`; large classical artist responses (e.g., Bach's 5,829 embedded albums) can hit the byte limit and pay the Lidarr round-trip before falling back to MusicBrainz.
   - As L348 notes, `lidarr_metadata` also drops cover image fields.
3. **YouTube Music Top Tracks: Bach policy & cache/pagination issues (L328–330):**
   - **L328 (Bach YTM Top Tracks):** [playback-matching-research-2026-11-26.md](playback-matching-research-2026-11-26.md) already documented that YTM's Bach Top Songs shelf includes *other composers' works* (Swan Lake, Satie) and mixes performers without performer attribution. Exclude classical composers from unverified name-based YTM artist linking, and evaluate whether YTM Top Tracks is appropriate as a composer default.
   - **L329–330 (The Strokes 5-track cap & auto-fetch):** In [youtube_music/catalog.rs](../../src-tauri/src/youtube_music/catalog.rs), `top_track_endpoint` checks `bottomEndpoint` / `title.runs[0]` / `bottomText.runs[0]`, whereas YTM artist shelves can place the "More" endpoint on `header.musicCarouselShelfBasicHeaderRenderer.moreContentButton` (like `parse_artist_page`). Also `TOP_TRACK_PAGE_CACHE` caches pages for 6 hours (`BROWSE_TTL`), so bump the cache namespace (`v1` → `v2`) when changing pagination so stale `next_cursor: None` entries do not stick. Keep L330's background second-page fetch scoped to the currently active Top Tracks provider rather than eagerly loading all `topRefs`.
4. **Sparse Last.fm playback failures (`Doomix Edit`, `You Only Live Once`, `Hard to Explain` — L350–351):**
   - In [artists.rs](../../src-tauri/src/artists.rs), `refresh_lastfm_top_track` only runs `lastfm_recording_evidence` when `provenance["artistRef"]["provider"] == "musicbrainz"`. Last.fm rows from other provider pages or missing that ref skip MusicBrainz ISRC/credit corroboration.
   - Even when `lastfm_top_track_metadata` runs, `album` and `recordingMbid` stay in `provenance["playbackLastfmCandidates"]` (`verified: false`). If MusicBrainz misses or times out, Flexible mode (now the default for new users) evaluates candidates with no duration and no version, allowing SoundCloud remixes (`Doomix Edit`) or wrong-artist tracks (`Flame - You Only Live Once`) to pass. Explicitly fence sparse requests (missing both duration and verified version/release) from auto-accepting remixes/edits or uncorroborated SoundCloud uploads in Flexible mode.
5. **Pinned YouTube Music vs. explicit user choice (L153, [playback_sources.rs](../../src-tauri/src/playback_sources.rs)):**
   - `exact_youtube_music_selection(track)` matches both a user explicitly clicking a YouTube Music search/album row and an automatic pick by Merged Search's `preferredPlaybackRow`. Tag auto-selected variants (e.g., `"autoSelectedVariant": true` in provenance) so L153 can reliably distinguish automatic routing from an explicit source choice.

### 4. Things Not Yet Considered

1. **Playback qualification debt (`0/34` exact starts on the last full run):**
   - L324 holds off playback testing while UI/catalog changes accumulate, yet L212 recorded **22 unverified/unavailable, 5 no-match, 3 timeouts, and 4 probable-only starts (0 exact)** on the 34-case failure roster on the prior release binary. Gate `0.1.66` on **both** the 34-case failure roster **and** a 20–30 track healthy-baseline regression set (plus local-file preference checks).
2. **Subsonic / Jellyfin album-ID convergence can orphan playlists & bookmarks (L343):**
   - Converging 18 stale cached `subsonic` IDs onto a single Various Artists album ID (`25 ans de Radio Nova`) during background refresh could orphan existing playlists, `track_bookmarks`, or `verified_playback_sources` keyed to the old IDs unless ID remapping/alias preservation is verified.
3. **Unbounded `Queue all` & eager menu hydration (L335–336, L346):**
   - [ClassicalWorks.svelte](../../src/ClassicalWorks.svelte) loads up to `10,000` tracks. `Queue all` for a prolific composer needs a confirmation threshold / cap and undo integration so it does not stall IPC or bloat persisted queue state.
   - When unifying right-click and `…` menus (L335), avoid patterns like [App.svelte](../../src/App.svelte) firing async `matchArtistPlaybackSources` on context-menu open, which introduces menu latency and stale-target races.
4. **Composer portrait & alias resolution rate-limit & pagination impact (L345):**
   - Resolving missing MusicBrainz IDs for unlinked composers against MusicBrainz's 1 req/s limit will take minutes on large classical libraries if run on view open. Run it in the throttled, pausable background enrichment worker and persist resolved composer IDs in SQLite so server-side pagination and counts remain consistent.
5. **Cache-version discipline across rapid parser fixes:**
   - `youtube_music/catalog.rs`, `artists.rs`, `lidarr_metadata.rs`, and `catalog_artist_crosswalk.rs` cache payloads for 6 hours to 30 days. Bump cache namespace versions (`v1` → `v2`) whenever changing extracted fields or pagination cursors so stale caches do not mask fixes or reintroduce bugs in live checks.
6. **CI AcoustID secret gap (L149):**
   - Confirmed unset on GitHub Actions (`anaxonda/burrata`) on Nov 27: CI-built releases currently ship without built-in AcoustID fingerprinting unless a user supplies their own key. Decide before `0.1.66` whether to provision the secret (subject to AcoustID's non-commercial terms) or document the limitation in release notes/diagnostics.
7. **Debug Tokio worker stack overflow (L297):**
   - Debug builds segfaulted on Tokio workers without `RUST_MIN_STACK=16777216` during `resolve_inner` / source preparation. Audit deep async futures (`Box::pin` boundaries or `thread_stack_size` on the Tokio runtime) before adding more nested resolution paths.

---

## Earlier Notes (2026-11-27)

Review based on inspecting [nov-todo-plan.md](../nov-todo-plan.md), [playback-matching-research-2026-11-26.md](playback-matching-research-2026-11-26.md), [discography-catalog-comparison-2026-11-26.md](discography-catalog-comparison-2026-11-26.md), git state, and the current codebase (including uncommitted worktree changes) as of 2026-11-27.

---

## 1. Add a Gate 0: Reconcile Branch Divergence and Uncommitted Work

- **Branch divergence risk:** `codex/playback-reliability-20261114` (`5e73877`, declaring `0.1.59` in [package.json](../../package.json) and [Cargo.toml](../../src-tauri/Cargo.toml)) diverged from `v0.1.54` (`86c3894`), while `v0.1.65` (`905606bc`) has 19 published commits touching **261 shared paths** (and `905606bc` is not fetched into the local repo yet; `origin/main` is still at `86c3894`).
- **Large mixed dirty worktree:** 30 modified files and 9 untracked files (~2,732 insertions / 317 deletions) currently mix three distinct workstreams:
  1. Playback / AcoustID / Deezer fixes ([acoustid_verification.rs](../../src-tauri/src/acoustid_verification.rs), [search_plan.rs](../../src-tauri/src/search_plan.rs), [playback_match.rs](../../src-tauri/src/playback_match.rs), [playback_sources.rs](../../src-tauri/src/playback_sources.rs)).
  2. Public catalog backends ([discovery/public_catalog.rs](../../src-tauri/src/discovery/public_catalog.rs), [youtube_music/catalog.rs](../../src-tauri/src/youtube_music/catalog.rs), [artists.rs](../../src-tauri/src/artists.rs)).
  3. Merged Search & Shared Artist UI ([catalog-identity.ts](../../src/lib/catalog-identity.ts), [SearchPanel.svelte](../../src/SearchPanel.svelte), [ArtistPage.svelte](../../src/ArtistPage.svelte), [App.svelte](../../src/App.svelte)).
- **Suggested improvement:** Promote branch reconciliation to **Gate 0** before stacking Lidarr, Tubifarry, or further UI changes:
  1. Split the uncommitted changes into clean, independently testable commits (playback correctness → catalog backends → UI).
  2. Fetch `905606bc` (`v0.1.65`) and reconcile/rebase against it now rather than widening a 261-file conflict.
  3. Bump `0.1.59` toward the next release version and verify `BURRATA_ACOUSTID_CLIENT_KEY` in release CI.

---

## 2. Prune and Sync Stale Statuses in `docs/nov-todo-plan.md`

`docs/nov-todo-plan.md` has grown to 244 lines mixing Nov 24–26 historical logs, duplicated items, and future work, with several early checkboxes out of sync with the codebase:

| Plan line | Current marker | Observed state in codebase |
| --- | --- | --- |
| L6–9 (Library perf, `dup_key`, `library_stats`, `library-entities-refreshed`) | `[~]` "not yet built" | Implemented and verified in [storage.rs](../../src-tauri/src/storage.rs), [storage_library.rs](../../src-tauri/src/storage_library.rs), and [App.svelte](../../src/App.svelte) (also marked verified at L62/L69/L120). |
| L13–14 (`safe_extractor_error`, MCP tools) | `[~]` "not built" | Implemented in [playback_failure.rs](../../src-tauri/src/playback_failure.rs) and [automation.rs](../../src-tauri/src/automation.rs); clarify only any remaining UI toast action or recheck. |
| L15 (Startup rescue, Monochrome Global scope, sanitized error retry) | `[ ]` | Core fixes are implemented: `can_rescue_startup_source` ([playback.rs](../../src-tauri/src/playback.rs)), source-scoped Monochrome transport failures ([playback_failure.rs](../../src-tauri/src/playback_failure.rs)), and `should_retry_same_candidate` handling sanitized errors ([playback_sources.rs](../../src-tauri/src/playback_sources.rs)). |
| L19 (`parse_monochrome_release_tracks` credits & audio) | `[ ]` | `parse_monochrome_release_tracks` ([artists.rs](../../src-tauri/src/artists.rs)) now parses per-track credits and emits `tracks.monochrome.st/track/{id}` URLs. The actual remaining constraint is policy in `linked_candidate_for_resolution` ([playback_sources.rs](../../src-tauri/src/playback_sources.rs)), which ignores automatic Monochrome links unless pinned or `preferred_streaming_source == "monochrome"`. |
| L25–26 (Works view, Subsonic `displayComposer`) | `[ ]` | Implemented ([LibraryComposers.svelte](../../src/LibraryComposers.svelte), [subsonic_client.rs](../../src-tauri/src/subsonic_client.rs)) and marked `[x]` at L107. |
| L108 (Queue "Next up" + Undo) | `[ ]` | Marked done and verified live at L120. |
| L38 & L138 (Narrow Library toolbar), L19/53/80/90/98/173 (Monochrome) | Duplicated | Deduplicate into single tracked items with clear acceptance criteria. |

**Suggested improvement:** Archive lines 1–122 (or move completed worklogs to a separate archive doc) so `docs/nov-todo-plan.md` stays focused on active deliverables, open bugs, and qualification criteria.

---

## 3. Code-Backed Risks and Corrections for the Next Round (L128–193)

### 3.1 Unverified Monochrome-to-Tidal ID conflation in `catalog-identity.ts`
- Line 173 asks to *"Verify whether Monochrome IDs map to Tidal IDs before joining, including the Hermanos Gutiérrez mismatch."*
- However, [`urlKey()`](../../src/lib/catalog-identity.ts) already maps `tracks.monochrome.st`, `monochrome.tf`, and `monochrome.samidy.com` URLs into `tidal:{kind}:{id}` keys unconditionally, even though Monochrome release IDs observed in [discography-catalog-comparison-2026-11-26.md](discography-catalog-comparison-2026-11-26.md) are 18-digit numbers (`154022445332828160`), unlike Tidal IDs.
- **Plan fix:** Gate or revert the `monochrome` → `tidal:` normalization in `urlKey()` until ID mapping is proven, so false joins cannot happen during Search/discography grouping.

### 3.2 Merged Search state coupling and row-stability bugs (`SearchPanel.svelte`)
- **Mode vs. source selection coupling:** Line 161 requires moving *"Merged catalogs"* out of the Sources picker into a separate toggle while retaining provider selections. Currently [SearchPanel.svelte](../../src/SearchPanel.svelte) encodes `"merged"` inside `sourceChoice` (`"all" | "merged" | "custom" | <id>`), and `toggleMergedSources` overwrites `"all"` with `"custom"`. Refactor to an independent `mergedMode: boolean` separate from `sourceChoice`/`selectedSourceIds`.
- **Row stability as providers arrive:** Line 160 requires keeping visible rows, scroll position, and focus stable as late providers respond. Currently:
  - `resultKey(row)` uses `mergedGroupByRow.get(identity(row))?.key`, which comes from `identities[first].key` (the first member in `Object.entries(rowsBySource)`).
  - `representative()` swaps to `musicbrainz` once it arrives, and `mergedRows` re-sorts exact title matches. Both can mutate `VirtualResults` keys or reorder rows above the viewport.
  - `requestCatalogIdentityLinks` caps lookups at 4 artists + 4 releases per search and checks exact `comparableCatalogName(row.title)` without accent folding (contradicting line 156's accent-insensitive matching for e.g. `Björk`).
- **Menu placement:** Non-track alternatives still render an inline `<details class="catalog-alternatives">` beneath each item instead of inside the `"…"` menu (line 159).

### 3.3 Shared Artist Page gaps (`ArtistPage.svelte` and `artists.rs`)
- **Single-source entry points:** Line 157 requires opening the shared artist page by default from *every* artist entry point, including single-source Search. Currently [`catalog_artist_identity_links`](../../src-tauri/src/artists.rs) only resolves links for `artist.provider == "musicbrainz"`, and [ArtistPage.svelte](../../src/ArtistPage.svelte) relies on `linkedArtistRefs` or `profile.links`. Add an explicit bounded **non-MusicBrainz → MusicBrainz / linked-catalog resolution step** when opening a Spotify, YouTube Music, or Monochrome artist directly.
- **Header action & Top Tracks shelf:** `"Find on Spotify"` is still a standalone header button next to `SourceActionMenu` (line 158), and Top Tracks ([ArtistPage.svelte](../../src/ArtistPage.svelte), [`get_artist_tracks`](../../src-tauri/src/artists.rs)) still displays only the opened provider (or Last.fm), with `youtube-music` returning `next_cursor: None` (no continuation pagination or source dropdown yet, per line 166).

### 3.4 Sparse Last.fm Top Tracks (`Tres Hermanos`) discards `album` and `mbid`
- Line 167 aims to verify sparse Last.fm Top Tracks using corroborating album, runtime, featured credits, and recording IDs.
- [`lastfm_top_track_metadata`](../../src-tauri/src/artists.rs) reads `title`, `duration`, and `album.image` from `track.getInfo`, **but ignores `info["album"]["title"]` and `info["mbid"]`**. Populating `album` (when absent and not manually edited) and `mbid` directly from `track.getInfo` will give downstream verification immediate release context before adding extra provider lookups.

### 3.5 Pinned YouTube Music playback fallback policy (`playback_sources.rs`)
- Uncommitted `exact_youtube_music_selection` in [playback_sources.rs](../../src-tauri/src/playback_sources.rs) sets `source_resolution_is_pinned = true` (after checking local library matches via `use_saved_local`).
- Because `can_rescue_startup_source` in [playback.rs](../../src-tauri/src/playback.rs) refuses rescue on pinned tracks, a geo-blocked, deleted, or 403 YouTube Music video ID will fail terminally without fallback, even in Flexible mode. The plan should explicitly specify the fallback / "Try another source" policy when an exact YouTube Music video fails.

### 3.6 Deezer & iTunes Search implementation caveats (`public_catalog.rs`)
- [`search_itunes`](../../src-tauri/src/discovery/public_catalog.rs) creates a **new `reqwest::Client` on every search call** (unlike the shared `OnceLock<Client>` in `youtube_music/catalog.rs`), hardcodes `country=US`, and has no rate-limit/backoff handling (Apple's public iTunes Search API enforces ~20 requests/minute).
- Line 146 proposes behind-the-scenes Deezer/Monochrome/iTunes crosswalks for *any* catalog row, whereas `resolve_inner` currently enriches only `provider == "deezer"` and runs foreground ISRC crosswalk only for `provider == "musicbrainz"`. Define an explicit bounded latency budget and no-ISRC tie-breaking rules so crosswalks do not inflate cold-start latency.

### 3.7 Add Lidarr guardrails from the 2026-11-27 research
[playback-matching-research-2026-11-26.md](playback-matching-research-2026-11-26.md) established three constraints that should be explicit guardrails in lines 134 & 147:
1. Lidarr `/search` returned **HTTP 400** for `recording` search — keep direct MusicBrainz for track searches.
2. Lidarr's Bach artist payload returned **5,829 album entries unpaginated** — enforce response size limits and incremental/paginated handling before passing data to the frontend.
3. Lidarr track objects lacked **ISRCs** and track-level YouTube URLs, and artist YouTube links pointed to standard channels rather than YouTube Music artist channels.

Keep BrainzMash strictly decoupled and gated on verified operator credentials (`api.brainzmash.cc` and `lidarrapi.brainzmash.cc` still return Cloudflare HTTP 403).

### 3.8 Library Narrow Toolbar (L38 / L138) — Prefer CSS Container Queries
- In [App.svelte](../../src/App.svelte) and [desktop-layout.css](../../src/desktop-layout.css), `.table-tools.compact-tools` uses `flex-wrap: nowrap` with viewport `@media` breakpoints. Expanding the sidebar or opening `.workspace.other-panel` (Queue / Playing Info / Downloads) narrows `.track-area` without crossing a viewport `@media` breakpoint.
- **Plan fix:** Use **CSS container queries** (`container-type: inline-size` on `.track-area` or a toolbar container) so wrapping and compacting respond to actual pane width with the sidebar both collapsed and expanded.

### 3.9 Decouple Qualification Iterations from 22-Minute LTO Builds
- Release builds take ~22 minutes (`lto = "thin"` in [Cargo.toml](../../src-tauri/Cargo.toml)). Use a fast non-LTO qualification profile (or `CARGO_PROFILE_RELEASE_LTO=false`) while iterating on the 5-case pilot and 34-case cold sweep, and reserve the full LTO release build for the final release candidate after the uncommitted `acoustid_verification.rs` (*Last Nite* / *Go Slow*) and `search_plan.rs` fixes are committed.
