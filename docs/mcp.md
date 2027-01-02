# Burrata MCP bridge

Burrata includes a local stdio MCP server that exposes the app's automation tools to MCP clients. It reads the authenticated loopback endpoint from the app's `automation.json`, loads the current tool registry, then forwards calls to Burrata. The bearer token stays in the local discovery file and authorization header; it is not included in MCP tool metadata or stdout.

The bridge uses the official TypeScript SDK stable v2 packages `@modelcontextprotocol/server` and `@modelcontextprotocol/client` (2.3.1). The server uses the SDK's `serveStdio` transport and imports each advertised JSON Schema from the app registry. See the SDK's [stdio guide](https://github.com/modelcontextprotocol/typescript-sdk/blob/main/docs/serving/stdio.md), [tools guide](https://github.com/modelcontextprotocol/typescript-sdk/blob/main/docs/servers/tools.md), and [package/version listing](https://www.npmjs.com/package/@modelcontextprotocol/server).

## Start and test

Launch the bridge from the project root. Burrata can start before or after the bridge.

```sh
npm install
npm run mcp:start
```

The app writes `automation.json` into its Tauri app-data directory (`$XDG_DATA_HOME/org.burrata.discovery/automation.json` on Linux when `XDG_DATA_HOME` is set; otherwise `~/.local/share/org.burrata.discovery/automation.json`). The bridge reads the `url` and `token` properties from that file. `BURRATA_AUTOMATION_FILE` can point to another discovery file when running the bridge directly, mainly for tests.

The bridge always exposes `get_bridge_status`, including when Burrata is closed. MCP `ping` checks that the bridge responds. `get_bridge_status` rereads discovery and refreshes the authenticated registry. A registry request has a five-second timeout. The status reply omits endpoints, credentials, file paths, and tool details.

An `appConnection` of `connected` and a `registry` of `current` mean the bridge loaded the current app tool list. When the app is unreachable or rejects discovery credentials, only `get_bridge_status` is available. It reports `registry: unverified` and a connection state such as `discovery_unavailable`, `connection_refused`, or `unauthorized`. If the endpoint or credential changes during verification, the call returns `DISCOVERY_CHANGED`. Check status and refresh the list before trying again. A reply from a superseded connection is withheld and the bridge returns `CALL_OUTCOME_UNKNOWN`. Check the operation status before repeating a request that may have reached the app.

The bridge refreshes on tool listings and calls. After the first such request it also checks for changes while idle. The checks run every 30 seconds while connected and back off from 5 seconds to 1 minute while disconnected. Apps that support conditional command listings can confirm an unchanged, authorized registry without resending its schemas. The bridge keeps that listing only for the verified endpoint and credential. It requests a view filtered by the app’s current Read, Control and Manage settings using `X-Burrata-Available-Tools: 1` on `/v1/commands`. Older apps can continue to return their full listing. When the advertised list changes, the bridge sends the MCP tool-list change notification. Clients that support it can refresh automatically after Burrata starts or restarts, or when the authenticated registry adds, removes, or changes tools. If the client still shows stale tools after `get_bridge_status` reports `current`, use its tool refresh command or reconnect its Burrata MCP server.

Burrata's `get_app_status` reports app state and requires a connection. App tool calls normally allow up to 65 seconds, with longer limits for tools that specify them in the registry. A refused connection returns `PLAYER_NOT_RUNNING`. A timeout or other network failure returns `REQUEST_TIMEOUT` or `NETWORK_UNAVAILABLE`. The bridge sends each call at most once. If a call may have reached the app before the connection failed, check the operation's status before trying it again.

## Available tools and permissions

The live app registry is authoritative. It exposes library and playlist reads, catalog/artist search, unified music discovery, chapter inspection and playback, autotag review, audio-source search and `inspect_audio_source`, playback and playlist controls, playback-history search and lookup, download-job management, analysis, and local Mixxx playlist export. The audio workflow is explicit: search, inspect the chosen candidate and its formats/chapters, then pass that candidate to `download_candidate`; chapter IDs can be supplied when selecting chapters. For example, import a current Beatport Top 50 in Burrata, read its saved playlist, compare exact audio candidates for selected tracks, then export the resulting collection's local files for Mixxx. Track search supports the library, MusicBrainz, YouTube, SoundCloud, Soulseek and Monochrome. Beatport and Traxsource are imported chart sources rather than searchable catalog providers. See [discovery, chapters, and autotagging](discovery-chapters-autotag.md) for the added tools and their boundaries.



The optional native YouTube sign-in status includes a host-only `youtubeLoginPage` classification (`music`, `google-accounts`, `youtube-www`, `other`, or `unavailable`); it never returns the current URL or page contents. If Google sign-in finishes on its own origin, call the Control tool `return_youtube_login_to_music` explicitly after signing in. It requires the owned window to still be on the exact HTTPS Google accounts origin and a valid allowlisted YouTube authentication cookie, then navigates only to the fixed Music home page. Call `confirm_managed_provider_account` after Music loads. Bounded Linux verification has confirmed one YouTube account, an own-playlist listing and a selected playlist with 240 occurrences; this does not qualify other accounts, completeness, expiry or writeback.

Remote playlist tools use the app's configured provider transport; the browser companion is an optional browser-based path, not a universal requirement. The app-managed provider session supports Spotify and YouTube account requests after the user signs in and confirms the account in Burrata. On builds with the native transport implemented (currently Linux and macOS), its native WebView HTTP transport can be opted into in Settings → Connections; the choice persists, and `BURRATA_EXPERIMENTAL_NATIVE_PROVIDER_SESSION=1` is a development override. When that transport is enabled, requests run on demand without keeping an external browser open. The native provider session requires confirmed credentials in the OS keyring; if secure storage is unavailable, confirmation fails rather than routing credentials through MCP. MCP never asks for the streaming password. When app-managed native access is not selected or supported, the configured browser-based transport remains available, including the browser companion path.

Implementation support and live qualification are separate. The current implementation routes Spotify and YouTube provider requests through the configured session/transport. Live Spotify reads through the app-managed path are qualified to one Linux account. Bounded Linux verification also confirmed one YouTube account, an own-playlist listing and a selected playlist with 240 occurrences; this does not qualify other accounts, completeness, expiry or writeback. These results do not establish broad account, platform or write qualification. With an available Spotify session, `discover_music` searches Spotify tracks, artists, albums, playlists and profiles. `get_remote_artist` reads an artist and a page of releases, while `get_remote_album_tracks` reads album tracks; both accept validated Spotify IDs and bounded decimal-string cursors that can be passed back unchanged from `nextCursor`. YouTube discovery can search public playlists and channels, and the existing track and video searches remain available. `list_remote_playlists` browses a provider's playlists; `import_remote_playlists` starts an import job, which can be checked or cancelled with `get_remote_playlist_import_job` and `cancel_remote_playlist_import`. `refresh_remote_playlist` updates an imported snapshot. Playlist write sync is separately opt-in for each provider in Connections and remains review-gated. `search_remote_playlist_writeback_candidates({bindingId,localTrackId})` searches the bound provider for one local track and returns expiring review tokens. `get_playlist_sync_preview({bindingId,reviewedMatches?})` returns proposed changes; optional `reviewedMatches` contains explicit `{localTrackId,candidateToken}` pairs, never raw provider URLs or IDs. The service rechecks token expiry, account, binding and local metadata. `apply_playlist_sync_preview` applies a saved preview after checking any supplied reviewed change set against the plan. Imports and refreshes require Control permission; preview is Read, and applying a preview is Manage. Playlist write implementation does not itself establish live write qualification.

`get_remote_track` is a read-only Spotify lookup that requires an available Spotify session and an exact 22-character alphanumeric track ID. `get_remote_artist` and `get_remote_album_tracks` use the same session and validate the Spotify ID and numeric cursor. Burrata checks the returned account and catalog identity, then returns normalized metadata without importing or saving it to the local library.

`repair_spotify_durations_public` is an explicit Control action that fills missing durations in local Spotify catalog metadata using public Spotify track metadata. It does not require a Spotify account and does not write to remote playlists. Each call processes at most 300 rows or 60 seconds and returns only `changed`, `processed` and `complete` counts; call it again to continue an unfinished batch. Use `public_spotify_duration_repair_running` to check status and `cancel_public_spotify_duration_repair` to stop an active run. The MCP bridge allows 75 seconds for the repair call; other calls retain the 65-second default. Public endpoint rate limits may delay retrying.

`discover_music.cursor` can contain buffered results from earlier pages. Its shared maximum is 2 MiB at the tool schema, request validation and cursor decoder. The authenticated automation request body allows a bounded 64 KiB for the JSON envelope around a maximum-size cursor.

`list_track_files` returns local files linked to one track, and `set_preferred_track_file` selects the preferred file for playback. File selection requires Control permission. Local file paths are returned only by the explicit track-files tool.

`queue_tracks {trackIds, mode?, origin?}` queues saved tracks. They are
user-queued by default (`origin: "userQueued"`), the semantics of the UI's
"Play next" and "Add to queue": `mode: "next"` puts them first in Next up and
`mode: "append"` (default) after the last Next up track, not at the end of the
whole queue. Starting another list keeps unplayed user-queued tracks next up.
`origin: "context"` instead treats them as part of the current context
(`append` adds at the end of the whole queue, `next` right after the current
track). `mode: "replace"` replaces the whole queue (origin is ignored); when
enough tracks were dropped, `playback_state.queueUndo` offers a `token`, and
`restore_queue {token}` (Control) puts back the discarded queue, its order,
Next up tracks, current track and position. The token is single-use and expires.

`snapshot_queue` (Control) saves the whole queue server-side and returns
`{snapshotId, queueTotal, currentIndex, position, paused, createdAt}` (not the
queue). It includes entries that exist only in the queue (for example YouTube
autoplay or Mix continuation tracks with their provenance), occurrence IDs,
Next up marks, shuffle and repeat. The last five snapshots are kept in memory
for the app session; an empty queue cannot be snapshotted.
`restore_queue_snapshot {snapshotId, resume?}` (Control) replaces the queue with
the snapshot at its saved index and position; `resume` true plays and false
stays paused (default: the state when the snapshot was taken). Snapshots are
reusable, and the replaced queue gets a normal `queueUndo`. Radio station
sessions are not captured.

When `playback_state` reports `lastSourceFailure.playAnyway` (a YouTube candidate held back only by metadata differences), `choose_play_anyway_source` with that `trackId` and `playAnyway.candidateId` stores it as the user-chosen, unverified source for the recording; `clear_user_chosen_playback_source` forgets the choice. Both require Manage permission. An offer exists only when the best extracted (or, failing that, ranked) YouTube candidate has metadata-level blockers alone: the runtime agrees within the normal tolerance, the title agrees (or differs only by one unclassified caption annotation such as `[Lyric Video]`, `(KOR/ENG)` or the album name in brackets), and nothing conflicts. Unknown or partial artist credits do not withdraw it; another named artist, another version (live, remix, cover), another title, a runtime conflict, an ISRC or work conflict, a preview or a full album always do.

A song that no other step finds can play from a YouTube playlist of its album, or from its part of a full-album video. Burrata does this by itself only when the match with the album's track list is certain enough; such a source is never verified. `lastSourceFailure.albumSources` is true when it found only unsure ones. `find_album_sources` with a `trackId` lists the playlists and videos found for that song's album, and `set_album_source` with `decision` `choose`, `refuse` or `clear` uses one of them, never uses it for this album, or takes either back.

Automation runs only through the local stdio bridge to a running Burrata app; there is no remote HTTP MCP endpoint or embedded AI service. Read access is on by default. Playback/playlist control is on by default and can be disabled in Burrata's **Settings → AI control · MCP**. Download and audio-analysis management is off by default and must be enabled there. The bridge can export a playlist file for Mixxx from local audio; it does not control a live Mixxx deck. Browser chart imports are performed in Burrata's UI. Remote Spotify and YouTube playlist tools use the configured provider transport described above; an external browser companion is only one available path.

`get_automation_audit(limit)` returns up to 1,000 recent control and manage calls
from the current Burrata process, including the tool name, token scope, timestamp
and outcome code. Entries contain no arguments or response payloads. The log is
kept in memory and clears when Burrata restarts.

Run the real-client transport and authentication regression tests with:

```sh
npm run test:mcp
```

### UI-driving tools are off by default

Tools that act on the visible window (`search_ui`, `navigate_ui`, `capture_main_ui`, `inspect_playback_layout`, `resize_app_window`, `set_player_panel`, `interact_queue_ui`, the search-card tools, `play_search_result`, the loaded-release and loaded-playlist download tools and the provider login helpers) are hidden from `/automation/tools`, `/v1/tools`, `/v1/commands`, the MCP listing and `burrata-cli tools`, and calls to them fail with `UI_CONTROL_DISABLED`, unless the user turns on **Settings > Integrations > Allow agents to drive the UI** (setting `automationUiControl`, default off). Their descriptions start with "Changes what the user sees in the app; for data use discover_music, search_tracks or search_library." While one runs, the app shows "An agent is controlling the app". Qualification scripts that use these tools must enable the setting first. From a shell use `~/.local/bin/burrata-cli`, not the AppImage.

## Connect a client

The snippets below show configuration only. They do not edit a client's configuration. Replace `/absolute/path/to/burrata` with the repository path where `npm install` has been run.

For Codex CLI, the [official MCP guide](https://developers.openai.com/codex/mcp) documents stdio servers through `codex mcp add` and `~/.codex/config.toml`:

```sh
codex mcp add burrata -- node /absolute/path/to/burrata/mcp/server.js
codex mcp list
```

Or use this TOML entry:

```toml
[mcp_servers.burrata]
command = "node"
args = ["/absolute/path/to/burrata/mcp/server.js"]
cwd = "/absolute/path/to/burrata"
```

For Claude Code, the [official MCP guide](https://code.claude.com/docs/en/mcp) documents a local stdio server with `claude mcp add`:

```sh
claude mcp add --transport stdio burrata -- node /absolute/path/to/burrata/mcp/server.js
claude mcp list
```

Other MCP clients can use this generic stdio configuration shape:

```json
{
  "mcpServers": {
    "burrata": {
      "command": "node",
      "args": ["/absolute/path/to/burrata/mcp/server.js"],
      "cwd": "/absolute/path/to/burrata"
    }
  }
}
```

Keep the server command local. Do not add the app's bearer token to the client configuration; the bridge reads it from Burrata's discovery file.

`playback_state` returns a bounded queue page: use `offset` and `limit` (default 50,
maximum 200), then inspect `queueTotal`, `queueOffset`, `queueLimit` and
`queueHasMore`. The current track and playback position are returned independently
of the requested page. This keeps a large library queue from exceeding the local
bridge response limit.

`identify_playing_track` requires Control permission. Existing clients may call it
with no arguments. To make cancellation possible, pass a caller-generated UUID as
`captureId` and pass the exact same value to
`cancel_playing_track_identification`; without a supplied ID, the request remains
compatible with older callers but cannot be cancelled through MCP. The cancellation
tool requires Control permission and accepts only that UUID. Cancellation is
scoped to the request and is remembered briefly if it reaches the backend just
before its matching identify call; it accepts no arbitrary command or provider
payload. Identification samples a short excerpt of the current Native playback
occurrence and returns the result separately without changing saved tags.
Pausing, seeking or changing the owner cancels or rejects an outdated result.
Allow up to 60 seconds for recognition. An unavailable or unmatched result does
not establish recording identity.

`get_release_tracks` is now available in READ scope. Pass a release object returned
by `get_artist_discography` and its artist identity; it returns saved, ordered tracks
with stable IDs for `play_tracks`, `queue_tracks` and playlist batches. Release groups
and Discogs masters resolve to a representative/main edition, recorded in provenance.
Actual ten-track MusicBrainz and Discogs album lookups have been verified through the SDK client.

Use `get_discogs_master_versions` for the release history of a Discogs
master. Pass its decimal string `masterId` and matching canonical
`sourceUrl` in the form `https://www.discogs.com/master/ID`. Use the
returned `nextCursor` as `cursor` for the same master. Honor `partial`
and report coverage as loaded until the last page. A market describes a
release. It cannot establish the location of listeners.

## Artists and chart songs by place

1. Call `search_artist_areas` with `query` and confirm the right area and
   country. Use the returned MBID to distinguish places with the same name.
2. Call `list_artists_by_area` with `areaMbid`, an optional `genre`, and
   `relationship` set to `any`, `begin` or `associated`. Follow
   `nextOffset` even on an empty filtered page. For more than one country,
   keep the evidence per area and merge identical artist MBIDs.
3. For a library view, use `library_artists_by_area` to check local matches.
   Only send public catalog IDs to `get_artist_popularity`, in batches
   of up to 50 in `artistMbids`. This returns worldwide ListenBrainz
   counts. Preserve missing counts as unknown.

`get_regional_song_chart` accepts a supported two-letter `countryCode`
such as `CL`. The result pairs country and worldwide Shazam ranks for
the same seven-day period. A missing or ambiguous match has no worldwide
rank. A difference in chart positions cannot be turned into a ratio of
listener shares. See the [discovery guide](discovery.md) for coverage.

## Radio station control

Use `search_radio_stations` with a name, country or tag. `country` and `tag` may be
comma-separated lists; `"tagMatch":"all"` requires every tag. Send
`{"query":"","browse":true}` to discover up to 150 stations with coordinates
worldwide. Pass one returned station object to `add_radio_station` to save it.
For a known stream URL, use
`add_custom_radio_station` with `name` and `url`. `list_radio_stations`,
`rename_radio_station`, `remove_radio_station`, `get_station_details` and
`play_radio_station` operate on stable station IDs. Station mutations require
Control permission and update the running GUI immediately. Station details include
observed listening history when available. Automatic recognition follows GUI
playback; MCP does not need to trigger each identification.

## Playback history

`search_playback_history` searches the saved playback history and returns paginated
entries with stable session IDs and stable track IDs. Use `list_playback_history`
for the same page format without filters, or pass a `query`, `provider`, `stationId`,
inclusive `from`/`to` bounds (`YYYY-MM-DD` or RFC3339), `sort` (`newest` or `oldest`),
`limit` (1–100), and `offset`. `get_playback_history_entry` retrieves one entry
using its `sessionId`. These tools require Read permission; they only inspect
history and do not alter playback or delete saved entries. Set `provider` to
`radio` to search radio songs or `non-radio` to exclude them; `stationId` narrows
radio history to one station. Local file paths are removed from returned track and
chapter metadata.

## Current gaps

The registry still lacks playlist rename/delete/reorder/remove-track operations,
queue removal/reordering and shuffle/repeat controls, chart/browser import or
refresh tools, and reusable missing-track/quality-upgrade comparisons. Source
selection and download jobs exist, but there is no transactional bulk acquisition
workflow. Mixxx support exports local playlist files; it does not operate decks or
mix live. The stdio bridge requires the running desktop app and Node; headless and
remote MCP transports are not implemented.

`inspect_playback_layout` is a read-only, no-argument tool for checking the
running desktop player's layout. It reports geometry only for a fixed set of
roles: footer, now-playing, transport, scrubber, right-side controls, quality
and error indicators, plus the queue panel, header, title, identify button,
queue-close button and panel-close button. Each role includes presence,
visibility, viewport position and element/client/scroll dimensions. Findings
identify missing or hidden required roles, out-of-viewport elements,
horizontal overflow, overlaps, and queue-header clipping. The tool returns no
track titles, source URLs, account details or arbitrary DOM. The frontend must
be ready, and the request times out after five seconds. For an explicitly
selected instance, save the geometry with
`node scripts/dev/inspect-playback-layout.mjs AUTOMATION_FILE OUTPUT_JSON`.
This complements visual inspection; it does not establish physical audibility
or verify every responsive state from a single window size.

Use `playback_state` to inspect the Native playback owner, queue page, status and
position. With playback problem recording enabled,
`get_playback_diagnostics_report` returns bounded sanitized Native timeline and
source events, including retained failures. The timeline records owner changes,
sample-derived progress and qualified completion observations; it does not prove
physical audibility. `inspect_native_output` is reserved for the explicitly
enabled synthetic installed-artifact fixture, not general playback inspection.

`list_recent_failures(limit)` returns the last failed plays and background
preparations (track, operation ID, category, one-line reason, time) from a
bounded (200) sanitized log that survives restarts and works with diagnostics
off. `explain_playback_failure` accepts `preparation:<kind>:<uuid>` operation
IDs. `playback_state.nextPreparation` reports the scheduled next track's
`{trackId, status, source, readyAt, failureReason}`. `pause_playback` and
`resume_playback` return a compact summary unless `detail: "full"` is passed.

The exported report uses `diagnosticRevision: 4`. It includes available platform
and helper context and, when available, a SHA-256 identifying the on-disk app
executable at export time. This is not a source-tree hash; avoid replacing the app
while collecting a report. The report excludes raw PCM, media paths and full
media URLs. Device identity, power/sleep/wake events and continuous PCM counters
are not collected. Events are held in memory, so save a report before closing or
restarting the app.

`diagnostics.lastBuffering.stream` contains the counters observed at the most
recent buffering event. The values can stay at zero after playback starts on
the same generation. Use first-audio events and sample-derived position to
follow playback progress. Confirm actual audio output with a separate
measurement when investigating silence.

`BURRATA_PLAYBACK_TRACE=1` separately emits redacted upcoming-search
completion and observed candidate-cache hit/miss/waited-hit events, allowing
preparation to be distinguished from actual foreground reuse.

`navigate_ui` is a Control-permission tool for finite app routes (`library`, `favorites`, `history`, `downloads`, `settings`) or an exact Spotify artist/profile/playlist identifier, or Back/Forward history direction. Artist and playlist IDs must be 22 ASCII alphanumeric characters. It confirms route entry, with a 15-second bound and cancellation/stale/unmount guards; provider data may continue loading. It accepts no arbitrary URL, script or selector. See [the command contract and qualification limits](automation/navigate_ui.md).

For a catalog artist (`catalogArtist`: MusicBrainz, Discogs, YouTube Music or
Bandcamp identity), `navigate_ui` accepts an optional `section`: `overview`
(default), `discography`, `tracks`, `collaborations`, `local` or `history`.
Unknown values are rejected. `section` replaces the older
`catalogArtistSection` (`overview`, `releases`, `tracks`), which still works;
send only one of them, and neither together with `catalogRelease`. An optional
`discography` object, `{type?, source?, shared?, sort?}`, is applied after the
Discography section opens (and implies `section: "discography"`):
`type` is `albums`, `eps`, `singles` or `all`; `source` is `all` or a provider id
offered by the page's source select (for example `bandcamp`); `shared` is the
Shared discography toggle (`true` means all sources, so it cannot be combined
with a single-provider `source`); `sort` is `newest`, `oldest` or `title`.
A source the page does not offer makes the call return `status: "failed"`. The
receipt echoes `section` and `discography`. A page and section that is already
open reports `complete`, and a catalog artist whose page was replaced by its
proven canonical MusicBrainz identity also reports `complete`.

For a specific Library tab, use `navigate_ui` with `view: "library"` and
`libraryTab: "tracks"`, `"artists"`, `"albums"`, `"composers"` (internal id
`"works"`, which is also accepted and is what the receipt reports) or
`"bookmarks"`. The receipt confirms that the requested tab opened. Its saved
items may still be loading.

To open a page inside Library → Composers the way the tab routes, give exactly
one of `composerKey`, `composerName` (the composer's name or a credited
spelling; case and accents are ignored and it must name exactly one composer) or
`workKey`, optionally with `view: "library"` and `libraryTab: "composers"`.
The receipt's `classicalPage` lists the opened `composer` (`key`, `name`), up to
200 of its `works` (`key`, `title`, `catalogue`) and, for a work page, the
`work`; use those keys for follow-up `composerKey`/`workKey` targets. An unknown
or ambiguous composer or work fails the navigation.

`settingsTarget` opens Settings at one settings-search result (the `target` ids
in `src/lib/settings-search.ts`, enumerated in the tool schema, such as
`"acoustid-connection"` or `"library-catalog-filter-setting"`). It selects the
target's category, opens every collapsed Advanced/section disclosure around it,
scrolls it into view and focuses it, exactly like choosing that search result.
`view` may be given and must be `settings`; `settingsCategory`, when given, must
be the target's own category. The receipt reports `settingsTarget` and
`settingsCategory`, and the navigation fails if the setting did not become
visible (for example a desktop-only setting in a browser build).

`set_player_panel` is a Control-permission tool that sets the visible player
panel to `queue`, `info`, `now-playing`, `now-playing-details`, `lyrics` or `closed`. It changes only the panel view; it does
not change playback or the queue. It requires the frontend-ready handshake,
allows one outstanding request, and waits up to five seconds for the UI to
apply the change. To run the same check through the local stdio MCP bridge and
write a sanitized result containing only the requested panel and completion
status, use `node scripts/dev/set-player-panel.mjs AUTOMATION_FILE queue|info|now-playing|now-playing-details|lyrics|closed OUTPUT_JSON`.

`search_ui` runs the visible app's search flow for a query (up to 500
characters), a selected source or `all`, and a result kind such as `tracks`,
`playlists` or `profiles`. It requires Control permission because it changes
the visible search state. It waits for actual source-search completion for up
to 30 seconds and returns only source IDs, result counts, a fixed status or
error code, and optional per-source `sourceCoverage` (`hasMore` and
`incomplete` booleans). `status: "complete"` means the UI search operation
finished; it does not promise that every provider result was loaded. Use
`sourceCoverage` to distinguish an available continuation from a partial result
with no continuation. Older clients may omit this optional field. The result
never includes the query, result rows, URLs or provider errors. Only one UI
search can run through MCP at a time. A timed-out or cancelled MCP call signals
the frontend to cancel its outstanding reads.

The visible search can also be inspected and controlled through three bounded
tools. `inspect_search_ui` reads a page of currently loaded, filtered and sorted
playable track occurrences from the Search view (up to 200 rows), with a fresh
UUID revision and short-lived opaque occurrence tokens. `unavailableSourceIds`
lists visible providers whose requests failed. A `ready` response means the
inspection succeeded. A provider may still be unavailable. `set_search_continuation`
changes whether playing a displayed result snapshots the loaded search results
into the queue; it requires the current revision and the preference remains
off by default. `play_search_result` requires the same revision and one token
from the latest inspected rows. Any query, source, kind, sort, duration-filter
or result-page change makes old tokens stale; old revisions also remain stale
after the Search panel is remounted. UI control requests expire after a bounded
deadline. The play response reports that
the existing UI action was dispatched, not that audio playback succeeded.
These tools do not expose provider URLs or arbitrary UI selectors.

`inspect_search_cards` reads a page of loaded Spotify and YouTube playlist
cards and YouTube channel cards from expanded groups on the current Search
view. Pass `offset` and `limit` to page through these loaded cards (up to 200
per call). Each card returns its title, source, kind, and an opaque token.
Use `open_search_card` with Control permission and the returned `revision`
and `cardToken` to dispatch the card's normal Open action. Tokens are
single-use and expire 30 seconds after inspection. A changed search,
changed card list, or remounted Search view invalidates older tokens.
`hasMore` refers to the loaded cards only. These tools expose no provider
URLs or query text, and opening a card neither imports a playlist nor starts
playback.

`resize_app_window` uses the control permission to resize the main window in
logical pixels (width 320–7680, height 240–4320). It returns the previous and
resulting client-area sizes and maximized states. Set `restoreMaximized: false`
for a responsive-layout check, then restore the returned `before.innerSize`
and `before.maximized` values. Omission preserves the prior maximized state.

`list_tracks_page` reads library, favorites, shortlist or a saved collection
through the same database query as the UI. Filtering and sorting run before
pagination; `limit` is bounded to 200 and the response includes `total` and
`hasMore`. It accepts the shared sort fields, duration bounds, availability,
provider and text query. Optional `releaseFrom` and `releaseTo` accept
`YYYY`, `YYYY-MM` or `YYYY-MM-DD`. The bounds are inclusive. A song's
known release period must overlap the requested range. These fields do
not change collection membership or order.

The `preview_verification_playlist_intent({provider})` and `apply_verification_playlist_intent({provider,intentId,reviewToken,contractHash})` tools support reviewed creation of an additional private empty verification playlist with a UUID title. Preview uses control scope and local persistence; apply uses manage scope. Approval expires after ten minutes and on process/account/revision/generation changes. The contract includes bounded prior-creation counts and warnings, including unresolved outcomes; changed history requires a fresh preview. Dispatch is one-shot, failures are never retried automatically, and a returned ID is durably retained before readback. The reviewed-intent native build passed its verification suite. Two explicitly approved exact creations were each dispatched once: Spotify returned HTTP 429 with an unknown outcome; YouTube returned `PLJHq5kM_QbX8` with a matching title, but readback reported null owner, privacy, and total, with `complete: false`. Do not retry either attempt. Successful track writeback remains unqualified.

One bounded live native Spotify test is now verified: exact Spotify-ID addition to the user-created test playlist, independent one-track readback, zero-diff follow-up and write-sync restored off. This is not full writeback qualification; cross-catalog/reorder/removal/YouTube and creation remain open. [Evidence](performance-results/2026-10-17-spotify-one-track-writeback/README.md).

### Queued playback acceptance and recovery

`play_tracks` retains its existing behavior: it waits for playback start or an error.
For an exact queue that may require more than 45 seconds of source matching, use:

```json
{"name":"play_tracks_queued","arguments":{"operationId":"b9ee9fe8-a935-4efa-80b0-a04467df337e","trackIds":["track-a","track-a","track-b"]}}
```

This separate control tool validates 1–500 track IDs, preserves supplied order and
repeated occurrences, and returns an operation record once that exact queue is
installed and startup has been dispatched. Its immutable `receipt` contains the
engine, queue revision, every queue occurrence ID, requested IDs/count, and initial
accepted generation. Acceptance does not imply that sound has started.

Supply a new caller-generated UUID for each new queue intent. If the response is
lost, use `get_playback_operation` with the same `operationId`, or repeat the exact
original `play_tracks_queued` call. Exact retries return the existing record without
restarting playback; reusing an ID for a different ordered track sequence fails.
Operation states are `preparing`, `accepted`, `playing`, `paused`, `failed`,
`exhausted`, `cancelled`, and `superseded`. Existing `playback_state` supplies the
current player projection and bounded, sanitized per-occurrence failure ledger.
The root operation ID remains stable across failed-source attempts and queue
advancement, while attempt generations change. Both engines traverse unavailable
occurrences finitely, including duplicate track IDs; exhausted failures do not
wrap indefinitely under repeat modes or authorize queue-end radio continuation.

`cancel_playback_operation` targets only that operation ID, including cancellation
before dispatch. A late cancellation cannot stop a newer playback owner. Stop and
replacement end ownership; pause, seek, and resume preserve the root operation.
RPC completion, disconnected response delivery, and lost acceptance acknowledgments
do not cancel accepted playback. Preparation still has a finite 45-second deadline.
WebView status delivery uses a bounded outbox with retries on automation pulses.

The operation registry retains at most 128 records and evicts terminal records
first. Active records are retained; new preparation fails if capacity is occupied
by active work. `unknown_or_expired` means the ID is absent from this process's
bounded registry, including after restart. Receipt recovery applies while the
record is retained. A fixed-size seen-ID filter rejects reuse of evicted IDs for the rest of this process, preventing a late
retry from restarting playback. The filter may conservatively reject a fresh UUID
as unknown/expired; generate a new UUID in that case. Status records and the
frontend retry outbox are process/session state, not durable jobs.

## Command-line client (`burrata-cli`)

`burrata-cli` is a thin client for the same local automation endpoint the MCP
tools use. It reads the owner-only discovery file (`automation.json`, or
`automation-read.json` with `--read-only`) from the app data directory
(`--data-dir DIR` or `BURRATA_DATA_DIR`; default `org.burrata.discovery` under
the platform data dir), connects only to loopback `http` URLs, and never prints
the token. If the app is not running it exits non-zero with
"Burrata is not running or automation is disabled".

Build: `cargo build -p burrata-cli --release` (a workspace member, not a default member).

```sh
burrata-cli tools                       # name + one-line description
burrata-cli call search_library --json '{"query":"can","limit":5}'
burrata-cli call set_volume --arg volume=0.3 --raw
burrata-cli status                      # get_app_status detail=summary
burrata-cli now                         # status, track, artist, position
burrata-cli play | pause
burrata-cli queue --limit 20
burrata-cli search "pink floyd"
burrata-cli history --artist Can --limit 10
burrata-cli volume 40                   # 0-100
burrata-cli --read-only status
```

`--arg key=value` parses the value as JSON when possible, otherwise as a
string, and overrides keys from `--json`. Output is pretty JSON; `--raw` gives
compact JSON. `next`/`prev` map to tools that this build does not expose, so
they fail with a clear message until such tools exist. With the read-only
credential, control tools are denied by the app, and `now` falls back to the
status summary.
