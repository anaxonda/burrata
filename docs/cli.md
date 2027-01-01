# Burrata CLI

Run `burrata-cli help` for the full command list. For local use, run Burrata with
its automation endpoint enabled. The CLI reads the discovery file from the app’s
data directory. Use `--data-dir DIR` or `BURRATA_DATA_DIR` for another profile.

```sh
burrata-cli search 'Song title'
burrata-cli play local:track-a local:track-b
burrata-cli play --query 'Song title' --artist 'Artist name'
burrata-cli playlists
burrata-cli play --playlist playlist-id
burrata-cli queue
burrata-cli queue add local:track-c
burrata-cli queue next local:track-d local:track-e
burrata-cli pause-after
burrata-cli pause-after queue-entry-id
burrata-cli pause-after --clear
burrata-cli pause
burrata-cli resume
```

Copy the track IDs from `search`, `library` or `playlist PLAYLIST_ID`, and copy
playlist IDs from `playlists`. `play TRACK_ID...` starts the selected track list
in order. `play` with no arguments resumes playback, as does `resume`.

`pause-after` marks the current queue entry for a one-time pause when it ends.
For a later occurrence, copy its `entryId` from `queue --format table`.
The raw `playback_state` response lists these IDs in `queueEntryIds` in page order.
The same track can appear several times, each with its own entry ID. A new
marker replaces the previous one. Use `pause-after --clear` to cancel.
The `set_pause_after` automation tool takes a `target` of `current`, `entry`
(with `entryId`) or `clear`. Check `playback_state.pauseAfterEntryId` to see
the current marker. These commands require playback control.

At the boundary, the next entry waits at zero until you resume. Repeat-one is
skipped once. With no next entry, resume plays the last item from the beginning.
Skipping the marked entry clears the marker. A request that reaches the mixer
after a transition has started can fail. Check the queue before retrying.

`play --query TITLE` searches the saved library using the title. Playback
requires one matching track ID after exact title matching, ignoring case and
surrounding whitespace. `--artist ARTIST` also requires an exact artist match.
If several IDs match, the search response is incomplete, or the match is only a
substring, use `search` to find the intended ID and pass it to `play`.

`play --playlist PLAYLIST_ID` reads the full saved list in order, including
repeated tracks. Empty playlists, incomplete results and playlists over 500
tracks produce an error. If a list is too large, use `playlist PLAYLIST_ID` to
look up and play the IDs you want. `play TRACK_ID...`, `queue add` and `queue next`
accept up to 500 IDs per call.

`queue` displays the player queue. `queue add` puts the given tracks after the
existing **Next up** entries. `queue next` adds them at the front of **Next up**.
`radio play STATION_ID` continues to select a saved radio station.

For scripts, use `--format json` and check the exit status. Successful playback
and queue mutations print the host’s JSON result. `--raw` prints it on a single
line. `--read-only` uses the read-scoped credential and refuses playback
mutations. To use a network daemon, pass its HTTPS `--url`, `--token-file` and
`--fingerprint`. Playback requires a credential with permission to control the
selected host.

## Concerts and recordings

Concert commands browse Relisten metadata with a read credential. Start with
`concerts artists` and pass the exact returned artist ID into the other commands.

```sh
burrata-cli --read-only concerts artists 'Artist name'
burrata-cli --read-only concerts shows ARTIST_ID --year 1977
burrata-cli --read-only concerts venues ARTIST_ID 'Venue or city'
burrata-cli --read-only concerts show ARTIST_ID 1977-05-08 SHOW_ID
burrata-cli --read-only concerts songs ARTIST_ID 'Song title'
```

`concerts shows` also accepts `--date YYYY-MM-DD` or `--venue VENUE_ID`. Use
`--cursor` or `--offset` exactly as shown for the next page and keep the original
filters. Use `--format json` to see the available years, all song performance
examples returned and the complete metadata for each recording source. Show
details group the tracklists by source and include public Relisten links.

If Relisten has no song index for the artist, pass up to four exact shows you
have inspected using `--viewed-shows 1977-05-08=SHOW_ID,1977-05-09=OTHER_ID`.
The result identifies whether matches came from the catalog, only those shows,
or whether song lookup was unavailable.

## Interactive terminal

`burrata-cli tui` opens a read-only terminal session attached to the running
local app. Attach to a running daemon by supplying its profile directory, or
attach remotely with the usual HTTPS URL, pinned fingerprint and device token
file. Use `tui --control` explicitly for playback, queue changes and pause
markers. The session keeps its initial endpoint and credential. If either
changes, quit and reopen it to attach again.

```sh
burrata-cli tui
burrata-cli --data-dir /path/to/daemon-profile tui --control
burrata-cli --url https://host:8787 --fingerprint SHA256:... --token-file device.token tui
```

On an interactive Unix terminal, use the arrow keys to select a row, Page Up
and Page Down for more results, and Enter to open a playlist. Press `/` to
search, `?` for help, or `q` to quit. `p` starts the selected track from Library,
Search or a playlist. Space pauses or resumes the active queue. Press `m` to
pause once after the current track, Shift+M for a selected queue entry, or `c`
to clear the marker. Playback actions require Control mode.

Use `tui --line` for the line interface, which is also the fallback if keyboard
mode is unavailable. Type `help` for commands. `select 2`, `open 2` and `add 2`
refer to row 2 on the visible page. `pause-after 2` uses the exact occurrence on
the queue page. Use `quit` or close standard input to leave the session.

To start and own a loopback daemon, choose a profile directory that does not yet
exist. Its parent directory must exist. The CLI uses the `burrata-daemon`
executable next to itself unless you supply `--daemon PATH`.

```sh
burrata-cli tui --start-local /path/to/new-private-profile
burrata-cli tui --start-local /path/to/another-private-profile --control --audio
```

The owned daemon uses an ephemeral loopback port and a credential store inside
its new profile. Output is disabled unless you pass `--audio`, which allows the
daemon to open the local audio device. Quitting the terminal or closing its
input stops the owned process. The profile stays on disk. A terminal attached
to an existing desktop or daemon leaves that process running.
