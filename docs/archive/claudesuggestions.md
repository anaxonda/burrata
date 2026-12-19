# Claude audit of `docs/nov-todo-plan.md` (2026-11-28)

Checked against the git state and code on 2026-11-28. Gemini's line references (in [geminisuggestions.md](geminisuggestions.md)) point to an older 354-line plan; plan line numbers below refer to the current 246-line version.

## 1. Branch integration is small, and the final binary can likely be kept

- `5e73877` and `v0.1.65` are both ancestors of `codex/merged-catalog-plan` (`a895ad6`).
- The complete working tree (including untracked files) differs from `a895ad6` by **19 files, +1268/−201**: 6 docs and 13 code files (mainly `playback_sources.rs`, `SearchPanel.svelte` + tests, `lidarr_metadata.rs`, `catalog_artist_crosswalk.rs`). The plan (L36, L87) overstates this.
- No file under `src/`, `src-tauri/src` or the manifests is newer than the final binary `de309888…` (built 03:55:58). Committing this exact tree as a descendant of `a895ad6` likely anchors that binary to a commit without a 32-minute rebuild (mtime-based; confirm the tree first).
- `/home` has 5.3 GB free. Name one qualification target directory and reuse it.

## 2. Plan structure

- `[x]` is used for items that still need live checks (L125, L127), an open release decision (L40), and an earlier build (L66). Add an "implemented, not verified live" status or reopen them.
- Duplicated tracking: iTunes L29/L47/L50; Lidarr L23/L45/L52/L241; Top Tracks L22/L72/L219–221; sparse Last.fm L25/L73/L242/L243; Library header L46/L212/L236; menus L227/L228; artist page L62/L232/L233; Monochrome/Tidal L24/L42/L79. Merge each into one item with acceptance criteria.
- The "Agreed implementation round" table (L17–29) has no status column and reads as current scope.
- About 60% of the file is measurement prose (L85–123, L130–188); move it to the history doc and leave links.
- The heading "Qualification resumed (2026-11-27)" (L190) is empty.
- There is no single 0.1.66 release checklist; criteria are spread across L39, L113 and L215. Proposed list: clean-commit build, frozen corpus, 34 historical cases, 20–30 healthy set, local-copy preference, Buck Owens queue, Hermanos/BLACKPINK pages, Bach editions, narrow layout, fullscreen, AcoustID decision.

## 3. Gemini claims checked against code

| Claim | Verdict |
|---|---|
| `compatible()` lacks a same-provider distinct-ID guard | **Confirmed** (`src/lib/catalog-identity.ts:94`). Not in the plan. Add a type-scoped guard: block for artists and releases, decide separately for track editions. |
| Lidarr rejects multi-artist releases; sequential Lidarr + MusicBrainz latency | **Confirmed** (`lidarr_metadata.rs:86` `artists.len() != 1`, L153 `ArtistId`, 1.5 s timeout). Partly covered by L45. |
| Top Tracks parser ignores the carousel header "More" button | **Confirmed** (`youtube_music/catalog.rs:590`). Bump `top-track-page.v1` and `top-track-seed.v1` together with the fix. |
| Last.fm corroboration runs only for MusicBrainz artist refs | **Confirmed** (`artists.rs:1989`). Merge L73/L242/L243. |
| Exact YouTube Music pick pinned regardless of explicit vs automatic | **Confirmed** (`playback_sources.rs:4666`, `:4684`). See recommendation 4.1. |
| Don't revert artwork to Fill | User decision (L239 is a user request), but it contradicts `[x]` L128: Fill re-crops *Elegantly Wasted*. Update that check's criteria; land L240 (prefer verified release art) first. |
| Queue-all cap, Subsonic ID convergence, composer rate limits | Already covered by L238, L235, L237. |
| Debug Tokio stack overflow | Valid; prose only at L188. Make it a checkbox; note release build ran with default stack (L101). |

## 4. Further improvements

