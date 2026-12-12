# Sync with another device

Status: design approved by the user; implementation in progress on branch `claude-device-sync`.
Binding for the implementation. Anything marked *Not yet* is described but not built.

## 1. Goals

- Two Burrata devices of any type (desktop, Android app with embedded daemon, headless server) keep
  their library data and, optionally, their source connections in step.
- Only devices already paired over "Share on network" with an **owner-tier** (`admin`/`manage`
  paired as owner) token may sync. Party guests, browser guests and read/control tokens never can.
- Started from Settings -> Share on network -> "Sync with another device". Both users confirm.
  Afterwards sync is continuous: whenever both devices are online, with catch-up on reconnect.
- Turning sync off on either side stops it. Nothing is deleted on unlink.
- Later (not now): replace the device pair with an account. The data model is therefore keyed by an
  opaque **sync peer id** (today: the peer's device id) and every record carries an **origin id**
  (today: the device id). An account integration only swaps what those two ids resolve to; record
  keys, clocks and tombstones are unchanged.

## 2. Categories

A sync link has a category set chosen at start: `library`, `connections`, or both. The set is the
intersection both sides accepted; a side may narrow but never widen what the other agreed to.

### 2.1 Library data (`library`)

| Record kind | Key | Notes |
|---|---|---|
| `setting` | settings key | Only the allow-list in section 4.3. Never audio device, paths, window, tab bar, anything secret. |
| `bookmark` | bookmark id | Name, note, position, track snapshot. |
| `note` | `kind/target_key` | Artist, album, track, playlist notes. Playlist-entry notes use `playlist_entry` with the **entry id** in the key (section 4.2). |
| `playlist` | playlist id | Name. Tombstone = deleted. |
| `playlist_entry` | `playlist id / entry id` | Track snapshot + position key. |
| `saved_entity` | entity id | Saved album or artist. |
| `saved_track` | track id | Track snapshot (in library). |

*Not yet:* custom radio stations and play history adapters (the engine supports them as ordinary
record kinds; they need an adapter each, see section 9).

Downloaded files are **not copied**. A synced track carries its metadata and `origin` (the device that
owns a local file, when the track has one). The receiving device shows "on <device>" and streams from
that device over the existing pairing link when reachable; the user can download it there one by one.
(*Not yet:* the "on <device>" UI row and stream proxy; the record already carries `fileOn`.)

### 2.2 Connections (`connections`)

| Source | What is sent | What the receiver does |
|---|---|---|
| Jellyfin | server URL, user, existing token | If the user is admin, create an API key named `Burrata <device>` via `POST /Auth/Keys` and store **that new key** locally. Otherwise copy the token and show a clear note ("copied the sender's sign-in; sign in again here to get your own"). |
| Navidrome (Subsonic) | server URL, user, token+salt | Create a new per-device sign-in from the sender's credentials by calling the server API; fall back to copy with a note. |
| Spotify, Lidarr, slskd, Discogs, Last.fm, AcoustID | key / cookie | Copied. |
| YouTube | nothing | **Never copied.** The receiver shows "Sign in to YouTube on this device". |

Secrets travel only inside the authenticated owner HTTPS channel (pinned certificate), inside the
`connections` message, and are written straight to the platform secret store (desktop keyring,
Android Keystore, headless encrypted file store) through the existing `CredentialStore`. They are
never written to the sync log, SQLite settings, audit entries, events, tool results, CLI output or
logs. Tool results and status report only provider names and outcomes (`created-key`, `copied`,
`copied-with-note`, `skipped`).

Connections are **one-shot per request** and are re-sent only when the user presses "Send connections
again": credentials are not a replicated log. (Reasoning: a revoked or rotated key on one device must
not silently overwrite a working one on another.)

## 3. Link establishment

Both humans confirm.

1. Initiator A calls `start_device_sync {peer, categories}` (UI: pick a paired device). A calls peer B's
   `device_sync_peer {op:"request"}` over the owner link with: A's device id and name, categories, a
   random 128-bit nonce.
