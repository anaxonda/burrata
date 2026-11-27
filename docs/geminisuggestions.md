# Suggestions for `docs/nov-todo-plan.md`

Review based on inspecting [nov-todo-plan.md](nov-todo-plan.md), [playback-matching-research-2026-11-26.md](playback-matching-research-2026-11-26.md), [discography-catalog-comparison-2026-11-26.md](discography-catalog-comparison-2026-11-26.md), git state, and the current codebase (including uncommitted worktree changes) as of 2026-11-27.

---

## 1. Add a Gate 0: Reconcile Branch Divergence and Uncommitted Work

- **Branch divergence risk:** `codex/playback-reliability-20261114` (`5e73877`, declaring `0.1.59` in [package.json](../package.json) and [Cargo.toml](../src-tauri/Cargo.toml)) diverged from `v0.1.54` (`86c3894`), while `v0.1.65` (`905606bc`) has 19 published commits touching **261 shared paths** (and `905606bc` is not fetched into the local repo yet; `origin/main` is still at `86c3894`).
- **Large mixed dirty worktree:** 30 modified files and 9 untracked files (~2,732 insertions / 317 deletions) currently mix three distinct workstreams:
  1. Playback / AcoustID / Deezer fixes ([acoustid_verification.rs](../src-tauri/src/acoustid_verification.rs), [search_plan.rs](../src-tauri/src/search_plan.rs), [playback_match.rs](../src-tauri/src/playback_match.rs), [playback_sources.rs](../src-tauri/src/playback_sources.rs)).
  2. Public catalog backends ([discovery/public_catalog.rs](../src-tauri/src/discovery/public_catalog.rs), [youtube_music/catalog.rs](../src-tauri/src/youtube_music/catalog.rs), [artists.rs](../src-tauri/src/artists.rs)).
  3. Merged Search & Shared Artist UI ([catalog-identity.ts](../src/lib/catalog-identity.ts), [SearchPanel.svelte](../src/SearchPanel.svelte), [ArtistPage.svelte](../src/ArtistPage.svelte), [App.svelte](../src/App.svelte)).
- **Suggested improvement:** Promote branch reconciliation to **Gate 0** before stacking Lidarr, Tubifarry, or further UI changes:
  1. Split the uncommitted changes into clean, independently testable commits (playback correctness → catalog backends → UI).
  2. Fetch `905606bc` (`v0.1.65`) and reconcile/rebase against it now rather than widening a 261-file conflict.
  3. Bump `0.1.59` toward the next release version and verify `BURRATA_ACOUSTID_CLIENT_KEY` in release CI.

---

## 2. Prune and Sync Stale Statuses in `docs/nov-todo-plan.md`

`docs/nov-todo-plan.md` has grown to 244 lines mixing Nov 24–26 historical logs, duplicated items, and future work, with several early checkboxes out of sync with the codebase:

| Plan line | Current marker | Observed state in codebase |
| --- | --- | --- |
| L6–9 (Library perf, `dup_key`, `library_stats`, `library-entities-refreshed`) | `[~]` "not yet built" | Implemented and verified in [storage.rs](../src-tauri/src/storage.rs), [storage_library.rs](../src-tauri/src/storage_library.rs), and [App.svelte](../src/App.svelte) (also marked verified at L62/L69/L120). |
| L13–14 (`safe_extractor_error`, MCP tools) | `[~]` "not built" | Implemented in [playback_failure.rs](../src-tauri/src/playback_failure.rs) and [automation.rs](../src-tauri/src/automation.rs); clarify only any remaining UI toast action or recheck. |
| L15 (Startup rescue, Monochrome Global scope, sanitized error retry) | `[ ]` | Core fixes are implemented: `can_rescue_startup_source` ([playback.rs](../src-tauri/src/playback.rs)), source-scoped Monochrome transport failures ([playback_failure.rs](../src-tauri/src/playback_failure.rs)), and `should_retry_same_candidate` handling sanitized errors ([playback_sources.rs](../src-tauri/src/playback_sources.rs)). |
| L19 (`parse_monochrome_release_tracks` credits & audio) | `[ ]` | `parse_monochrome_release_tracks` ([artists.rs](../src-tauri/src/artists.rs)) now parses per-track credits and emits `tracks.monochrome.st/track/{id}` URLs. The actual remaining constraint is policy in `linked_candidate_for_resolution` ([playback_sources.rs](../src-tauri/src/playback_sources.rs)), which ignores automatic Monochrome links unless pinned or `preferred_streaming_source == "monochrome"`. |
| L25–26 (Works view, Subsonic `displayComposer`) | `[ ]` | Implemented ([LibraryComposers.svelte](../src/LibraryComposers.svelte), [subsonic_client.rs](../src-tauri/src/subsonic_client.rs)) and marked `[x]` at L107. |
| L108 (Queue "Next up" + Undo) | `[ ]` | Marked done and verified live at L120. |
| L38 & L138 (Narrow Library toolbar), L19/53/80/90/98/173 (Monochrome) | Duplicated | Deduplicate into single tracked items with clear acceptance criteria. |