1. **Pinning:** `userSelectedSource` / `explicitSourceLock` already mark explicit choices. Drop `exact_youtube_music_selection` from `source_resolution_is_pinned`; treat the exact video as the preferred first candidate, and set `userSelectedSource` only on an explicit click. Enables L44's same-recording rescue without a new flag.
2. **Search row-menu membership** is unverified three times (L199, L210, L213) because automation reports only aggregate counts. Extend `inspect_search_cards` to report group members.
3. **Sequencing:** L231–234 (album grouping, compact rows, discography toggle) should be marked blocked on shared-matching-audit steps 1–2; L227 depends on L228.
4. **Pending playback checks:** list the matching changes still awaiting a new-executable check (L105, L107, L73) in one place for when playback testing resumes.
5. **AcoustID (L40):** reopen as a release blocker — provide a key or document the user-key requirement. `release.yml:357` still references the secret.

## 5. Speed and merging opportunities (code read, not yet measured)

Ranked by expected payoff relative to effort. Each needs a before/after measurement; none has been timed yet.

### Merging (duplicate tracks and albums)

1. **Lidarr album rows drop their inline links.** `lidarr_metadata::album()` (`lidarr_metadata.rs:77`) keeps id, title, date, type and credit but discards `links` (and images), while `artist()` keeps relations. Search then needs `catalog_search_release_links`, i.e. MusicBrainz at 1 req/s, to group the same albums. Keeping Lidarr's album links (check the payload first) would let many album groups form on arrival with no extra request.
2. **Release link lookups run one after another in a single call.** `catalog_search_release_links` (`lib.rs:2462`) loops up to four MusicBrainz releases in sequence and returns only when all are done, so one slow release delays the other three. Artist links already use one call per candidate; do the same for releases.
3. **Link nomination is capped at four artists and four albums for the whole search** (`SearchPanel.svelte:1124`, reset only on a new search at L471/L825). Albums that arrive on later pages are never checked. Nomination also only starts from MusicBrainz rows, so Spotify/YouTube Music/Deezer duplicates without a MusicBrainz row never group. Use a per-page budget through a rate-limited queue, and allow non-MusicBrainz pairs where a typed link (UPC/ISRC/URL) exists.
4. **Track duplicates without an ISRC never group.** Track grouping needs a full ISRC + title + artist + duration on both rows (`catalog-identity.ts:196`), and YouTube Music rows carry no ISRC. `verified_playback_sources` already stores verified recording-to-video mappings; feeding them into Search identity would group known YouTube Music videos with their recording at no network cost.
5. **Same-provider duplicate albums are never offered as editions.** `possibleReleaseEdition` rejects pairs from one provider (`release-edition-proof.ts:10`), so Spotify's clean/explicit or reissued duplicates, and YouTube Music album+single pairs, stay as separate cards. Group them as editions of one card when the tracklist proof holds; this is distinct from merging their identity (and compatible with the same-provider guard in §3).
6. **Barcode/UPC is unused** (no `barcode`/`upc` in `artists.rs`). MusicBrainz release listings include barcodes; Spotify and Deezer albums expose UPCs. A matching barcode could short-cut or corroborate the tracklist proof. Check how often barcodes are reused across reissues before relying on it.

### UI

1. **Artist-page edition pairing is roughly O(n³).** The probe effect (`ArtistPage.svelte:~680`) and `verifiedReleaseGroups` (`:615`) loop over all release pairs, and `uniqueEditionPair` filters the full list twice for each pair. Every `possibleReleaseEdition` call re-normalizes strings. When fewer than eight pairs exist, which is typical, the loop covers every pair. For large discographies (Bach, BLACKPINK at 145+ MusicBrainz rows) this reruns on every page and track-cache update. Fix: bucket once by normalized (title, type), count per (provider, bucket) for uniqueness, and pre-normalize fields per item, making it O(n).
2. **Merged Search regroups every row on every update.** `mergedGroups` (`SearchPanel.svelte:1189`) re-runs `searchCatalogIdentity` (several `new URL()` parses per row) for all rows on each provider page and each link arrival. This is negligible at 175 rows but not in collection mode (up to 10,000 rows, a page about every 900 ms). Memoize identities per row object and invalidate only rows whose supplemental links changed. The `mergedRows` comparator also recomputes `Math.min` over group anchors on every comparison; compute once per group.
3. **One SQLite connection behind a mutex** (`storage.rs:153`, WAL enabled). All reads, including provider cache reads in the playback and Search paths, wait behind any writer. This matches the 1.2–1.4 s store-lock waits at startup (plan L208). A small read-only connection pool for cache and library reads would let readers proceed during enrichment writes. `connection_wait_metrics` can measure before/after.

