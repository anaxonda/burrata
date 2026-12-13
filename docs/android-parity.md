# Android parity with the desktop app

Status of every desktop feature area on the standalone Android app (debug build from `claude-android-a1b`, Samsung S10e,
Android 16, 2026-12-13). Full parity is a public release gate, so every row that is not "works" has an owner action.

Legend: **works** = exercised on the phone with the evidence named; **partial** = runs but a piece is missing or
unverified; **missing** = not available; **untested** = the tool exists on Android (see the tool census) but nobody has
driven it on the phone yet.

## Tool census (daemon level)

`crates/burrata-daemon/tests/android_tool_parity.json` lists every tool with an Android status and a reason. Of 429 tools,
409 are `supported`. The 20 `unsupported` ones:

- 13 drive the desktop window or UI bridge (`navigate_ui`, `search_ui`, `inspect_search_ui`, `inspect_search_cards`,
  `open_search_card`, `play_search_result`, `set_player_panel`, `set_search_continuation`, `resize_app_window`,
  `capture_main_ui`, `inspect_playback_layout`, `interact_queue_ui`, `return_youtube_login_to_music`). These have no
  meaning on a phone; the one shared UI is the surface. Not a parity gap.
- 5 are real gaps (below; recognition was fixed 2026-12-13): `download_loaded_catalog_release_album`, `download_loaded_local_playlist`, `get_catalog_release_download_status`,
  `get_local_playlist_download_status` (release and playlist downloads), `get_playlist_enrichment_status`,
  `start_managed_provider_login`.

## Feature areas

| Area | Status | Evidence / gap |
| --- | --- | --- |
| Playback: local files | works | App-private and SAF files play and seek (3 s tone, position 1.0 s after seek, 2026-12-13). |
| Playback: YouTube | works | Search result "One More Time" played from the Search tab (provider youtube, position advancing). Route used and update path: see the YouTube plan. |
| Playback: other online sources | untested | Search returns SoundCloud and Bandcamp results; playing them was not driven on the phone. |
| Playback: radio | works | Radio Paradise Main Mix plays and is restored after every test round; station logos resolve for Main, Mellow, Rock, Global. MansionNET logo unverified (timeouts raised, not re-tested). |
| Radio: recognition (SongRec) | works | `identify_playing_track` now runs through the engine without a window: on the phone it identified the Radio Paradise stream ("Trouble", TV on the Radio) in 1.1 s. Cancel works through `cancel_playing_track_identification`. Microphone recognition (outside playback) is not offered. |
| Library: tracks, artists, albums, composers | works | Library tab lists them; 6.6k-track library synced from the desktop and browsed. |
| Library: granted folders (SAF) | works | Import, play, seek, delete and re-import of a debug test folder; missing documents reported through the host check. The system picker UI itself was not exercised on a user's phone. |
| Library: rescan by size and modified time | missing | Only import and the availability check exist. |
| Library: lapsed grant prompt | missing | A lost grant hides the folder; there is no "choose the folder again" prompt. |
| Playlists | works | Playlists page: artwork rows (Liked, History, collage, provider cover), the desktop sidebar's grouping (personal, folders, one collapsible group per import source), + button, row menus, filter, header cover (screenshots `pl2`..`pl5`). |
| Playlist enrichment status | missing | `get_playlist_enrichment_status` unsupported on this host. |
| Artist and album pages | partial | Artist page reproduced; first-tap pending state and the reported scroll jump were not confirmed. Rows now play on tap and open pages from the ⋯ menu. Multi-credit ⋯ entries and every row surface (playlist, album, search, queue) were not all checked. |
| Search | works | Library, MusicBrainz, YouTube Music, SoundCloud, Bandcamp return results; Spotify is not a searchable catalog (by design); Soulseek needs configuration. The track-row subtitle overflow (screenshot `s3`) is fixed in CSS (checked live in the WebView, `s6`). |
| Lyrics | works | `get_lyrics` returned lines on the phone. Display in the now-playing view not re-checked. |
| Track info | untested | Tool exists; `list_track_info_files` was added for Android; not driven on the phone. |
| Notes and bookmarks | works | Bookmark created on the phone, synced to the desktop, deleted there, synced back; the deletion landed in the trash. |
| Downloads | partial | `download_jobs` works; release and playlist downloads are `unsupported`. A finished download goes to Download/Burrata through MediaStore (earlier phase); not re-driven in this round. |
| Soulseek | untested | Search answers "not configured"; the slskd connection was not set up on the phone. |
| Imports (chart, playlist, browser capture) | untested | Remote playlist import tools are supported; the browser-extension capture path needs a desktop browser. |
| Device sync | works | Pairing, first sync of the 6.6k-track library, edits both ways, removal of the link. A radio-song conversion wrongly appeared as trash; fixed with an explicit `replacedBy` marker. Connections (Jellyfin, Navidrome copy; Spotify sign-in prompt) were not verified. |
| Sharing, party, kiosk | partial | `get_party_state` and `get_network_share` answer on the phone. Hosting a share or party from the phone, and kiosk, were not driven. |
| Settings | partial | Settings tab renders at phone width; every category was not walked. Network share and device sync settings are present. |
| Connections and sign-ins | partial | Managed provider login (`start_managed_provider_login`) is unsupported; Spotify and YouTube sign-in on Android has no tested flow. |
| Offline | untested | Offline library playback of local files works by construction; behaviour of search, radio and sync with no network was not tested. |
| Remote mode (connect to a desktop) | untested | `AndroidRemoteConnect` exists in Settings; not driven this round. |

