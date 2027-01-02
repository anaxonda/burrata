# Burrata CLI

## Get the CLI

Desktop installers ship the app and its bundled helpers. Obtain the CLI separately.
On Linux x64, get and verify the [daemon workflow artifact](daemon.md#install),
which contains both executables. Run `./burrata-cli help` from the extracted
directory, or add that directory to your shell's `PATH`. An attached CLI needs
only its own executable. Use `burrata-cli --version` or `-V` to see its app
version and build ID without connecting to Burrata.

On macOS and Windows, build the CLI from a checkout with
`cargo build --release --locked -p burrata-cli`. Run
`src-tauri/target/release/burrata-cli help` on macOS or
`.\src-tauri\target\release\burrata-cli.exe help` in Windows PowerShell.
The Windows TUI uses the line interface. Build `burrata-daemon` as well if you
want to start a standalone daemon from the CLI.

## Connect to a running app

Start Burrata before attaching. The default profile is `org.burrata.discovery`
under `$XDG_DATA_HOME` or `~/.local/share` on Linux,
`~/Library/Application Support` on macOS, or `%APPDATA%` on Windows.
Use `--data-dir DIR` or `BURRATA_DATA_DIR` for another profile, including the
standalone daemon's separate `org.burrata.daemon` directory. Check the
connection with `burrata-cli --read-only status`. The host's automation
permissions still apply.

Keep the discovery files and any device token file private to your OS account.
For a remote attachment, use the host's HTTPS address, a device token with
the access you need, and the verified fingerprint for that address. See
[daemon network access](daemon.md#network-access).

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
burrata-cli next
burrata-cli prev
```

Copy the track IDs from `search`, `library` or `playlist PLAYLIST_ID`, and copy
playlist IDs from `playlists`. `play TRACK_ID...` starts the selected track list
in order. `play` with no arguments resumes playback, as does `resume`.

`next` and `prev` move playback through the current queue. They require a host
that exposes `playback_command` to your connection and has native playback
available. Use `queue next TRACK_ID...` to insert tracks near the front of the
queue.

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
line. `--read-only` uses the read-scoped credential for a local session and
refuses mutations and cache-writing tools except for supported metadata caches.
`server guests`, `server party`, `sync status` and `lyrics export` require their
tool's Control or Manage permission. To use a network daemon, pass its HTTPS
`--url`, `--token-file` and `--fingerprint`. Playback requires a credential
with permission to control the selected host.

## Find songs by release date

Use either boundary alone or both together. For example, this lists songs
released from the start of 1985 through the end of April 1992.

```sh
burrata-cli library --release-from 1985 --release-to 1992-04
```

Use `YYYY`, `YYYY-MM` or `YYYY-MM-DD`. A partial date matches when its known
period overlaps the requested window. Songs with no release date are
excluded. The flags apply to song lists and leave listening history alone.

## Popular in a given period

```sh
burrata-cli --read-only popular --from 1970 --to 1979
burrata-cli --read-only popular --from 1960 --to 1969 --country BR --type all
```

Releases first released in those years, ranked by how many ListenBrainz users
listen to them now: not sales, and not what was played at the time. The country
is where the artist or release is from. Albums are listed unless `--type` says
`ep`, `single` or `all`; compilations and live albums are left out (the answer
counts them) unless you add `--compilations`. A new country or genre can take
20 seconds the first time. `asOf` says when the ranking was made.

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
details group the tracklists by source and include public Relisten links. When
song names are missing and a setlist.fm key is saved, the answer says so; add
`--setlist` to `concerts show` to fill them.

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
exist. Choose an existing parent directory that only your OS account can
write to. The CLI uses the matching `burrata-daemon` executable next to itself
unless you supply `--daemon /absolute/path/to/burrata-daemon`. Use the explicit
path if you installed the CLI on its own. Keep the packaged daemon beside its
resources.

```sh
burrata-cli tui --start-local /path/to/new-private-profile
burrata-cli tui --start-local /path/to/another-private-profile --control --audio
```

The owned daemon uses an ephemeral loopback port and a credential store inside
its new profile. Output is disabled unless you pass `--audio`, which allows the
daemon to open the local audio device. Quitting the terminal or closing its
input stops the owned process. The profile stays on disk. A terminal attached
to an existing desktop or daemon leaves that process running.
