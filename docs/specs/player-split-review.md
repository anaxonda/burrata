# Player split: review guide (0.1.69)

What to check, and where. Detail: [player-split-functions.md](player-split-functions.md) (every
command, threat model, traps per function) and [profile-ownership.md](profile-ownership.md).
Paths: `D/` = `crates/burrata-daemon/`, `S/` = `crates/burrata-service/src/`,
`E/` = `crates/burrata-engine/src/`, `T/` = `src-tauri/src/`.

## Processes

| Process | Holds | Started by |
|---|---|---|
| Player: `burrata --player` or `burrata-daemon` | Store, history, playback, output, downloads, keyring, watchers, backups | CLI `start`, a service, later the window |
| Window (app) | No store, playback or keyring of its own in split mode: native dialogs, sign-in and Monochrome pages, browser companion | The user |
| CLI, MCP, TUI | Nothing; HTTP to the player | The user or an assistant |

**The app does not yet start or use a separate player** (thin window: being built). Today it still
runs everything itself, with the same service functions.

## Routes

| Route | Where | Credential |
|---|---|---|
| `/v1/window/{call,tools,events}` | Loopback only, only with `--window-access` | `windowToken` |
| `/v1/call`, `/automation/*`, `/v1/events` | Loopback | `token` (full) or read-only |
| `/v1/...`, web interface | Network listeners | Paired device tiers, guests |

Code: `D/src/window_access.rs`, `http.rs`, `remote_http.rs`. Both local values live in
`automation.json`, are new at each start, and are refused on each other's routes.

## Who may do what

- **Window** (`CallerScope::LocalApp`, set once in `window_access.rs`): every tool, file paths,
  uncleaned playback, no assistant switches or remote tiers. Destructive tools keep preview and
  confirmation. It counts as the owner for directory radio.
- **Window-only tools** (`handlers::window_only`): hidden from and refused to everyone else, in
  the daemon and again in `handlers::call`, so the app's own automation server obeys it too.
- **Assistants on this computer**: as before. Tools that drive the page need "Allow agents to
  drive the UI", checked in the player at listing and at call; only the window changes switches.
- **Paired devices, guests, party guests**: unchanged. `D/tests/fixtures/window_rights.txt`
  states every tool per caller; any other column changing is a change of rights.
- **Caller marks** (guest, non-owner, visibility, device, result scope) must follow work to other
  tasks and threads: `handlers::CallerMarks`. Check every new `spawn` on a request path.
- **Playing an unsaved directory station** needs the owner's choice of that occurrence
  (`State::may_open`, `E/directory_radio.rs`). Nothing moves onto one by itself.
- Same user, any program: can read `automation.json` and the library. Not a boundary.

## Player asks window

Events on the window's own event stream only (never the shared bus): `automation-*` page
requests, and `window-app-request {requestId, kind, payload}` for the app process; the answer is
the window tool `window_reply {requestId, result | error}`. Kinds: `companion.providerOperation`,
`ui.captureMain`, `ui.resizeWindow`. No window, or more than one: a plain error at once. Late or
lost answers time out; for a provider write the result says it may have happened.

## Files and rights

- Locks `.burrata-profile.lock` + `daemon.lock`: one owner per library, never deleted.
- `automation.json` / `automation-read.json`: 0600 (Windows access list), atomic, no links.
- Restore and reset journals: read only if plain, single-named, this user's, not writable by
  others; recovery files verified before a live database is touched.
- Sign-ins: on the app's library, the app's keyring entries and state file; the player is the
  only writer. A factory reset removes the app's and the player's own.
- Writes into audio files and playlist files: a failed write leaves the original byte for byte;
  a playlist changed elsewhere is not replaced without a choice.

## Start, stop, takeover

1. Resolve the data directory once; ask whose library it is before creating anything; lock.
2. Apply what is the player's to apply; recover interrupted file work; then watchers, playlist
   enrichment (window or app library only), workers and network requests.
3. The app's library opens only for an app identity of this version or newer, current schema, no
   pending reset or restore, browser queue already moved (refused: bytes unchanged).
4. Stop: writers, downloads, analysis, sync and backup are awaited under one deadline; the lock
   is held while a database is open. A CLI-started player quits after 30 idle minutes, counting
   sound still being sent.

## What the tests show

| Test | Shows |
|---|---|
| `D/tests/window_access.rs` | Each value opens only its routes; web origins and forwarding refused |
| `D/tests/window_rights.rs` | Rights of every caller for every tool, as listed |
| `D/tests/window_page.rs` | UI bridge: switch enforced, only the window changes it, no hang |
| `D/tests/window_local_files.rs` | Local file tools, failed writes, watcher runs once; none on a server |
| `D/tests/profile_owner.rs`, `app_takeover.rs` | Real processes exclude each other; journals, queue, reset |
| `E/` profile_lock, backup_manager, factory_reset unit tests | Unsafe journals and damaged databases |
| `T/player_comparison_tests.rs` | Same request, same answer and events in app and player (first cases only) |
| `S/handlers` caller marks; `D/src/party.rs` station tests | Who asked follows the work; station rule over both routes |
| `D/tests/android_tool_parity.rs`, `web_parity.rs` | Tool lists of the other clients |

## Known gaps

- No end-to-end run of a real window against a separate player; no system check on Windows or
  macOS beyond the CI tests.
- The window side is missing: answering `window-app-request`, page events, dialogs, companion
  library, sign-in handover (see "Left for whoever wires the window" in the functions list).
- Comparison cases cover only a few of the SAME and ADAPTED rows; the guard that every row has a
  case or a reason is not built.
- Not in the player: system media controls, Monochrome playback (next source is used), companion
  without an open window; background duties marked missing in "Work done without any command".
- `ui.captureMain` and `ui.resizeWindow` have no test and no app-side handler yet.
- The functions list describes c3fb5ff70; its status columns were not re-read after the groups.