**Suggested improvement:** Archive lines 1–122 (or move completed worklogs to a separate archive doc) so `docs/nov-todo-plan.md` stays focused on active deliverables, open bugs, and qualification criteria.

---

## 3. Code-Backed Risks and Corrections for the Next Round (L128–193)

### 3.1 Unverified Monochrome-to-Tidal ID conflation in `catalog-identity.ts`
- Line 173 asks to *"Verify whether Monochrome IDs map to Tidal IDs before joining, including the Hermanos Gutiérrez mismatch."*
- However, [`urlKey()`](../src/lib/catalog-identity.ts) already maps `tracks.monochrome.st`, `monochrome.tf`, and `monochrome.samidy.com` URLs into `tidal:{kind}:{id}` keys unconditionally, even though Monochrome release IDs observed in [discography-catalog-comparison-2026-11-26.md](discography-catalog-comparison-2026-11-26.md) are 18-digit numbers (`154022445332828160`), unlike Tidal IDs.
- **Plan fix:** Gate or revert the `monochrome` → `tidal:` normalization in `urlKey()` until ID mapping is proven, so false joins cannot happen during Search/discography grouping.

### 3.2 Merged Search state coupling and row-stability bugs (`SearchPanel.svelte`)
- **Mode vs. source selection coupling:** Line 161 requires moving *"Merged catalogs"* out of the Sources picker into a separate toggle while retaining provider selections. Currently [SearchPanel.svelte](../src/SearchPanel.svelte) encodes `"merged"` inside `sourceChoice` (`"all" | "merged" | "custom" | <id>`), and `toggleMergedSources` overwrites `"all"` with `"custom"`. Refactor to an independent `mergedMode: boolean` separate from `sourceChoice`/`selectedSourceIds`.
- **Row stability as providers arrive:** Line 160 requires keeping visible rows, scroll position, and focus stable as late providers respond. Currently:
  - `resultKey(row)` uses `mergedGroupByRow.get(identity(row))?.key`, which comes from `identities[first].key` (the first member in `Object.entries(rowsBySource)`).
  - `representative()` swaps to `musicbrainz` once it arrives, and `mergedRows` re-sorts exact title matches. Both can mutate `VirtualResults` keys or reorder rows above the viewport.
  - `requestCatalogIdentityLinks` caps lookups at 4 artists + 4 releases per search and checks exact `comparableCatalogName(row.title)` without accent folding (contradicting line 156's accent-insensitive matching for e.g. `Björk`).
- **Menu placement:** Non-track alternatives still render an inline `<details class="catalog-alternatives">` beneath each item instead of inside the `"…"` menu (line 159).

### 3.3 Shared Artist Page gaps (`ArtistPage.svelte` and `artists.rs`)
- **Single-source entry points:** Line 157 requires opening the shared artist page by default from *every* artist entry point, including single-source Search. Currently [`catalog_artist_identity_links`](../src-tauri/src/artists.rs) only resolves links for `artist.provider == "musicbrainz"`, and [ArtistPage.svelte](../src/ArtistPage.svelte) relies on `linkedArtistRefs` or `profile.links`. Add an explicit bounded **non-MusicBrainz → MusicBrainz / linked-catalog resolution step** when opening a Spotify, YouTube Music, or Monochrome artist directly.
- **Header action & Top Tracks shelf:** `"Find on Spotify"` is still a standalone header button next to `SourceActionMenu` (line 158), and Top Tracks ([ArtistPage.svelte](../src/ArtistPage.svelte), [`get_artist_tracks`](../src-tauri/src/artists.rs)) still displays only the opened provider (or Last.fm), with `youtube-music` returning `next_cursor: None` (no continuation pagination or source dropdown yet, per line 166).

### 3.4 Sparse Last.fm Top Tracks (`Tres Hermanos`) discards `album` and `mbid`
- Line 167 aims to verify sparse Last.fm Top Tracks using corroborating album, runtime, featured credits, and recording IDs.
- [`lastfm_top_track_metadata`](../src-tauri/src/artists.rs) reads `title`, `duration`, and `album.image` from `track.getInfo`, **but ignores `info["album"]["title"]` and `info["mbid"]`**. Populating `album` (when absent and not manually edited) and `mbid` directly from `track.getInfo` will give downstream verification immediate release context before adding extra provider lookups.

### 3.5 Pinned YouTube Music playback fallback policy (`playback_sources.rs`)
- Uncommitted `exact_youtube_music_selection` in [playback_sources.rs](../src-tauri/src/playback_sources.rs) sets `source_resolution_is_pinned = true` (after checking local library matches via `use_saved_local`).
- Because `can_rescue_startup_source` in [playback.rs](../src-tauri/src/playback.rs) refuses rescue on pinned tracks, a geo-blocked, deleted, or 403 YouTube Music video ID will fail terminally without fallback, even in Flexible mode. The plan should explicitly specify the fallback / "Try another source" policy when an exact YouTube Music video fails.

### 3.6 Deezer & iTunes Search implementation caveats (`public_catalog.rs`)
- [`search_itunes`](../src-tauri/src/discovery/public_catalog.rs) creates a **new `reqwest::Client` on every search call** (unlike the shared `OnceLock<Client>` in `youtube_music/catalog.rs`), hardcodes `country=US`, and has no rate-limit/backoff handling (Apple's public iTunes Search API enforces ~20 requests/minute).
- Line 146 proposes behind-the-scenes Deezer/Monochrome/iTunes crosswalks for *any* catalog row, whereas `resolve_inner` currently enriches only `provider == "deezer"` and runs foreground ISRC crosswalk only for `provider == "musicbrainz"`. Define an explicit bounded latency budget and no-ISRC tie-breaking rules so crosswalks do not inflate cold-start latency.

### 3.7 Add Lidarr guardrails from the 2026-11-27 research
[playback-matching-research-2026-11-26.md](playback-matching-research-2026-11-26.md) established three constraints that should be explicit guardrails in lines 134 & 147:
1. Lidarr `/search` returned **HTTP 400** for `recording` search — keep direct MusicBrainz for track searches.
2. Lidarr's Bach artist payload returned **5,829 album entries unpaginated** — enforce response size limits and incremental/paginated handling before passing data to the frontend.
3. Lidarr track objects lacked **ISRCs** and track-level YouTube URLs, and artist YouTube links pointed to standard channels rather than YouTube Music artist channels.

Keep BrainzMash strictly decoupled and gated on verified operator credentials (`api.brainzmash.cc` and `lidarrapi.brainzmash.cc` still return Cloudflare HTTP 403).

### 3.8 Library Narrow Toolbar (L38 / L138) — Prefer CSS Container Queries
- In [App.svelte](../src/App.svelte) and [desktop-layout.css](../src/desktop-layout.css), `.table-tools.compact-tools` uses `flex-wrap: nowrap` with viewport `@media` breakpoints. Expanding the sidebar or opening `.workspace.other-panel` (Queue / Playing Info / Downloads) narrows `.track-area` without crossing a viewport `@media` breakpoint.
- **Plan fix:** Use **CSS container queries** (`container-type: inline-size` on `.track-area` or a toolbar container) so wrapping and compacting respond to actual pane width with the sidebar both collapsed and expanded.

### 3.9 Decouple Qualification Iterations from 22-Minute LTO Builds
- Release builds take ~22 minutes (`lto = "thin"` in [Cargo.toml](../src-tauri/Cargo.toml)). Use a fast non-LTO qualification profile (or `CARGO_PROFILE_RELEASE_LTO=false`) while iterating on the 5-case pilot and 34-case cold sweep, and reserve the full LTO release build for the final release candidate after the uncommitted `acoustid_verification.rs` (*Last Nite* / *Go Slow*) and `search_plan.rs` fixes are committed.
