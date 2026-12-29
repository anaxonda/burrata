# Design: Navigation, Cross-Provider Identity, and Shared Matching Contract (2026-11-30)

Based on [navigation-identity.md](navigation-identity.md) and [shared-matching-audit.md](../shared-matching-audit.md). Covers item 2 of the user-ordered roadmap (`Basic functionality: navigation and identity, with the shared matching contract`).

---

## 1. Exact entry points and current defects (`file:line`)

| Entry point | Location | Current behavior / defect | Required change |
|---|---|---|---|
| `discoverArtist` | `src/App.svelte:5721–5792` | Handles only `subsonic`/`jellyfin`, YTM native/featured (`src/lib/album-navigation.ts:77`), Last.fm top-track `artistRef`, provenance `catalog.artists` (excluding Spotify), Spotify `search_source` by artist name, and optional recording lookup. (1) Bandcamp-playlist / Bandcamp-imported tracks fall through to `activeArtistName = track.artist`, `activeArtistRef = null` (`App.svelte:5789–5790`), landing on MusicBrainz. (2) Spotify Library tracks lacking complete `provenance.catalog` credits (e.g. *La Rumba de Nicolas* by **Gipsy Kings**) fall through to `search_source` by artist name (`App.svelte:5757`); when Spotify returns >=2 exact namesake artists (`exact.size === 2`), `App.svelte:5768` falls back to `browseArtistProvider(track.artist, "spotify")` — a Spotify-only Search page. | (1) Add a **Bandcamp branch** before the name-fallback (`App.svelte:5771`): extract `provenance.bandcampArtistRelease` + origin; if Bandcamp explicitly says **label** (`is_label` / cached `artistType === "Label"`), open the artist via normal resolver and show `"Label: …"`; if unknown mismatch, open artist via normal resolver + neutral `"From <origin> on Bandcamp"`; otherwise seed `discoverArtistRef` with the Bandcamp artist ref. (2) For **`track.provider === "spotify"`** with a valid 22-char `providerId`: resolve artist by **track ID** (session or public track read), extract `artists[]` in credit order, cache as complete credit set in track provenance when names match `track.artist` (1 credit -> shared artist view origin-first; >1 -> `spotifyTrackArtistChoices`). Use name search only without a usable ID, and **never** fall back to a provider-only Search page from a Library artist link (if ambiguous, open shared view by name with a `"Choose artist"` chooser showing artwork, follower count, and top release; if Spotify unavailable/429, respect backoff and open shared view via MB/other catalogs with `"Spotify artist not resolved, retry"`). Also support Monochrome / local-tag provenance artist refs. |
| `openTrackAlbum` & `trackAlbumTarget` | `src/App.svelte:1255–1299`, `1300–1419`; `src/lib/album-navigation.ts:85–131` | `directCatalogAlbumTarget` (`album-navigation.ts:85–131`) only builds direct targets for YouTube Music (`exactYouTubeMusicTrack`), MusicBrainz, and Discogs (`catalogProvider`); `trackAlbumTarget` handles `subsonic`/`jellyfin`, `spotify`, and `monochrome`. Bandcamp-playlist / Bandcamp-imported tracks fall through to `searchTarget()` (`App.svelte:1260–1265`) and `resolve_track_album`, landing on MusicBrainz or failing to open the playable Bandcamp album. | Teach `directCatalogAlbumTarget` (or a `bandcamp` branch in `trackAlbumTarget`) to construct an `ArtistReleaseRef` (`provider: "bandcamp"`, `id: "${kind}:${releaseId}"`, `sourceUrl: releaseUrl`) when `provenance.bandcampArtistRelease` validates (matching `src/lib/bandcamp-download.ts:29–40` checks). Open the **shared album/edition group** pre-selecting the Bandcamp edition (or exact Bandcamp album view when ungrouped) with `"Plays from Bandcamp"` indicator instead of generic unplayable state. |
| `chooseArtistSuggestion` & `search_artists` | `src/SearchPanel.svelte:302–305`; `src-tauri/src/artists.rs:743–805` | `search_artists` (`artists.rs:743`) queries **only** `musicbrainz` (`:764`) and optionally `discogs` (`:792`). `chooseArtistSuggestion` calls `onArtist(result.artist)` with `linked = []`, so selecting any suggestion always opens a single MusicBrainz (or Discogs) identity without YouTube Music, Spotify, or Bandcamp refs. | Federate artist suggestion lookup (MusicBrainz + enabled YouTube Music, Spotify, Bandcamp, Discogs) or run suggestions through the new identity resolver, grouping duplicates by verified cross-links into one suggestion with provider badges. In `chooseArtistSuggestion`, pass all verified `linkedRefs` alongside `result.artist` to `discoverArtistRef` so the shared view opens immediately with all known catalogs. |
| `supplementalArtists` & Bandcamp filter | `src/ArtistPage.svelte:288–302`; `src/App.svelte:5895–5907`; `src-tauri/src/catalog_artist_crosswalk.rs:65–72, 141–145, 205–232` | (1) `ArtistPage.svelte:294` explicitly runs `linkedArtistRefs.filter(ref => ref.provider !== "bandcamp")`. (2) `App.svelte:5898` skips `catalog_artist_crosswalk` whenever `artist.provider === "bandcamp"`. (3) `catalog_artist_crosswalk.rs` omits `"bandcamp"` from `matches_artist_link`, `lookup`, `cached_musicbrainz_relation`, and `linked_artist_refs`. (4) `ArtistPage.svelte:293` drops `linkedArtistRefs` if `initialArtistRef` differs from `selectedArtist.artist`, and `ArtistPage.svelte:102–135` hardcodes `topProviderOrder = ["youtube-music", "spotify", "lastfm"]` regardless of origin provider. | Remove the `ref.provider !== "bandcamp"` filter at `ArtistPage.svelte:294` (keep the existing per-release artist-credit filter at `ArtistPage.svelte:308–312` and label guard at `:316–320` so label storefronts never pollute artist discographies). Enable Bandcamp in `App.svelte:5898` and `catalog_artist_crosswalk.rs` (canonical `https://<sub >.bandcamp.com` URLs). Merge Bandcamp releases in `combinedReleaseItems` through the edition-grouping pipeline so Bandcamp-only albums offer Play/Download in the shared view. |
| `openSpotifyTrackArtist` & `discoverArtistRef` | `src/App.svelte:5834–5838`, `5877–5894`; `src/ArtistPage.svelte:106–135` | `openSpotifyTrackArtist` calls `discoverArtistRef({ provider: "spotify", id: artist.id }, "overview", [], artist.name)` with **`linked = []`**. The `$effect` at `App.svelte:5895–5907` calls `catalog_artist_crosswalk`, whose `lookup()` (`catalog_artist_crosswalk.rs:148–190`) searches MusicBrainz by **artist name** (page 1, 8 rows), fetches links for all 8 sequentially/bounded, and **discards everything (`vec![]`) if any check times out or is ambiguous**. Spotify profiles themselves carry no external links (`profile.links` is empty), so the page frequently stays Spotify-only. Also `ArtistPage.svelte:102` puts YouTube Music before Spotify even when opened from Spotify. | Replace/augment name-first `catalog_artist_crosswalk::lookup` with **MusicBrainz URL reverse lookup** (`/ws/2/url`) as the primary exact path (§2), so Spotify-origin artists immediately resolve MusicBrainz + YTM + Bandcamp + Discogs refs without name ambiguity. In `ArtistPage.svelte:106–135`, prioritize `profileTopProvider` (origin provider first: Spotify first when opened from Spotify) so initial top tracks never reorder/jump as supplemental catalogs arrive. |
| `bandcamp_artist_catalog::read_listing` | `src-tauri/src/bandcamp_artist_catalog.rs:76–82`; `bandcamp_artist_listing.rs:183–235`; `bandcamp_artist_http.rs:69–185` | `read_listing` fetches `origin.join("music")` via `fetch_public_html` (`bandcamp_artist_http.rs:69`), then `parse_artist_listing` (`bandcamp_artist_listing.rs:187`) rejects any final post-redirect path not matching `"/" \| "/music" \| "/music/"` with `"Invalid Bandcamp artist listing URL"`. Artists with a single release redirect `/music` → `/album/<slug>` or `/track/<slug>`, triggering the raw error and empty page. | Handle `/music` redirects to `/album/<slug>` or `/track/<slug>` on an approved origin as a valid single-release artist/band page (§3). Replace raw technical validation errors on identity pages with friendly UI states and a fallback open-in-browser / retry control. |

