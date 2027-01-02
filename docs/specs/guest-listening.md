# Guest listening (permissions)

A guest is a visitor who listens on their own device through a link. There are no access levels: each guest has a set of
plain switches, and the server enforces every one. New guests inherit the host’s defaults.

| Switch (plain label) | Values | What it allows |
|---|---|---|
| Saved music | on/off | Browse and play the tracks the host saved, as Tracks, Albums and Artists |
| Jellyfin, Subsonic | on/off each | The same views over that server's catalogue |
| Playlists | None, Selected, All | The host's playlists and the tracks in them |
| Search online | on/off | Search YouTube, SoundCloud, Bandcamp through the host's matching; works with the library hidden |
| Use AI to find songs | on/off, default on | Let the server ask its configured matching service for songs the guest may play. This can send song details and cost money. |
| Most AI requests a day | No limit or a positive whole number | One server allowance for all guests, including party guests. Resets at midnight UTC. |
| Your playback | Listen on their own device | Ordinary guests cannot control host playback or add to the host queue, even with a saved playback grant. Party guests use the existing Party routes for host queue interactions. |
| Playlists in their browser | on/off | The guest keeps playlists in their own browser (no server effect) |
| Save their playlists on your server | on/off | The guest may create a playlist on the host (`create_playlist`) and add tracks to that playlist only; it is not a way to edit other host playlists |
| Export playlists | on/off | Export a playlist they can see |
| Edit your playlists | None, Selected, All | Add, append and move entries |
| Remove songs | off by default | Remove entries from visible, editable playlists. The host or the same guest with permission can undo the most recent guest removal while the server is running and the playlist order is unchanged. Files, library songs and playlists stay. |
| Your radio stations | None, Selected, All | Share saved stations in Radio. Existing records and Listen only start at None. The playlists and parties preset uses All. |
| Use your connected services for better matching | on by default | Send searches and song details to Discogs and Last.fm for public matches, credits, artist and album pages and similar artists. |
| Save to their device | on/off | The guest's browser may keep a copy of a track it may play |
| Download on your server | on/off | Ask the host's server to download |
| Spotify sign-in | Off, Matching and metadata, + Spotify search, + my Spotify playlists | The host makes the calls; the guest never receives the credential |
| YouTube sign-in | Off, + my YouTube playlists | YouTube search needs no sign-in and stays under Search online |
| Beats and visualizations | on/off (on for new guests) | Beat views (grid, pulse, ring, beat-timed spin) and BPM for songs the guest plays in its own browser. See "Beats and visualizations" |
| Time limit | 1 hour, Today, Until stopped | Session lifetime |
| Require a code | on/off | A guest can join only with the typed or followed code (default: off, the open link works). Enforced by the host; see "Admission and the code" |

With Search online, typing sends the search text to public catalogs for artist suggestions.
Listening and party guests use the public sources allowed by `search_source` that support
`catalog_artist_suggestions` without a key or account. Deezer supports suggestions even though
its regular search returns tracks only. iTunes has no artist suggestion lookup. Discogs needs
the host's key. Only listening guests with Spotify matching or higher can get Spotify suggestions.
Each source shows results as they arrive. After a failure or a 1.5-second timeout, the client
pauses MusicBrainz suggestions for 15 seconds. The list fits above the phone keyboard.
Choosing an artist at a party or a Deezer suggestion searches for the artist by name.

Never for a guest, whatever the switches say: deleting files, library songs or host playlists, settings, sign-ins (the credential itself), history, notes,
bookmarks, other guests, device pairing, sharing, and anything that needs a confirmation.

## How it works

* `crates/burrata-daemon/src/guest_access.rs` holds the switches and `gate`: deny by default, an explicit tool list per
  switch, arguments checked (playlist ids, search sources, provider). `filter_result` trims `list_playlists`;
  `may_stream` decides streams and the download route.
