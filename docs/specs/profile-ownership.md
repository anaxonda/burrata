# One owner of a profile

Step 1 of the separate player (0.1.69). One program at a time owns a data
directory ("profile"), on Linux, Windows and macOS.

## Who opens a profile

| Program | Opens the databases | Lock |
|---|---|---|
| Desktop app | yes | both files, before anything else touches the profile |
| `burrata-daemon` (also the one inside the Android app) | yes | both files |
| Share on network, guest settings inside the app | the app's own stores | join the app's lock |
| `burrata-daemon token\|pair\|guest` | no (device token file) | `daemon.lock` while editing, else asks the daemon |
| `burrata-daemon tls\|manage\|fingerprint` | no (own small files) | none, as before |
| `--native-messaging`, `--mcp`, `burrata-cli` | no (discovery files, HTTP) | none |

Code: `crates/burrata-engine/src/profile_lock.rs`. Restore, factory reset,
SQLite temporary files and both databases are only touched while it is held.

## Lock

- Two OS file locks: `.burrata-profile.lock` (what 0.1.67 and later apps take)
  and `daemon.lock` (what daemons and 0.1.68 sharing take). Holding both
  excludes old and new programs in both directions; there is no third lock.
- Order: profile file, then `daemon.lock`. If the second is taken, the first is
  released before waiting, so nothing waits while holding a lock.
- `flock` on Linux and macOS, `LockFileEx` on Windows (std `File::try_lock`):
  the system releases them when a process dies. The files stay; their
  presence means nothing. Lock files are never deleted.
- A daemon's lock lasts as long as either database is open: both hold it. So
  no worker that outlives the shutdown can write after another program got in;
  the system releases it when the process ends. A server started later in the
  same process takes over a stopped one's lock.
- Dropping the lock unlocks explicitly, because a helper process being started
  may hold a copy of the handle for a moment.
- Waiting: a daemon 2 s. The app 5 s when `daemon.lock` alone is taken (only a
  daemon does that) or the holder says it is a daemon, else up to 30 s.
- No "waiting" screen: the 30 s only happens while another app holds the
  profile, which with one window per user means a restart or update still
  ending. That wait is unchanged from before; the setup thread is blocked then,
  so showing something would mean rebuilding app startup.
- `.burrata-owner.json` says whether an app or a daemon holds the lock. It only
  chooses the message and the wait, never whether the lock is free; missing,
  damaged or stale changes nothing else.
- Sharing inside the app joins the app's lock (same process). Nothing else can
  join: a second daemon in one process is still refused.

## What a stopping daemon waits for

Awaited before it lets go: requests that change something, downloads,
acquisition, autotag, analysis, device sync exchanges, the running backup or
restore (no further one is admitted), startup file recovery and the last play
queue checkpoint. Not awaited, and covered by the lock living in the databases:
folder watchers and indexing, storage maintenance, play statistics and audio
identity backfills, media-server indexing, artwork, metadata and lyrics
lookups, and the other blocking tasks of single requests. The process does not
end while a blocking task of the runtime runs; plain threads end with it.