---

## 2. MusicBrainz URL reverse-lookup design (`/ws/2/url`)

### Endpoint and exact resolution flow
Given an origin provider `ArtistRef` (`spotify`, `youtube-music`, `bandcamp`, `discogs`, `monochrome`), construct its canonical MusicBrainz resource URL(s):
- `spotify` → `https://open.spotify.com/artist/<id>`
- `youtube-music` → `https://music.youtube.com/channel/<id>` (and check `https://www.youtube.com/channel/<id>` if the first returns 404, since MusicBrainz often stores `www.youtube.com/channel/UC...`)
- `bandcamp` → `https://<subdomain>.bandcamp.com` (and trailing `/` variant if needed; validate via `native_artist_origin`)
- `discogs` → `https://www.discogs.com/artist/<id>` (note Discogs URLs in MB may include slug suffixes; if `/ws/2/url` misses, keep existing MB search fallback)
- `monochrome` → supported Monochrome host URLs (`tracks.monochrome.st/artists/<id>`, etc.)

Query:
```text
GET https://musicbrainz.org/ws/2/url?resource=<url-encoded>&inc=artist-rels&fmt=json
```
Reuse the existing `ArtistService` MusicBrainz `reqwest::Client` (with Burrata's `User-Agent`) and acquire `crate::artists::musicbrainz_rate_limit().await` (`src-tauri/src/artists.rs:7585`, 1 req/sec global mutex) before every HTTP call. Note `src-tauri/src/artist_alias_discovery.rs:3039–3075` already implements this pattern (`exact_url_artist_ids`) for Spotify; extract/share that parser so `catalog_artist_crosswalk` and `artist_alias_discovery` use one helper.

- **HTTP 200 with relation filtering:** Accept **only** relations whose target is an `artist` AND whose relation type matches the provider:
  - `spotify`, `youtube-music`, `youtube`: `"free streaming"`, `"streaming"`, or `"youtube"`
  - `bandcamp`: `"bandcamp"`
  - `discogs`: `"discogs"`
  Ignore all other relation types. Record the matched relation type in the verification evidence.
- **Unique vs. ambiguous:** If one distinct artist MBID remains, it is a verified exact link (evidence: `"Linked via MusicBrainz URL relation (<type>)"`). If several *distinct* artist MBIDs remain, treat it as ambiguous and do not merge. Proceed to `state.artists.catalog_artist_identity_links(&mb)` to fan out to Spotify, YouTube Music (including `expand_youtube_links`), Bandcamp, Discogs, and Monochrome.
- **URL normalization & variant cap:** Normalize the resource URL before lookup (`https`, lowercase host, no trailing slash, `www.` variant where applicable) and try at most **2** variants per provider.
- **HTTP 404 (URL entity absent in MB):** legitimate unlinked state (not a transient outage). Cache a negative marker (`artists.catalog-identity.unlinked-url.v1`, 24 h TTL, matching `artist_alias_discovery.rs:3061`) and fall back to Tier 2 (§4) only on the artist page after first paint (never silent name-only merge).
- **HTTP 429 / 503 / timeout:** do **not** cache negative; return retryable/partial coverage so the page still renders the origin provider immediately and offers retry.

### Caching, request budget & origin-first ordering
- **Positive cache:** reuse `artists.catalog-identity.provider-mbid.v1` (`catalog_artist_crosswalk.rs:8`, 30-day TTL) for verified `(provider, id) -> MBID` mappings, extending `matches_artist_link` and `linked_artist_refs` to accept canonical native Bandcamp origins (`https://<subdomain>.bandcamp.com`).
- **Request budget per artist-page open:** at most **1** MusicBrainz URL lookup + **1** MusicBrainz artist lookup on a cold open, and **0** on a warm one (30-day positive cache). Never block first paint: the origin provider renders first, always.
- **Rate limits & concurrency:** all MusicBrainz calls share `musicbrainz_rate_limit()` (1 req/s). Keep `catalog_artist_crosswalk` single-flight per `(provider, id)` for the active navigation generation and cancel stale lookups on route change (`AbortController` / `navigationRequest` check in `App.svelte:5895`).
- **Origin-first ordering & no-jump rendering:**
  1. Opening from Spotify (`openSpotifyTrackArtist`), Bandcamp, YTM, etc. renders the **origin provider immediately** (`selectedArtist.artist = originRef`).
  2. In `ArtistPage.svelte:106–135`, set `topOptions` / default `topProvider` order so `profileTopProvider` (when `"spotify"` or `"youtube-music"`) is **first** when `topChoice === null`, followed by remaining providers (`["youtube-music", "spotify", "lastfm"]` filtered/reordered with `profileTopProvider` at index 0).
  3. Supplemental catalogs (`linkedReleasePages`, `topRefs`) attach in background tabs/dropdowns or below/with source chips without shifting scroll, changing `activeTopRef` once loaded, or stealing focus.
- **Federated search suggestions budget (Step 4):**
  - Show MusicBrainz suggestions as soon as they arrive (current behavior), and merge other enabled providers in place as they respond without reordering the row under the cursor.
  - Cap each provider at a **1.5 s** timeout and at most **5** hits; cache suggestion results for **24 h** per query.
  - Query Spotify only with an active session, and back off on HTTP 429.
  - Suggestions group **only by Tier 1 links** and **never** trigger Tier 2 network corroboration (Tier 2 runs only on the artist page).

---

## 3. Bandcamp single-release redirect handling & Artist vs. Label

### Single-release `/music` redirect (`bandcamp_artist_catalog.rs` & `bandcamp_artist_listing.rs`)
1. **Expected redirect behavior:** For single-release Bandcamp accounts, `GET https://<sub >.bandcamp.com/music` returns HTTP 302/301 to `https://<sub >.bandcamp.com/album/<slug>` or `https://<sub >.bandcamp.com/track/<slug>`.
2. **Transport boundary (`bandcamp_artist_http.rs:69–185`):** `fetch_public_html` already validates same-origin / approved-origin redirects up to `MAX_REDIRECTS = 3` and pins public DNS addresses. Preserve those guards unchanged.
3. **Parser (`bandcamp_artist_listing.rs:183–235`):**
   - Accept final post-redirect path matching `"/" | "/music" | "/music/"`, OR `"/album/<slug>"` / `"/track/<slug>"` (single non-empty slug segment, no extra path traversal) **when** the request originated from the artist `/music` listing and stayed on an approved origin.
   - When the final URL is `/album/<slug>` or `/track/<slug>`:
     - Still validate `script[data-band]` (`band_id`, `name`, `url_hints.subdomain` matching host), preventing fan/collection/daily/platform roots from passing.
     - Reuse the existing `extract_tralbum_data` parser (`crate::bandcamp`) on the HTML to build a 1-item `Vec<BandcampListingItem>` (`kind` = `Album` or `Track`, `id`, `title`, `artist` from `tralbum.artist` falling back to `band.name`, `source_url` = canonical final page URL, `artwork_url` from `art_id`). Set `is_label = false` (or from `data-band.is_label`), `incomplete = false`.
   - Do **not** let `parse_artist_listing` accept arbitrary album/track URLs when called from alias verification without confirming the request was for `/music` and matched `band_id` / `canonical_origin`.
4. **Friendly UI error states:** Map technical parser/HTTP errors (`"Invalid Bandcamp artist listing URL"`, `"Bandcamp artist page has no unique band data"`, etc.) to user-friendly messages in `ArtistPage` / `bandcamp_artist_catalog`: e.g., `"Couldn't read this Bandcamp page"` with a **Retry** button and **Open in browser** link (`sourceUrl`), keeping the shared page usable for other linked providers.

### Artist vs. Label separation
- **Treat "label" as label only when Bandcamp says so:** Use `data-band.is_label` or a cached `artistType === "Label"` (already surfaced via `BandcampArtistListing.is_label` and `ArtistPage.svelte:98`). A name mismatch alone (e.g., `"X & Y"` on X's own page, a band vs. member name, or a compilation) is **unknown**, not label.
- **Label presentation (`is_label` / `artistType === "Label"`):** Render the dedicated Bandcamp Label view showing label roster releases with each release's own `item.artist` attribution clearly displayed, without merging unrelated label artists into one artist profile.
- **In track links (`App.svelte::discoverArtist`):**
  - Check `provenance.bandcampArtistRelease` + `track.sourceUrl` origin.
  - When Bandcamp explicitly says **label** (`is_label` / cached `artistType === "Label"`): clicking the **artist** opens the shared artist view for `track.artist` through the normal resolver (*not* the label origin), and the track metadata/menu displays a separate **"Label: `<label name>`"** link targeting the Bandcamp label view (`provider: "bandcamp"`, `id: origin`).
  - When the origin is **unknown** (e.g., origin name differs from `track.artist` without `is_label`): open the artist through the normal resolver for `track.artist`, and offer a neutral **"From `<origin name>` on Bandcamp"** link (not `"Label: …"`).
  - When the origin is the **artist**: seed `discoverArtistRef` directly with `{ provider: "bandcamp", id: canonicalOrigin }` + name for crosswalk to MusicBrainz/other catalogs.

---

## 4. Shared matching contract (`docs/shared-matching-audit.md`) & Identity Matcher

Following `docs/shared-matching-audit.md#implementation-order`:
1. **Shared small comparisons first (Step 1):**
   - Frontend already shares `normalizeRecordingIsrc` and `matching-text.ts` canonical + Latin-folded name comparison. Ensure cross-language shared JSON fixtures (`docs/fixtures/`) cover canonical vs. accent-folded artist names, structured `ArtistCredit[]` (primary vs. guest/label roles, join phrases), Unicode NFC/NFD equivalence, and non-Latin marks.
   - Keep **search ranking** (Search folding), **catalog identity linking** (verified links / corroborated matches), and **playback audio acceptance** (native `recording_match.rs` evaluator) governed by separate gates as required by the audit.
2. **Album candidate selection & verification (Step 2):**
   - Decouple comparison tracklist access from `getReleaseTracks` library-copy preparation (`docs/shared-matching-audit.md:29`) so `ArtistPage` / `SearchPanel` compare provider tracklists cleanly and deduplicate fetches.
   - Include Bandcamp releases (once the route-ref filter at `ArtistPage.svelte:294` is removed) in `verifiedReleaseGroups` using the exact same `release-edition-proof.ts` ordered tracklist + credit proof, so a Bandcamp-only album stays playable and an album shared with MusicBrainz/Spotify/YTM groups into one edition-selectable card.
3. **Backend Artist Identity Resolver — Tier 1 & Tier 2 (binding spec, Step 3/4):**
   Extend `catalog_artist_crosswalk.rs`:
   - **Tier 1 — Exact verified links (auto-merge):**
     1. MusicBrainz `/ws/2/url?resource=...&inc=artist-rels` reverse lookup (§2, restricted relation types).
     2. MusicBrainz artist URL relations (`catalog_artist_identity_links`) + `expand_youtube_links`.
     3. Cached verified crosswalk mappings (`CROSSWALK_CACHE` + `ALIAS_CACHE`).
     Every Tier 1 ref carries provenance (`"Linked via MusicBrainz URL relation"`, `"Verified Bandcamp alias"`).
   - **Tier 2 — Corroborated matching (binding spec):**
     - **Goal:** link provider `P`'s artist `A_P` to seed identity `S` (which has at least one Tier 1 ref with a readable discography or top tracks) without merging namesakes. Candidates come from `P`'s artist search (**at most 5**).
     - **Name gate (necessary, never sufficient):** normalized names must be equal after NFKC, case fold, accent fold, collapsing `&/and/+`, stripping leading `"The "`, and punctuation fold; alternatively, equal to one of `S`'s MusicBrainz aliases. Discard candidates failing the gate.
     - **Corroboration rules (link only if one holds):**
       - **E1 (strongest):** >= 1 shared **ISRC** between `A_P`'s tracks (top tracks or first release page) and `S`'s recordings.
       - **E2:** >= 2 distinct shared **releases**, where each shared release has: normalized release title equal; year within ±1 when both have one; track count within ±2 (or both are singles); and title is **not generic** (exclude self-titled, artist's own name, `"Live"`, `"Greatest Hits"`, `"Best of"`, `"Demo"`, `"EP"`, `"Singles"`, `"Remixes"`, `"Untitled"`, `"Mixtape"`, etc., and any title <= 3 chars).
       - **E3:** >= 3 shared **recordings** (normalized title equal and duration within ±3 s) spread across >= 2 different releases (for thin-release providers like YouTube Music top tracks).
     - **Uniqueness:** if >= 2 candidates of `P` satisfy the evidence, link **none** and show `"Possible matches"` for manual user selection.
     - **Outcome & UI:**
       - Linked: cache **30 days** with evidence (e.g., `{rule:"E1", isrcs:[...3 max]}` or `{rule:"E2", releases:[...]}`), display `"Matched by shared releases"` / `"Matched by ISRC"`.
       - Passed name gate without corroboration: show `"Possible match"` chip with Find/Link action; **never** merge into top tracks or discography.
       - Nothing found: `"<Provider>: not linked — Find"`.
     - **Budget:** runs **only on the artist page, after first paint**, at most once per provider per **24 h** per seed (negative-cached), capped at **2 extra requests per provider**.
     - **Invariants (never):** never link on name alone; never link a label storefront as an artist; never override a manual unlink; never let Tier 2 alter playback audio acceptance.
   - **Manual link / unlink persistence (Step 5):** Stored in SQLite as a schema change with a versioned migration, a down-compat declaration (minimum version that reads it, per Engineering 6d), and backup/restore coverage.

---

## 5. Step-by-step implementation order, measurement & test fixtures

Each step uses **offline recorded fixtures only** (tests never hit the network; live checks are separate optional qualification) and gates on focused TypeScript (`vitest --maxWorkers=1`) and/or Rust (`cargo test` via CI) tests before moving on.

**App-speed measurement (Steps 2–3):** Using the existing timing hooks, record artist-page **time to first paint** and **time to supplemental-catalog settle** before and after Steps 2–3.

| Step | Scope | Key files | Test fixtures & assertions |
|---|---|---|---|
| **Step 1: Bandcamp `/music` redirect & friendly errors** | Allow `/album/<slug>` & `/track/<slug>` redirects from `/music` in `read_listing` / `parse_artist_listing`; map raw listing errors to friendly UI state + retry/browser fallback. | `src-tauri/src/bandcamp_artist_catalog.rs`, `bandcamp_artist_listing.rs`, `src/ArtistPage.svelte` | Offline Rust fixture: recorded HTML + final `/album/single-release` and `/track/one-off` URLs from `/music` parse as 1-item `BandcampArtistListing`; non-matching `band_id`/origin or `/fan/` still rejected; friendly error mapping test. |
| **Step 2: MusicBrainz `/ws/2/url` reverse lookup + origin-first Top Tracks** | Add `/ws/2/url?resource=...&inc=artist-rels` as Tier 1 in `catalog_artist_crosswalk.rs` (restricted relation types, <=2 URL variants, 1 MB URL + 1 MB artist budget cold / 0 warm, sharing `artist_alias_discovery` parser & `musicbrainz_rate_limit()`); support Bandcamp canonical origin in crosswalk; reorder `ArtistPage` `topOptions` so origin provider (`spotify` / `youtube-music`) leads without jump. | `src-tauri/src/catalog_artist_crosswalk.rs`, `artist_alias_discovery.rs`, `lib.rs`, `src/ArtistPage.svelte` | Offline Rust fixtures: recorded MB `/ws/2/url` JSON returning 1 MBID (valid relation type), ignored relation type, multi-MBID (ambiguous -> empty), 404 (cached 24 h negative), 503 (uncached retryable), and differing-name MB relation (still linked!). Frontend Vitest: Spotify-origin artist keeps Spotify top tracks first when YTM/MB arrive later. |
| **Step 3a: Pure-move split of `App.svelte` navigation helpers** | Pure-move refactor (zero behavior change, existing tests unchanged) extracting track/artist/album navigation helpers out of `App.svelte` (~9k lines) into dedicated `src/lib/*-navigation.ts` module(s) before Step 3b edits them. | `src/App.svelte`, `src/lib/artist-navigation.ts` (new), `src/lib/album-navigation.ts` | Existing `App.integration.test.ts` and `album-navigation.test.ts` pass unchanged. |
| **Step 3b: Remove Bandcamp filter & track-aware Bandcamp/Spotify links** | Remove `ref.provider !== "bandcamp"` at `ArtistPage.svelte:294` & `App.svelte:5898`; add Bandcamp branch in `discoverArtist` (`is_label` vs. unknown origin `"From <origin> on Bandcamp"` vs. artist) and `directCatalogAlbumTarget` / `openTrackAlbum` (pre-selecting Bandcamp edition + `"Plays from Bandcamp"`); fix Spotify track-ID artist resolution (`discoverArtist` reads `artists[]` by `track.providerId`, caches complete credits when matching, respects 429 backoff, and never falls back to a Spotify-only Search page — ambiguous name opens shared view with `"Choose artist"` chooser). | `src/ArtistPage.svelte`, `src/lib/artist-navigation.ts`, `src/lib/album-navigation.ts` | Vitest (`App.integration.test.ts` / `ArtistPage.test.ts` / `album-navigation.test.ts`): Bandcamp-playlist track opens Bandcamp edition; label-hosted track (`is_label: true`) separates artist link from `"Label: ..."` link; non-label mismatched origin opens artist + `"From <origin> on Bandcamp"`; Bandcamp-only album in shared view exposes Play/Download; Spotify track whose artist has two exact Spotify namesakes (*Gipsy Kings*) opens correct artist via track-ID read without Search page. |
| **Step 4: Shared matching contract Steps 1–2 + federated suggestions & Tier 2 resolver** | Finalize shared comparison/credit/ISRC fixtures across TS & Rust; decouple discography tracklist comparison from library-copy prep; add Tier 2 corroborated resolver (E1/E2/E3 binding spec) + federated `search_artists` / grouped `chooseArtistSuggestion` (MB immediately, 1.5 s / 5-hit cap, 24 h cache, Spotify session+429 backoff, Tier 1 grouping only) + per-provider Top Tracks status (`"YouTube Music: not linked — Find"`). | `src-tauri/src/artists.rs`, `catalog_artist_crosswalk.rs`, `src/SearchPanel.svelte`, `src/ArtistPage.svelte`, `src/lib/release-edition-proof.ts` | Offline Rust + Vitest fixtures: Nipsey Hussle YTM linked by E1/E2; two "Kaval" artists sharing only generic `"Live"` album not linked; namesake with 1 real shared release not linked (`Possible match`); 2 qualifying candidates -> none linked; manual unlink blocks auto-link; federated suggestions stay stable under cursor; Rita Payés & `$ome $exy $ongs 4 U` edition-proof fixtures. |
| **Step 5: Manual link/unlink schema migration + chip/provenance polish** | Add SQLite schema migration for manual link/unlink persistence with down-compat version metadata (Engineering 6d) and backup/restore coverage; add unified artist-chip secondary menu + provenance labels (`"Linked via MusicBrainz"`, `"Matched by shared releases"` / `"Matched by ISRC"`); return typed backend error codes (e.g. `bandcamp_unreadable`) instead of regex message matching in `friendlyProfileError`. | `src-tauri/src/storage.rs`, `backup*.rs`, `src/ArtistPage.svelte`, shared artist-chip component | Rust storage + backup/restore tests: manual link/unlink persists across backup/restore and blocks Tier 2 auto-links; down-compat warning metadata validated. |

---

## 6. Required regression cases

1. **Fulu Miziki on Nyege Nyege Tapes (Bandcamp label track):**
   - Track originates from `nyegenyegetapes.bandcamp.com` (`bandcampArtistRelease` + `sourceUrl`).
   - Clicking **Artist** opens the shared artist view for **Fulu Miziki** (not the Nyege Nyege Tapes label page); a distinct **Label: Nyege Nyege Tapes** link opens the Bandcamp label view with per-release artist attribution.
   - Clicking **Album** opens the exact Bandcamp release (or shared edition group pre-selecting the playable Bandcamp edition with `"Plays from Bandcamp"`).
2. **Nipsey Hussle search suggestion → YouTube Music top tracks:**
   - Typing `"Nipsey Hussle"` in Online artist suggestions returns a grouped suggestion carrying MusicBrainz + corroborated YouTube Music/Spotify badges (`chooseArtistSuggestion` passes all `linkedRefs`).
   - Opening the shared artist view displays Spotify, Last.fm, **and** YouTube Music top tracks (via Tier 2 corroborated YTM resolve when MusicBrainz lacks the `music.youtube.com` channel relation), or a clear `"YouTube Music: not linked — Find"` / `"Possible match"` control if uncorroborated.
3. **Spotify-origin artist with and without a MusicBrainz relation:**
   - *With MB relation (and with differing MB name):* opening from a Spotify playlist opens with **Spotify** top tracks first (zero layout reorder/jump), resolves MB via `/ws/2/url?resource=https://open.spotify.com/artist/<id>&inc=artist-rels`, and merges MusicBrainz, YouTube Music, Bandcamp, and Discogs sections with source chips (even when the MB artist name differs from Spotify's display name).
   - *Without MB relation (404):* falls back to Tier 2 corroborated matching; uncorroborated candidates are shown strictly as `"Possible match"` and never silently merged.
4. **Single-release Bandcamp artist (`/music` redirect):**
   - `/music` redirects to `/album/<slug>` or `/track/<slug>` on the same origin; `read_listing` / `parse_artist_listing` parses the 1-release discography cleanly instead of throwing `"Invalid Bandcamp artist listing URL"`.
   - Malformed/foreign redirects or non-band pages still fail closed with a friendly `"Couldn't read this Bandcamp page"` state + Retry / Open in browser.
5. **Spotify Library track with exact namesake artist (*Gipsy Kings* — *La Rumba de Nicolas*):**
   - Track has `provider: "spotify"`, valid 22-char `providerId`, and incomplete `provenance.catalog` credits; Spotify artist-name search returns two exact `"Gipsy Kings"` artists.
   - Clicking the artist resolves via the track's Spotify ID (`artists[]` in credit order), caches the credit set when names match `track.artist`, and opens the **shared artist view** seeded with that Spotify ref (origin-first) — never opening a Spotify-only Search page.
6. **Tier 2 corroboration boundary cases (§B):**
   - Two different artists both named `"Kaval"` sharing only a generic `"Live"` album: **not linked**.
   - Namesake with 1 real shared release title only: **not linked**, `"Possible match"` chip shown.
   - Two candidates both satisfying E1/E2/E3: **none linked**, `"Possible matches"` shown.
   - A manual unlink blocks Tier 2 auto-linking.