2. B records a **pending request** and generates a 6-digit confirmation code. B's UI shows
   "<A> wants to sync <categories>" and the code, with Accept / Decline.
3. B's user taps Accept (tool `start_device_sync {action:"accept"}`); B marks the request accepted.
4. A's user types the code shown on B (`start_device_sync {action:"confirm", code}`); A sends
   `op:"confirm"` with `HMAC-SHA256(nonce, code)`. B verifies in constant time, max 5 attempts, 10
   minute expiry, then activates the link.
5. Both sides now store an `active` peer row. A's loop (the side holding the connection) runs
   exchanges; B answers them.

`dryRun: true` on `start_device_sync` validates the peer, tier and categories and reports what would
be synced (record counts) without creating any state or contacting B beyond a read-only `op:"hello"`.

Only the initiator holds B's connection (address, pinned fingerprint, owner token). B can still
originate its own exchange later if it also holds a connection to A; the protocol is symmetric and
idempotent, so both loops may run.

## 4. Replication

### 4.1 Clocks, records, conflicts

- **Hybrid logical clock (HLC)** per device. Encoded `"{wall_ms:013}-{counter:06}-{origin}"`;
  fixed-width so plain string order is the total order. On local change: `max(wall, last)`, counter
  bumped on tie. On receiving: HLC absorbs the maximum seen, so a device with a slow clock cannot be
  permanently overridden and a fast clock only advances ordering (clock skew beyond 24 h is rejected
  and reported).
- State per record `(kind,key)`: `{hlc, origin, deleted, payload}`. **Last writer wins per record**:
  the higher HLC wins; the origin id in the HLC breaks exact ties deterministically, so every device
  converges to the same winner.
- **Tombstones** are records with `deleted=1` and the delete's HLC. A later re-creation (higher HLC)
  wins over the tombstone; an older write loses. Tombstones are kept 180 days after both peers have
  acknowledged them, then compacted (*Not yet*: compaction is specified, not built).
- A *conflict resolved* is counted when an incoming op and the local current state came from
  different origins, differ in payload, and one overwrote the other.
- A local change is detected by **diffing** the live tables against the last synced state
  (`collect`), not by hooking every mutation. This keeps all existing write paths untouched. Applying
  a remote change then re-reading yields the same payload, so it produces no echo.

### 4.2 Playlists

- A playlist is a `playlist` record (name) and one `playlist_entry` record per **entry**. An entry has
  a stable **entry id** (the local occurrence id on the device that created it).
- Order is not a list stored in one record. Each entry has a **position key**: a base-62 fractional
  index string. The order is `(position key, entry id)`. Inserting between two entries generates a key
  strictly between theirs. Moving an entry rewrites only that entry's key.
- Consequences: two devices inserting at the same spot both keep their entries (same key, ordered by
  entry id); one device moving entry X while another moves entry Y keeps both moves; two devices
  moving X: LWW. Removing is an entry tombstone. No concurrent edit can lose an entry unless one side
  deleted it.
- Locally the occurrence ids are regenerated when a playlist is rewritten, so a per-device table
  `sync_entry_ids(playlist, occurrence)->entry id` keeps the stable identity and entry notes follow it.
- Entry notes sync as `note` records keyed `playlist_entry` / `<playlist id>/<entry id>`.

### 4.3 Settings allow-list

Synced: preference keys on an explicit allow-list (theme, language, library display options, playback
behaviour such as crossfade and gapless, lyrics options, playlist-sync options). Anything not on the
list is device-specific or sensitive and is never read by the sync code. Excluded by rule: any key
containing `device`, `path`, `dir`, `folder`, `window`, `tab`, `token`, `secret`, `key`, `cookie`,
`password`, `permissions`, `sync`. The allow-list is code (`SYNCED_SETTING_KEYS`), reviewed by tests.

### 4.4 Wire protocol

All traffic is the existing owner-authenticated `POST /v1/call` to the tool `device_sync_peer` (scope
manage, tier check in the handler: refuses unless the caller token is owner tier, since tool scope
alone would admit a manage token). Messages (JSON):