A stopping daemon cancels the backup or restore where that is safe and waits at
most 60 seconds, then ends the process without giving the profile up first. A
staged factory reset is not waited for; a server's next start carries it out
(the app's library waits for the app).

The app lets go only when its process ends (a running backup is cut off, as
before).

## The desktop library and the daemon

Whose a library is, is written in the database (`library.identity.v1`): the app
writes `app` and its version once both databases are open, a daemon writes
`server` into its own. Read without migrating or changing anything, the
write-ahead log included.

- The app's default directory: always the app's.
- `server`, or no database: the daemon's own.
- `app`: the app's.
- A database that says nothing (made before this release) is refused; starting
  once with `--server-library` claims it and writes `server` into it. The flag
  overrides neither an `app` identity nor the default directory.
- While a restore or factory reset is unfinished, the database it moved aside is
  asked; a restore keeps this profile's identity whatever the backup was.
- The Android app's daemon is the library's app and takes it as its own.

The daemon opens the app's library only when:

1. the identity names an app of the daemon's version or newer;
2. SQLite's schema number is current, so the daemon never upgrades it;
3. no factory reset and no restore is waiting (only the app applies them);
4. the app has moved the old browser play queue to the native one.

A library a player creates (or empties by a factory reset) has no old queue and is
marked as moved at once, so a later start without a window opens it.

All of this is checked before any lock, log or folder is made: refused, the
profile is byte for byte as before (with a write-ahead log left over from a
crash, SQLite may create its `-shm` index). So after an upgrade from
0.1.67/0.1.68 the new app has to open the library once before a daemon can.

On the desktop library the daemon behaves as the app where they differ:

- keyring: same entries (`burrata`, and `org.burrata.discovery.subsonic` /
  `.jellyfin` for media servers). No silent fall back to a secrets file. An
  explicit `--secrets-file` still wins.
- downloads are recorded as on this device, and it is not a sync hub;
- starting it never switches the "manage" permission on, and never sets a
  music folder;
- no automatic backups: a daemon's backup lacks the window's preferences, and
  the retention rule would in time delete every complete one;
- nothing else: its discovery files come and go like any daemon's.

- Spotify and YouTube sign-ins: the app's keyring entries and state file. A factory
  reset removes these and a player's own (`provider-session.json`); what a locked
  keyring keeps is switched off with its state file, and the reset says so.

While the app could not take the profile it refuses every command of its page.
A daemon binds all its addresses before it starts any work.

## Unfinished restore or factory reset

Their journals move and delete databases. One is read only from a plain file with
a single name, of this user, that nobody else can write (on Windows the owner is
checked, not the access list). Before a live database is touched, the recovery
files the journal points to must be there and sound. Rollback copies beside the
target and renames, so a crash leaves a file whole; while a live database is
unreadable, the one set aside says whose the library is. A schema newer than this
program's, in place or set aside, stops everything before any of that.

A database replaces another, and a copy that could bring one back is deleted, only
after it passes one test: not empty, sound, the schema and tables expected there, and
the other database of the pair as the journal says. The recovery copy is a snapshot
made by SQLite, so what is only in the write-ahead log is in it. A journal that is
refused is kept, and nothing opens.

How a restore and a factory reset change files:

- Nothing is touched unless the staging, recovery and profile folders are real folders (no
  link) and different ones by file identity.
- A database is handled with its `-wal`, `-shm` and `-journal` files as one set. A link or a
  second name is refused; SQLite applies a hot journal before anything is copied.
- Cleanup removes only the file names a restore makes, then the folders if they are empty.
- Until the first live file changes, any failure gives the restore up: the journal is removed
  and the library stays. After that, the old pair comes back from the verified recovery
  copies; the recovery archive is not needed for it.
- A start takes the lock before it opens a database, so even a refused start leaves the lock
  files behind.

Not guaranteed on Windows: a rename over a file is written through, but a folder cannot be
flushed there, so after a power cut a just created or removed file may be missing or back.
A rename over a file another program holds open fails and is tried again at the next start.
Access lists are not checked (whoever could change them is the same user).

No trusted state is kept outside the profile: whoever can write there can delete
the library anyway.

The profile path is resolved once, at start.

On Windows the MCP bridge takes the discovery record without checking its access
list, which Node cannot read; the record lies in the user's own profile folder.

## Second program

| Running | Started | Result |
|---|---|---|
| app | app | as before: the first window is raised |
| app (multi-instance) or daemon | app | message, then the app closes |
| app or daemon | daemon | "... already has this library open", exit 1 |
| app | `token`, `pair`, `guest` | "use the app or close it" |
| old app or old daemon | new app or daemon | refused the same way |
| new app or daemon | old app or daemon | the old one fails on its own lock |

The app cannot yet use a running daemon as its player; that is step 3.

## The local credential

Local programs never send a lasting token. Once its listener is bound, a daemon
(and the app's automation listener) writes `automation.json` into the library
folder: address, process id, library identity (`app` or `server`) and a random
token good for that process only, written atomically, owner-readable. A left-over
file therefore gives away nothing. A clean stop removes it, and whoever takes a
free profile removes what an ended process left. `automation-read.json` is the
same for read-only access. The CLI, `start`/`stop`, the MCP server and
`burrata-daemon token|pair|guest` read these files; `--url` with a token of the
user's stays as it was.

No program here follows a link to a lock, owner marker, record or log (Windows:
reparse points are refused), and a log with a second name is not emptied. A
credential is written and read only as a plain file of the current user that
nobody else can read, checked on the open file; a folder that cannot keep one
(some network shares) gets none, and the player runs without local clients. The
folder's own owner and permissions are not judged. A record in the older format
is never used (its token lasted): "Restart Burrata, then try again." The MCP
server cannot read Windows access lists and only refuses links there.

## CLI

- `burrata-cli start [--daemon PATH] [--no-audio]`: if the library's
  automation endpoint answers, say so. Otherwise start the daemon next to the
  CLI on the existing library (`--data-dir`, else the desktop default),
  detached, with `--loopback-only`: whatever `daemon.json` says, no HTTPS,
  guest or plain-HTTP listener and no tailnet pairing. Never creates a library, so there is no silent second one.
  Its messages go to `<library folder>-background-player.log`, beside it.
- `burrata-cli stop`: asks a daemon started this way to quit and waits until it
  has let the lock go. The app and service daemons are not stopped by it.
- Other commands do not start anything by themselves (unchanged).
- Quit rules, as "Keep playing when the window is closed" (one shared check):
  it quits after 30 minutes with no request and nothing playing, downloading,
  analysing, backing up, indexing, syncing or changing, and no song being sent.
  Only what the process is doing counts, never a database row (unfinished
  download rows are marked interrupted at start) or, in the daemon, a timer. Flag: `--quit-when-idle SECONDS`; it
  also enables `POST /automation/quit` (loopback listener only, full token,
  refused with an `Origin` or a non-loopback `Host`).
  Without the flag (service, server) nothing changes.
- `tui --start-local` is unchanged.

## Windows and macOS

- Windows: a locked file cannot be read or written by others, so nothing is
  stored in the lock files. The detached daemon gets its own process group, no
  console window and only two inherited handles (nothing and its log), so it
  never keeps the CLI's pipes open. There is no SIGTERM; `stop` is an HTTP request.
- macOS: as Linux. The detached daemon gets its own process group, so Ctrl-C in
  the terminal does not reach it.
- Default library: `%APPDATA%\org.burrata.discovery`,
  `~/Library/Application Support/org.burrata.discovery`,
  `$XDG_DATA_HOME` or `~/.local/share/org.burrata.discovery`.
- Network file systems with unreliable locks are not supported (as before).