* `aiMatching` defaults on for older records and both presets. The party has its own owner-controlled
  switch. The daily value `dailyAiRequests` comes only from the default policy. A missing or null value
  means no limit. Only a live guest playing an authorized song can use the server's normal resolver.
  It rechecks the grant and server switch before spending, including when a party song plays on the host.
  Browser preloads and signed links never ask. Guests see the unverified mark but cannot reject a match
  because that changes the server's choice. The guest receives no prompt, model, price or credential.
* The switches live on the guest's token record (additive field). The host's default for new guests is stored in the
  token file (`guestPolicy`). With no policy set, a new guest gets `new_guest_default()`, which is what the settings
  page shows: search online, connected Jellyfin and Subsonic libraries, playlists in the browser, for today.
* A guest record without switches shares nothing. Older switches (`library`) are mapped to the current ones and never
  reach a media server. Names starting with `guest-` are reserved: `token create` and `POST /v1/tokens` refuse them.
* Tools (manage scope, one path for desktop, web and Android): `get_guest_access`, `set_guest_access` (one guest, or
  the default for new guests; `permissions: null` clears the default), `give_guest_lasting_access` (a guest becomes a
  paired device under Your devices). Removing a guest uses `revoke_paired_device`.
* A party is a preset of the same set (`GuestPermissions::party_preset`). Party guests keep their stricter tool
  list; their library reads run through this gate and the same guest scope, under the party's record.
* Tests: `guest_access.rs` unit tests (per switch) and `tests/guest_access.rs` (end to end: hidden playlists, owner
  routes, streams, download, per-guest updates, lasting access).

## What a guest's library lists may say

- Rows, counts, totals and order come only from listings the switches permit
  (`crates/burrata-store/src/storage_guest_scope.rs`). The owner's entity tables, local file matching, play history,
  notes and tempo edits are not read. The host's own metadata edits apply to saved music only.
- A list's own order is artist, album, disc, track, title (an album: disc and track), never the order or time of saving.
- Track-list arguments are an allow-list by name and value (`refuse_private_page_arguments`): no sort by date added,
  tempo, key or plays, and no filter by the host's files, notes or import source.
- Albums and artists are grouped from each track's own fields and carry no artwork address; covers come from the guest
  artwork route by track id.
- A shared playlist view searches and filters only what its rows show.

## Slice 2: what the guest browser knows and keeps