- `hello {deviceId, name, protocol}` -> `{deviceId, name, protocol, categories}`
- `request`, `confirm`, `accept` (section 3)
- `exchange {from, categories, since, ops[]}` -> `{ops[], upTo, conflicts}`
  `since` is the highest log sequence of the *responder* the initiator has already applied; `ops` are
  the initiator's log entries after the responder's acknowledged cursor, each
  `{kind,key,hlc,origin,deleted,payload}`. Batches <= 500 ops / 4 MiB, repeated until both sides drain.
- `connections {items[]}` (section 2.2), answered with per-provider outcomes only.
- `unlink {}`.

Each accepted op (local or remote) is appended to the local **oplog** with a monotonically increasing
sequence. Peers keep two cursors: `pulled` (peer log position applied here) and `pushed` (our log
position the peer has). Ops originating from the peer are not echoed back to it. Exchanges are
idempotent: re-applying an op with an equal or older HLC is a no-op, so retries and reconnects are safe.
Catch-up on reconnect is the same exchange from the stored cursors.

Reachability is checked every 30 s (and on a local-change nudge debounced to 2 s). Offline is not an
error: status shows `offline`, pending changes accumulate.

### 4.5 Stopping

`stop_device_sync {peer}` marks the link `stopped` locally, sends `unlink` best-effort and removes the
peer's cursors. The peer, on `unlink` or when it next sees `stopped` in a reply, stops too. No data,
tombstone-free: nothing is deleted. Re-linking later starts a fresh exchange from the full state (LWW
merges it harmlessly).

## 5. Tools and CLI (manage scope, owner only)

- `start_device_sync {peer?, categories?, action?, code?, dryRun?}` actions `request` (default),
  `accept`, `decline`, `confirm`.
- `get_device_sync_status {}` -> peers, state (`pending|awaiting-code|active|offline|stopped`),
  categories, last sync, pending changes (local ops not yet pushed), conflicts resolved, the pending
  incoming request with its confirmation code (code is shown to the owner, not a secret), connection
  outcomes. Never contains tokens, keys or credential values.
- `stop_device_sync {peer}`.
- `device_sync_peer` is internal to the pair link; it is hidden from MCP listings.
- CLI: `burrata sync start|status|accept|confirm|stop`.

## 6. Security notes

- Owner tier only, enforced twice: in the tool handler (principal tier) and by only ever dialing peers
  whose stored connection is an owner pairing. Plain HTTP is never used (party-guest only).
- Secrets: section 2.2. A test records all log output and tool results during a connections copy and
  asserts the secret never appears.
- Library payloads can include private notes and history; they only travel on the pinned owner link.
- Remote op validation: kinds allow-listed, keys <= 512 bytes, payload <= 256 KiB, settings keys
  re-checked against the allow-list on **apply** (a malicious peer cannot write arbitrary settings),
  ops from a category not agreed are dropped.
- A peer cannot make the receiver delete files: sync never touches the filesystem.
- Rate/size caps per exchange; HLC skew guard.

## 7. Status model

`get_device_sync_status.peers[]`: `{peerId, name, state, categories, role, lastSyncAt, pendingLocal,
conflictsResolved, lastError?, connections?:[{provider,outcome}]}`.

## 8. Tests

Two in-process daemons: pair; request/confirm (wrong code refused); library both ways; concurrent
edits converge; playlist reorder and insert concurrency; tombstones (delete wins over older edit,
re-create beats tombstone); connections copy (secret reaches the receiver's store, absent from logs
and tool output); YouTube excluded; unlink stops and deletes nothing; guest/non-owner refused. Store
unit tests cover HLC ordering, fractional keys, merge convergence under random op orderings.

## 9. Not built in this change

- Radio-station and play-history adapters; "on <device>" streaming UI; tombstone compaction.
- Desktop and Android hosts: registering the peer directory (keyring/Keystore) and the Jellyfin /
  Navidrome / Spotify credential hosts that live in `src-tauri`.
- Account-based pairing (section 1).
