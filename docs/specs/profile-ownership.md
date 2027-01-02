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

## The desktop library and the daemon

A profile is the desktop library, and in doubt it is, when it is the app's
default directory, or has `.burrata-app.json` (written by the app once it has
opened both databases), or has a library and the app's lock file but no
`.burrata-server.json` (an app that wrote no record used it; a daemon marks the
directories it made its own).

The daemon opens it only when:

1. `.burrata-app.json` names an app of the daemon's version or newer. Missing or
   unreadable: refused.
2. the database header already has the current schema number, so the daemon
   never upgrades it, even when the record is out of date;
3. no factory reset is pending (only the app applies one);
4. the app has moved the old browser play queue to the native one (the daemon
   would otherwise start with an empty queue).

1 and 2 are checked before any lock, log or folder is made: refused, the profile
is byte for byte as before. So after an upgrade from 0.1.67/0.1.68 the new app
has to open the library once before a daemon can.

A staged restore is applied by the daemon with the same code as the app.

On the desktop library the daemon behaves as the app where they differ:

- keyring: same entries (`burrata`, and `org.burrata.discovery.subsonic` /
  `.jellyfin` for media servers). No silent fall back to a secrets file. An
  explicit `--secrets-file` still wins.
- downloads are recorded as on this device, and it is not a sync hub;
- starting it never switches the "manage" permission on;
- the discovery files stay after it stops, so the automation token stays.

**Not the same yet (step 2):** the app's Spotify and YouTube sign-ins use
their own keyring format, which the daemon cannot read. The daemon shows them
as not signed in, and neither changes nor removes the app's sign-ins.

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

## CLI

- `burrata-cli start [--daemon PATH] [--no-audio]`: if the library's
  automation endpoint answers, say so. Otherwise start the daemon next to the
  CLI on the existing library (`--data-dir`, else the desktop default), on
  loopback, detached. Never creates a library, so there is no silent second one.
  Its messages go to `<library folder>-background-player.log`, beside it.
- `burrata-cli stop`: asks a daemon started this way to quit and waits until it
  has let the lock go. The app and service daemons are not stopped by it.
- Other commands do not start anything by themselves (unchanged).
- Quit rules, as "Keep playing when the window is closed": it quits after
  30 minutes with nothing playing, no download running and no request.
  Guests count through their requests. Flag: `--quit-when-idle SECONDS`; it
  also enables `POST /automation/quit` (loopback listener only, full token,
  refused with an `Origin` or a non-loopback `Host`).
  Without the flag (service, server) nothing changes.
- `tui --start-local` is unchanged.

## Windows and macOS

- Windows: a locked file cannot be read or written by others, so nothing is
  stored in the lock files. The detached daemon gets its own process group and
  no console window. There is no SIGTERM; `stop` is an HTTP request.
- macOS: as Linux. The detached daemon gets its own process group, so Ctrl-C in
  the terminal does not reach it.
- Default library: `%APPDATA%\org.burrata.discovery`,
  `~/Library/Application Support/org.burrata.discovery`,
  `$XDG_DATA_HOME` or `~/.local/share/org.burrata.discovery`.
- Network file systems with unreliable locks are not supported (as before).