- `get_my_permissions` (read scope, allowed for every guest) returns the caller's kind (owner, device, party, guest) and, for a guest, its switches and expiry. The page only uses it to hide what the server would refuse; the server still enforces every switch. `src/lib/my-permissions.ts` maps it to the flags the page gates on; `webDevice.allowed` exposes them (owners and paired devices are unrestricted). First use: "Download to this device" shows only with Save to their device.
- Own playlists live in the guest's browser (IndexedDB, `src/lib/guest-playlists.ts`): create, add, remove, rename, delete, export as JSON. Nothing reaches the server.
- With Search online on and a Spotify level of "+ Spotify search" or higher (the levels that allow `get_remote_track`), a guest may play any public Spotify song by its id, by matching it to public audio, never through the host's Spotify account; Save to device keeps it. Lowering the level or switching Search online off refuses at once, and the remembered song is hidden. Its details are looked up as `get_remote_track` does (never the host's saved or edited copy) and cached for a day; the cache permits nothing. `get_track` counts every Spotify id it is asked for, cached or not, and `get_remote_track` each call (60 a minute per guest). Lookups that really go out to Spotify also share one limit for all guests (60 a minute); the host's own lookups do not count and are not held back by it, and Spotify's Retry-After (up to an hour) is waited out for everyone. A lookup that cannot be made just now (rate limit, timeout, signed out) is not a refusal: it answers BUSY (503 when streaming), downloads retry it, and the page says the host is busy. The records route gives no listing for Spotify ids, so neither shows what others have asked for. Party guests have none of this.
- A web guest's listening history and likes stay in its browser (`src/lib/guest-store.ts`, one localStorage key per play and like, 500 plays). They belong to that browser and host (the host's `hostId` from `GET /v1/web/session`): a guest who joins again continues them, so the next guest on the same browser sees them too (the owner's choice). Another host at the same address does not inherit them. `src/lib/guest-personal.ts` answers the history and favorite commands from them inside the guest's transport, so the normal History page, Liked Songs page and hearts work; the host stores none of it and its own history and favorites stay refused. To hide what the guest may no longer hear, the page sends the ids of the remembered songs to `POST /v1/web/records/visible` (listening guests only, one slot of the guest's request budget, up to 500 ids); the host only reads and does not store them. Hidden records are kept; Clear history removes them too. Liked Songs has no clear-all. A song is kept with what is needed to show and replay it, without signed links, logins or file paths; replaying asks the server's permission as any play does. Like guest playlists, records stay in the browser when the access ends or is revoked. Party guests have neither.
- Save to the host's server is the switch "Save their playlists on your server": `create_playlist` is allowed only with it. The playlist the guest creates is added to that guest's library and edit lists (and nothing else is), so the guest can then add tracks to it and no other playlist.
- Not built here (needs a certificate and name-resolution change): a link on the host's `.local` name. Links keep using the host's chain URL (fixed port, LAN address fallback).
- Party still uses its own tool list for what is not a library read.

### Radio lyrics

A listening guest with Search online can name a song heard on radio by title
and artist. Send `visibleTrack.radio: true` and numeric `durationSeconds: 0`
when the broadcast metadata has no song duration. Radio lyrics are untimed and
come from public named-song search.

## Word lookup in lyrics

Listening guests may read installed dictionaries. Search online also allows
`lookup_word_online`, like lyrics. The server sends only the word and its forms to
English Wiktionary. Language choices stay the same. This grants no translation,
AI, paid service or dictionary management. Party guests have no lookup.

The server shares a one-day cache of pages and misses. In a rolling minute,
allow four outgoing requests per guest and six across guests, including base
words and retries. Stop guests after ten total requests including the owner's.
The owner bypasses these limits. Everyone observes Wiktionary’s Retry-After.
Cached pages remain available during a wait.

## What a party shares

`PartySettings.libraryAccess` is the record guests have: saved music, and playlists None / Selected / All. Default:
nothing (online search only). It is enforced on every library read, search, artwork, stream and add-to-queue, and a
change applies at once, including to open streams. "All" is every ordinary playlist (`party_shared_playlists`), never
a deleted, system, history or browser-imported one. The older `shareLibrary` switch, stored or passed to
`set_party_settings`, means saved music with playlists "selected" and none chosen; it never means all. Jellyfin and
Subsonic are not part of a party. The party page reaches what is shared through its library search.

## Limits on every guest

* Missing Spotify access means Matching and metadata. Explicit Off stays off. The connected services switch
  controls Discogs and Last.fm separately from Spotify levels. Playlist reads on Spotify and YouTube require
  separate grants, off by default. Matching uses public catalog data only. Credentials and account identifiers
  stay on the server. No profile, listening history, personalized recommendations or account writes.
  Guests share provider limits and cooldowns. Discogs and Last.fm each allow at most 12 guest requests a minute.
* Never notes or radio history. Search online grants public directory access independently of saved stations.
  Share only exact built-in streams and saved Radio Browser addresses verified against the server’s directory
  search results. Custom addresses, unverified edits, multi-segment stream paths, credentials, query strings,
  fragments, suspected tokens and private addresses are excluded. The proxy checks resolved destinations
  and refuses redirects for shared stations. Guests receive station names and IDs, station-announced
  tags and sanitized artwork. No guest recognition runs. At most three guests listen to radio, one stream each.
* Guests have a separate conversion limit (default two, one per guest), apart from the host's two. Guests' converted files use at most half the disk
  budget; two yt-dlp listings at a time; server downloads: shared or public songs named by id
  (never rows), 100 a call, two running.
* 200 live guests and 200 party guests (a full server refuses, nobody is signed out); 60 joins from one address in
  ten minutes.

## Slice 3: host UI and links

- Settings → Devices and Sharing → Guests (`src/GuestAccessSection.svelte`, shown while sharing is on): the "Let guests listen" switch (on = minimal policy, off = clears it), one row per permission for new guests, the Spotify and YouTube single choices, how long guests stay, "Ask guests for a code", and the guest list with "What they can do" (the same rows per guest), "Give lasting access" and "Remove". The editor is one component for the defaults and each guest.
- Links are not announced by name (no mDNS): guest links use the IP address and the fixed port. Browser storage is per origin, so the pane advises a DHCP reservation, and the guest page shows `ADDRESS_CHANGE_NOTE` ("If the address changes, export your playlists first") beside their playlists.

## Admission and the code

One normative description of how a guest gets in (the code behaviour is enforced in `crates/burrata-daemon/src/web.rs`, the
`pair` handler, and `GuestPolicy` in the token file):

* **Code required** ("Ask guests for a code" on): the code-free open-link sign-in is refused with `INVALID_CODE`. Only the
  current invite code, typed or followed from the QR/link, admits a guest. Turning the option on while admission is open
  creates a code; turning it off removes it.
* **Code optional** (the default): the guest-entry link (`/#guest`) admits a guest without a code while admission is open
  and unexpired. A correct code is also accepted. A wrong code is always refused and counts against the attempt budget.
* **Stopping admission** revokes guest listening sessions and codes; guest entry then answers "closed".
* **Expiry**: admission closes at its deadline (local midnight by default); new sessions end by that deadline.
* **Restart**: defaults persist; admission reopens only when the owner enabled "Keep guest access open after restart",
  and then only an open, unexpired admission with its original code and deadline. The switch sits beside the on/off
  state and saves at once.
* Tests: `crates/burrata-daemon/tests/guest_access.rs` (permanent entry and stopping admission, restart preference and
  explicit closure, admission changes with attempt auditing, and the required-code refusal) and `tests/web.rs`
  (`INVALID_CODE` for a wrong code).

## Beats and visualizations

One switch, `beats`, changeable while the guest's page is open. The page is the normal one with a permission
check (`pageCapabilities().beats`); the server’s party has its own switch, initially copied from guest defaults. Both use the same bounded analysis.

* **With it on**, a listening guest gets the full Display menu and the beat views through the paired devices' path
  (`stream/sign` returns a `beatKey`, `get_stream_beats` polls it). Presets and display choices are kept in the
  guest's browser only. Radio has no beat analysis. No key is computed. Guest taps stay in that browser.
* **With it off** (or unknown), the Display menu holds only the choices that need no analysis (background, tint,
  square or record at a still or 33⅓ rpm turn, layout). No beat control is shown and no `beatKey` is issued.
* **Same authorisation as the stream**: a ticket is issued only from a signed, probed link the guest was allowed,
  and any change to that guest (switches, scope, pause, removal) ends the ticket. A change made during a song
  applies to its beats from the next song loaded.
* **Songs the host shares with this guest** (the check made for playing them, repeated before the store is read): the
  host's saved beats of exactly that audio answer the first poll. Such lookups read one file at a time, for at most 10 s;
  a file that has not changed is not read again. The host’s corrections stay private.
* **Any other song: nothing of the host's is read.** The answer comes from an analysis of the audio the guest is served,
  or from the guests' cache: results computed for guests only, in memory (512 songs, 7 days, gone at a restart), keyed
  by source, encoding, duration and conversion, and only where the encoding is known. A public-source play therefore
  answers the same, and as fast, whether or not the host has analysed the song. A cached answer can show that some
  guest had the song's beats computed before; it never says who. Nothing a guest does is written to the host's store.
* **Bounded**: one guest analysis at a time for all guests; at most 4 songs waiting (longest waiting first); 12 new
  songs per guest in 10 minutes; 60 polls a minute; 4 tickets per guest and 32 for all guests (never taken from the
  host's); captured audio up to 64 MiB, separate from the host's; songs of 8 s to 15 min; the longest model
  context is never used (at most Balanced); skipped under 512 MiB free memory.
* **It gives way**: lowest thread priority, never queued ahead of a paired device, and dropped as soon as the host's
  analysis wants the song slot or the model (it starts again later). Skipping, leaving (8 s lease) or switching the
  switch off cancels the job.
* Refusals are silent in the page: no beats are drawn.

## Guest playlists screen

`src/GuestPlaylistsPanel.svelte` (mounted for guests with the browser-playlists switch) opens from the track menu's "Add to my playlist (this browser)…" or the `burrata:guest-playlists` event. It lists the guest's playlists, creates one, adds the chosen song, exports as JSON, deletes, shows `ADDRESS_CHANGE_NOTE`, and offers "Save on the host" only with the Save their playlists on your server switch (shared `create_playlist` and `add_tracks_to_playlist`; the host enforces).


## Permanent guest entry

In Devices and Sharing, **Guest QR & link** starts sharing if necessary, opens guest admission with saved
defaults, and shows the QR and Copy link together. Reopening an active invite keeps its code and deadline.
The link ends in `/#guest` and points to the guest entry on this host. Opening **Guest permissions** alone
leaves network visibility and admission unchanged. The minimal defaults grant no capabilities,
close the window at local midnight, and leave the code optional. A code, when required, is shown to the owner
separately from the QR. New sessions end by the admission deadline. Stopping admission revokes guest listening
sessions and codes. The link stays the same while the host keeps the same browser address. Defaults persist
across a restart, but admission closes unless the owner enabled **Keep guest access open after restart**.
That option restores only an open, unexpired admission with its original code and deadline. It does not change
which networks can reach the link. Party admission and paired devices keep their own controls.

Selected playlists are filtered before pagination and in the sidebar list. Guests can page tracks in a shared
playlist and stream tracks belonging to one. The Spotify and YouTube playlist switches also expose the
corresponding account playlist sections in the guest sidebar.

## What a guest can tell about the host's library

A guest's answer depends only on what was shared with them, what guests looked up, and the public internet. Songs guests
name by a public id are read from guest listings, never from the host's catalog: public fields only (the explicit mark
included), renewed on use, at most 20,000 (about 15 MB), the longest unused dropped first, kept when a guest is
revoked. Songs named by a guest playlist or now in a
queue are outside the cap and kept by cache cleanup. A guest's lookup never writes the
host's catalog; a row is made, and never changed, when the song is put into the host's queue or a playlist. Server
downloads are planned from the checked rows. Guests add to playlists by id only. An unknown YouTube, Deezer or iTunes
song is looked up by id, paced over all guests; for other sources the guest page repeats the search, concert or album
request and accepts only the same song. A buffered search cursor is signed for the caller it was issued to; another
one starts the search over and says so (`restarted`), and the list is replaced.
One guest can add at most 10,000 different songs that are not shared with them to queues and
playlists; after that every add of an unshared song is refused, whether or not the host has it. Catalog rows are never
removed because of guests. Album songs take their names from the provider's answer. Stored guest listings hold no
artwork address and only fixed-host page addresses; connections for playback refuse non-public addresses, also after
redirects. Known limits: provider page caches (search, artist and album pages) are shared with the host, so a page the
host opened earlier can answer faster. A party says another version is playing only for an automatically chosen
source, so its absence can follow from the host's own choice.

## Party roles

See [Party roles](party-roles.md) for the authority table and handoff protocol.
A listening guest with `canStartParty` can open an empty party on this server.
The starter keeps their listening session and its original permissions. Ending
the party removes the additional party access. Starting again while a party
is active neither joins it nor changes who controls it. Blocking the starter
replaces the party link. Connected guests keep their sessions.

A party host uses `party_control` with the current party ID and revision.
Only the server owner can change `libraryAccess` or its older spelling
`shareLibrary`. Host edits last for this party. A host can end a party without
saving anything to the owner's playlists. Removing a party member also
withdraws their party streams. Queue occurrence IDs added by guests are
remembered across parties without retaining guest names in that preference.

Guest and party permissions share the library editor. A guest host can
edit party rules without seeing owner-only sharing controls. A restored
party does not reopen a closed listening link. If the starter’s listening
session is paused, the same cookie has only party access until the party
ends or that session is removed. See [recovery](party-roles.md#recovery).
