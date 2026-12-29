# MusicBrainz lookups during search, browsing and matching

Paths are relative to `crates/burrata-providers/src` unless marked otherwise. This is a code review. Timing estimates use the supplied observations. No live requests were made. “No” means the current Lidarr adapter cannot supply the required evidence. “Partial” means it supplies some fields but cannot safely replace the whole call.

| File and line | What Burrata needs | Lidarr coverage | Expected gain |
|---|---|---|---|
| artists/catalog_search.rs:92,185,240 | Artist suggestions and first discovery page of artists or release groups | Yes for validated rows. A spare row signals more results. | When the mirror wins before 700 ms, avoid one official call per kind, about 0.6 s idle or 2.4–6 s queued. |
| artists/catalog_search.rs:291 | Subsequent search pages in official order | No offset or trustworthy total | None. Reuse cached batches of 100. |
| artists.rs:1073,1355,1441,3911,8717 · catalog_artist_crosswalk.rs:318,322 · lyrics_discovery.rs:249 · burrata-service/src/album_navigation.rs:2676 and catalog_artist_navigation.rs:245,466,550 | Exact artist, alias or credited edition, competing identities and complete lists | Partial. Search results can omit homonyms, alias metadata and joint credits. | None for decisions. One-page album candidates can already use incomplete results. |
| artists.rs:1806,2070,2177 | Portrait source URLs, profile, genres, tags, aliases and artist relationships | Partial. Explicit Wikidata or Discogs links could locate a cached portrait. The profile and relationship checks need official data. | Potentially one profile call for a thumbnail with a known link. Keep the official fallback. |
| artists.rs:708,2878,4672,4764,4823 · catalog_artist_crosswalk.rs:245 | Reverse URL lookup, exact external artist links and native YouTube Music relationship | Forward links already used when available. No reverse lookup or equivalent full proof. | Already saves one call for a usable forward link. |
| artists.rs:3064,4124,4203,4497,4524 | Last.fm recording check, artist tracks, collaborations, credits and videos | No complete recording browse or relationship graph | None |
| artists.rs:3567,3586 · lidarr_metadata.rs:188 | Representative edition, then tracks, labels, ISRCs and recording, work and event relationships | Validated single-artist groups already supply edition selection. Track details are incomplete. | Already saves the group lookup. The edition call remains. |
| artists.rs:3725,3736,3818,3869,4909 | Discography, edition lists, release credits, formats, labels and streaming links per edition | Partial. Group summaries lack authoritative paging, joined credits and edition links. | None for a complete page |
| artists.rs:738 · playback_sources.rs:13717,14122,14230 | Exact release ID, album title, medium, unique recording occurrence, track order and runtime for playback | Partial. The adapter validates positions and recording IDs from a group, then retains edition ID, status and date. No validated complete playback payload keyed by release ID. | Up to the reported 2.75 s on a cache hit if a future adapter can prove all fields. Full official track lists are already reused. |
| artists.rs:758,4543,4563,4584,4607 | Recording search, ISRC uniqueness, album song candidates and chapter matching | No equivalent recording or ISRC index | None |
| artists.rs:4410,4425,4452 | Classical work, composer relationship and aliases | No work graph | None |
| artists.rs:5026,5043,5090,5116,5143 | Spotify URL, exact release occurrence, verified artist and recording credits | No equivalent verified chain | None |
| artist_alias_discovery.rs:193,573,839,1806,3365,3957 · native_names.rs:515 · radio_song.rs:561 | Artist and recording aliases, native names, ISRC, runtime variants, Spotify links and group membership | Partial. Display names and sort names cannot prove these relationships. | None |
| lyrics_aliases.rs:300,326,627,655,688,711,732,751 · lyrics_discovery.rs:265 | Localized artist, release, recording and work aliases | No complete typed aliases | None |
| discogs_release_lexical_aliases.rs:326,426,473 · bandcamp_linked_album.rs:339,406 · musicbrainz_apple_disc.rs:762 | URL mappings, release search, exact edition and track credits | Partial. Missing release-level evidence and full credits. | None |
| artists.rs:5243 · metadata.rs:71,120 · burrata-engine/src/autotag.rs:1342,1395,1682,1788 | Metadata review and tagging with recording IDs, ISRCs, genres, labels and editions | Partial. Group summaries cannot fill the required metadata. | None |

## Paging and ranking

The display cache records the winning Lidarr page for the query, kind and page size for one hour. Subsequent pages start at official offset zero, drop MBIDs already displayed, then page through the remaining unique rows. The spare row is eligible in official order. A late mirror fill cannot mark a page as displayed. If the official request wins, normal official offsets apply. As with other cached searches, expiry or a changing upstream list can change the sequence.

The loopback comparison uses the five local search-name fixtures in opposite orders. The mirror rows are constructed from those fixtures. They are not live rankings. Exact names and aliases sort ahead of punctuation-normalized names and sort names. Equal ranks retain provider order. Cho Yong Pil exercises the sort name “Cho, Yong-pil” without mirror aliases. Ranking cannot recover an alias or artist absent from the response. Mirror aliases used for sorting are discarded before identity checks.