### Playback

1. **New HTTP client per request on the hot path.** `playback_metadata_json` (`youtube_music.rs:453`, every YouTube Music playback search), `read_album_tracks` (`:1957`), the Deezer ISRC fetch (`isrc_crosswalk.rs:240`), AcoustID (`acoustid_verification.rs:345`, `:648`) and the Bandcamp fallbacks each build a fresh `reqwest::Client`, so each call pays DNS, TCP and TLS again with no keep-alive. The exact-release path makes two such calls to the same host. `youtube_music/catalog.rs`, `monochrome.rs` and others already use `OnceLock` clients; share one per host family. 111 non-test `Client::builder()/new()` sites exist; start with the playback path.
2. **The exact-release lookup blocks the ordinary search.** `playback_sources.rs:6446` awaits `ExactYoutubeRelease::find` for up to 2.5 s before the ordinary YouTube search starts (the BLACKPINK trace spent the full 2.5 s). Start the ordinary search concurrently and prefer the exact candidate if it arrives within a short window; on a miss the ordinary results are already there.
3. **Exact release lookups are not cached.** `exact_release_tracks` (`youtube_music.rs:723`) repeats the album search (about 0.8 s) and shelf read (about 0.5 s) for every track. Playing or queueing an album repeats both per track. Cache (normalized album, artist) → browse ID + ordered tracks, with a versioned key, so tracks 2..N skip discovery.
4. **Next-track preparation looks one track ahead only** (`playback.rs:6534`). Cheap metadata steps (crosswalk, release lookup, cached mappings) for N+2 could run without extraction, so a skip or a short track doesn't start cold.

## 6. Album download is offered in some views but not others

| View | Album download | Soulseek album search |
|---|---|---|
| Library album (`LibraryBrowser` → `AlbumDetailView`) | Yes: **Download album**, or **Download saved tracks** when partly saved | Yes |
| Album opened from Search (`ReleaseView`) | Yes, checked against the loaded release | Yes |
| Shared artist page discography (`ArtistPage`, release "…" menu) | Yes | Yes |
| Spotify artist/album pages (`SpotifyArtist`) | **No**: per-track download only | **No** |
| Subsonic/Jellyfin server album (`SubsonicLibrary` → `AlbumDetailView`) | **No**: `onDownloadAlbum` not passed (`SubsonicLibrary.svelte:150`) | **No** |
| Album rows in Search results (row "…" menu) | **No**: must open the album first; menu has only "Open album source" and alternatives | **No** |

Playlists have a separate **Download playlist** action (`PlaylistMenu.svelte`), and Soulseek folder rows in Search have **Download folder**.

Suggested fixes:

1. **Spotify pages (highest priority; a common entry point).** Pass `onDownloadAlbum` and `onSearchAlbumSoulseek` to `SpotifyArtist` (`App.svelte:9135`) and add both to its album menu (`SpotifyArtist.svelte:623`) and album header (around `:541`). This fits plan L232 (align provider pages with the shared artist layout).
2. **Subsonic/Jellyfin albums.** Decide whether omission is intended, since the tracks are already on the user's server. If local copies are useful, offer it as "Save local copies"; otherwise note the decision so the menu audit doesn't flag it again.
3. **Search album rows.** Add Download album and Search album on Soulseek to the album row "…" menu, loading the release tracks on demand, with the same release-loaded check `ReleaseView` uses.
4. Include album download and Soulseek album search in the menu audit and shared menu definitions (plan L227/L228), so every album surface offers the same actions with the same labels.

