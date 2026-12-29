<!-- Source: .cache/claude-navigation-research-20261130.md (2026-11-30, verbatim copy) -->

# Claude research: artist and album navigation is MusicBrainz-centric (2026-11-30, read-only)

Status: research only. **Not scheduled.** Nothing goes to Codex until the user approves.

## Root causes found
1. **Library and track artist links fall back to a name search, which is MusicBrainz-first.** `App.svelte::discoverArtist` (around line 5721) has typed branches only for:
   - YouTube Music native and featured credits;
   - Last.fm top-track refs;
   - provenance `catalog.artists` credits;
   - Spotify credits;
   - Subsonic and Jellyfin.

   A Bandcamp-playlist or Bandcamp-imported track (for example *N'Djila Wa Mudujimu*, artist on the Nyege Nyege Tapes label) has none of those. It falls through to `activeArtistName = track.artist` with `activeArtistRef = null`. ArtistPage then resolves the name through `searchArtists`, so it opens the MusicBrainz identity. The track's own Bandcamp origin, its `bandcampArtistRelease` marker or its source URL is never used.
2. **Artist search, including the search suggestions, queries only MusicBrainz and Discogs.** `artists.rs::search_artists` (line 743) calls `search_artists_for("musicbrainz")`, plus Discogs when a token is set. `SearchPanel::chooseArtistSuggestion` opens `result.artist` with no linked refs. Suggestions therefore always land on a MusicBrainz (or Discogs) identity, never on YouTube Music, Spotify, Bandcamp or the merged shared view.
3. **The shared view only merges what MusicBrainz links to.** `ArtistPage::supplementalArtists` (line 287) merges:
   - route `linkedArtistRefs`, with **Bandcamp explicitly filtered out** at line 294;
   - the profile's external links, through `linkedCatalogArtist`. This only maps MusicBrainz, Discogs, Monochrome, Spotify, `music.youtube.com/channel/UC…` and native Bandcamp URLs.

   For Nipsey Hussle, MusicBrainz evidently has Spotify and Last.fm relations but no `music.youtube.com` channel relation. So top tracks show Spotify and Last.fm, and YouTube Music is absent. There is no name- or ID-based cross-provider identity resolution beyond MusicBrainz URL relations.
4. **A Bandcamp album appears on MusicBrainz but never gets a Bandcamp play path there.** Release groups come from MusicBrainz, but Bandcamp releases are not merged (point 3). A release that's only playable from Bandcamp therefore shows as unplayable on the MusicBrainz page.
5. **"Invalid Bandcamp artist listing URL"** (`bandcamp_artist_listing.rs:187`): `parse_artist_listing` accepts only the paths `/` and `/music` *after redirects*. Likely cause: for artists with a single release, Bandcamp redirects `/music` to `/album/<slug>` (or `/track/<slug>`). The final URL fails the path check, and the user sees a raw validation error and an empty identity page. This is a hypothesis; confirm it with a fixture or a single fetch.
6. **Label vs artist.** Many Bandcamp tracks live on a *label* origin (`nyegenyegetapes.bandcamp.com`), not the artist's own origin. Linking "artist" straight to that origin would open the label. The UI needs to tell "artist" from "label/publisher" for Bandcamp sources.

## Suggested improvements, by impact
### A. One shared artist identity everywhere (highest impact)
- Make every artist entry point open the **shared view**: library rows, the album subtitle, search suggestions, now-playing, queue and history. Seed it with every ref we already have. Opening a single-provider identity should become an explicit choice ("View on MusicBrainz only").
- Build an **artist identity resolver** (backend): given a name plus any refs (source URL, provenance, ISRC-derived credits), return a ranked set of provider refs with evidence:
  - MusicBrainz URL relations;
  - Spotify, YouTube Music and Bandcamp search, matched on exact normalized name **plus** corroboration (a shared release title or ISRC, or overlapping top tracks);
  - Discogs.

  Cache the verified links, as the Bandcamp alias cache already does. Show unverified candidates as "Possible match", never silently merged.
- **Stop filtering Bandcamp out of the route refs.** Merge Bandcamp releases into the shared discography with the same edition-grouping rules used for partial credit, so a Bandcamp-only album shows a Bandcamp play/download action on the shared page.

### B. Track-aware links
- In `discoverArtist` and `openTrackAlbum`, add a **Bandcamp branch** that uses `bandcampArtistRelease`, the source URL origin and the band ID:
  - album link → that exact Bandcamp album page;
  - artist link → the shared view seeded with the Bandcamp band (if it's the artist) **and** a name-resolved MusicBrainz ref;
  - when the origin is a label, show "Label: Nyege Nyege Tapes" as its own link.
- The same goes for Monochrome and Soulseek or local files with tags: prefer the identifiers the track carries over a name search.

### C. Online artist suggestions
- Run the suggestion lookup through the same identity resolver as A, or at least federate MusicBrainz, Spotify, YouTube Music, Bandcamp and Discogs, and **group duplicates into one suggestion** with provider badges.
- Selecting a suggestion opens the shared view with all its refs as `linkedArtistRefs`.
- Keep the disambiguation text, and add a small provider badge row so the user can see what will merge.

### D. Top tracks
- When YouTube Music is enabled, always attempt a YouTube Music artist resolve for top tracks. Don't depend on MusicBrainz having a channel link. Show a per-provider status ("YouTube Music: not linked — Find").
- Present a merged top-tracks list (the recording-identity merge already exists for playback) with source chips, rather than separate provider lists.

### E. Bandcamp robustness
- `read_listing`: follow the `/music` redirect to `/album/…` or `/track/…` and treat it as a one-release artist. Parse that page's band data and present a one-item discography instead of erroring.
- Replace raw validation errors on identity pages with a friendly state ("This Bandcamp page has a single release" or "Couldn't read this Bandcamp page — open in browser") plus a retry.
- Add a Bandcamp **label** view that's distinct from the artist view (label rosters are already partially handled by `bandcampLabel`).

### F. Album navigation
- An album link on a track should open the **shared album/edition group**, pre-selecting the edition that matches the track's source (the Bandcamp edition for a Bandcamp track), with the other editions shown as alternatives.
- If only one provider can play an edition, say so on that edition ("Plays from Bandcamp"). Don't show it as generically unplayable.

### G. General UX consistency
- One "artist chip" component used app-wide, with the same click behavior (shared view) and a secondary menu: open on a specific provider, copy link, search downloads.
- Show where an identity came from ("Linked via MusicBrainz", "Matched by name and release") so merges are explainable and correctable.
- Let the user **link or unlink** a provider identity manually, persisted like the existing manual fields, for cases the resolver gets wrong.

## Suggested order if approved
1. E1 and E2 (Bandcamp redirect, friendly errors): small and self-contained.
2. B (track-aware Bandcamp links and album targets).
3. Remove the Bandcamp route-ref filter, plus Bandcamp releases in the shared discography (part of A).
4. C plus the identity resolver (A), with D riding on it.
5. G polish.

Each step needs focused tests, including the regression fixtures named in this file: Fulu Miziki on the Nyege Nyege Tapes label, the Nipsey Hussle suggestion → YouTube Music top tracks, and a single-release Bandcamp artist.

## Addendum: the user's requirement for artists opened from Spotify
User: "if i open an artist from a spotify playlist, or it was added from spotify, can show spotify top tracks first but should find other catalog providers as well for tracks, discography, etc"

**Current behavior:** `openSpotifyTrackArtist` → `discoverArtistRef({provider:"spotify", id}, "overview", [], name)`, with **no linked refs**. `supplementalArtists` only adds refs from the primary profile's external links. Spotify profiles carry no links to other catalogs, so the page stays Spotify-only.

**Requirement (applies to every origin provider, not only Spotify):**
- **Origin provider first.** The page opens on the provider the track or playlist came from, with its top tracks listed first, and nothing visibly reorders as other providers load.
- **Other catalogs are always resolved and merged:** MusicBrainz, YouTube Music, Bandcamp, Discogs, Last.fm and Monochrome feed tracks, discography (edition-grouped), collaborations and profile links, each with a source chip.
- **Cheap exact link to try first: a MusicBrainz URL reverse lookup.** `GET /ws/2/url?resource=https://open.spotify.com/artist/<id>&inc=artist-rels` returns the MusicBrainz artist that links that Spotify URL. From there, MusicBrainz's own relations give YouTube Music, Bandcamp and Discogs. The same reverse lookup works when the origin is a YouTube Music channel or a Bandcamp origin URL. This is an exact, evidence-backed link, so no name guessing.
- **Fallback:** when no MusicBrainz relation exists, use the identity matcher (name plus corroboration such as a shared ISRC, release or recording). Show weak results as "Possible match", never silently merged.
- **Cache the verified cross-links** (the same pattern as the Bandcamp verified-alias cache), so later opens are instant.
- **Tests:** a Spotify-origin artist with a MusicBrainz Spotify relation gets merged MusicBrainz, YouTube Music and Bandcamp sections, with Spotify top tracks first. Also cover a Spotify-origin artist with no MusicBrainz relation (fallback path, "Possible match" label) and one whose MusicBrainz relation points to a different name (still linked, because the URL relation is exact).

This fits into step 4 of the suggested order (the identity matcher). The MusicBrainz URL reverse lookup could be pulled forward as an early, low-risk step, since it gives exact links without new matching heuristics.