## Next work (in order)

1. Release and playlist downloads, and playlist enrichment status.
2. (done) recognition.
3. Managed provider login and the Spotify and YouTube sign-in flows.
4. Search row layout overflow; artist-page scroll and first-tap checks; ⋯ menu coverage on every row surface.
5. SAF: rescan, lapsed-grant prompt.
6. Drive the untested rows on the phone and update this table with evidence.

## Scoping: provider sign-in on Android (2026-12-13)

Findings from reading `src-tauri/src/managed_provider_session.rs` (about 6,000 lines) and `crates/burrata-service/src/handlers/provider_host.rs`:

- The Android shell passes `provider_session: None`, so the six managed-provider tools (`start_managed_provider_login`, `confirm_managed_provider_account`, ...) fail on the phone.
- The desktop design is three parts that do not exist on Android:
  1. A dedicated login webview window (Tauri webview) from which cookies are read.
  2. An OS-keyring credential store (`keyring` crate).
  3. Node worker scripts (`scripts/provider-session-worker.mjs`, `youtube-session-worker.mjs`) run by a bundled `node` binary for every Spotify and YouTube account operation (status, playlists, liked songs, library sync).
- An Android port therefore needs: (a) a WebView sign-in activity that returns cookies to Rust (JNI bridge like `SafLibrary`), (b) Android Keystore-backed storage in place of the keyring, and (c) a way to run the worker logic. Node is not available on the phone. Options: port the workers to Rust (the cleanest, one code path), or run them in the app's WebView or a bundled JS engine (the spike found how JS runs on-device).
- This is larger than one batch. Next step is a spec choosing (c), then (a)+(b) as the first deliverable (sign in, confirm account, status).

### Progress: Android pieces for provider sign-in (2026-12-13)

- `crates/burrata-daemon/src/provider_session_stores.rs`: `ConnectorBackedCredentials` (the crate's `CredentialStore` over the host's existing connector store, so on Android credentials stay in the Keystore-keyed encrypted file; kind `android-keystore`) and `JsonSessionState`. Host tests pass. No new Keystore code was needed: `KeystoreVault` already wraps the data key.
- `android-shell/src/provider_login.rs` (`AndroidLoginSurface`) with Kotlin `ProviderLogin` + `ProviderLoginActivity`: a WebView limited to the crate's navigation hosts, cookie merge per origin, YouTube page-context script, jar cleared before and after, Back or Cancel is a cancel. Rust polls Kotlin with strings (no native callbacks).
- Phone check (debug `DebugLoginReceiver`, nothing signed in): the Spotify and Google sign-in pages render in the window; Done returns cookie names only; Cancel returns `cancelled`. Google's sign-in page loads in the WebView (the `; wv` marker removed). Whether Google accepts a real sign-in is still to be tested by the user.
- Still to do: the `ProviderSessionHost` itself (the crate's later batches), then wiring it into the daemon config and the Android shell.