## 7. Download folder layout and file naming (compared with Lidarr and Jellyfin)

### Current behaviour (`src-tauri/src/media.rs`)

- Layouts: `Flat` (everything in the music root), `ArtistAlbum` (`{album artist or artist}/{album or "Singles"}/`), and `Playlist` (`Playlists/{name}/`, falling back to `ArtistAlbum`).
- File name is always `{Artist} - {Title}[ (Version)].ext` (`file_stem`, `media.rs:1276`), whatever the layout.
- A name collision appends a content-hash suffix: `Artist - Title [abcdef123456].ext`.
- Defaults disagree: Rust `DownloadLayout::default()` is `Flat` (`models.rs:375`), while the frontend's initial settings use `artistAlbum` (`App.svelte:784`).
- No folder artwork file (`cover.jpg`/`folder.jpg`) is written.
- Changing the layout affects only new downloads; existing files are never reorganized.

### Gaps against Lidarr / Jellyfin conventions

Lidarr's defaults are an `{Artist Name}` folder with `{Album Title} ({Release Year})/{Artist Name} - {Album Title} - {track:00} - {Track Title}`, and a `{Medium Format} {medium:00}` subfolder for multi-disc releases. Jellyfin's recommended structure is `Artist/Album/01 - Title.ext`, with disc folders or a disc prefix for multi-disc, and it reads tags first.

1. **No track or disc number in file names.** Files sort alphabetically, not in album order, in file browsers and any tool that reads names. `track_number` and `disc_number` are already on `Track`.
2. **No year or edition in the album folder.** Different editions with the same title (the 1955 and 1981 Bach recordings, remasters, deluxe editions) land in one folder, and their tracks collide into hash-suffixed names. This works against the plan's edition-preservation goals.
3. **Hash suffixes on collision** are opaque. Use edition disambiguation (year, release disambiguation, or source) and, for a true duplicate of the same recording, skip or replace by quality, as Lidarr's upgrade model does.
4. **"Singles" folder.** Unrelated singles share one `Singles` folder per artist. Lidarr treats a single as its own release (`{Title} ({Year})`). Check whether Jellyfin shows this as one album when album tags are missing.
5. **Compilations split by artist** when `album_artist` is missing, because the folder falls back to the track artist. Set album artist to "Various Artists" when the release is a compilation (from catalog evidence) so the album stays in one folder.
6. **No folder art.** Jellyfin and Lidarr's metadata options use `cover.jpg`/`folder.jpg`; writing the verified release cover (plan L240) once per album folder would help both.

### Suggested direction

1. Add a **"Lidarr / Jellyfin compatible"** layout and make it the default for new installs. Shape: `{Album Artist}/{Album Title} ({Year})/{disc-}{track:00} - {Title}.ext`. Use the disc prefix, or a `Disc N` subfolder, only when the release has more than one disc. Add the track artist to the name only on compilations (`01 - Artist - Title`). Fall back to the current `Artist - Title` name when the track number is unknown.
2. Optionally allow a Lidarr-style **naming template** with tokens (`{Album Artist}`, `{Album Title}`, `{Year}`, `{disc}`, `{track:00}`, `{Title}`, `{Version}`) behind an advanced setting, keeping the presets as the main choice.
3. Align the Rust and frontend defaults.
4. Add a **"Reorganize existing downloads"** action with a dry-run preview (as Lidarr's Rename Files does). Reuse the existing journaled publish for crash safety, and update stored local paths, playlists, bookmarks and verified playback bindings.
5. Write tags consistently (album artist, track/disc numbers and totals, year, MusicBrainz IDs) so Jellyfin and Lidarr import correctly even if folder names differ.
6. Test with partial album downloads, multi-disc releases, compilations, singles, same-title editions, long names near the 255-byte limit, and Windows-reserved names (already handled by `safe_component`).
