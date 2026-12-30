# Sync with another device ("Your devices")

Status: approved by the user; implemented on branch `claude-device-sync`. Sections marked
*Not yet* are specified but not built (listed in section 11).

## 1. Model in one paragraph

All of one owner's devices form **one sync group** ("Your devices"). A device joins from any
member (confirmed on both devices) and thereby joins the whole group, hubs included. Any device can
be a **hub** (in practice an always-on headless server): it holds a full replica, so devices that
are never online together still converge through it. Replication is multi-peer and transitive
(A <-> hub <-> B) using hybrid logical clocks and independent delivery cursors for each peer,
category and origin. Recoverable library deletions sit in Trash for 30 days. Everything syncs by default, each category can be switched off
per device. Connection secrets are sealed end to end for the receiving device; a hub only relays
them unless its owner opts a specific connection in.

Only **owner-tier** paired devices take part (non-guest token of the manage tier or above, over the
pinned HTTPS link). Party guests, browser guests, read and control tokens are refused. Plain HTTP is
never used.

## 2. Group, ids and the account path

- `group id`: random 128-bit id, created when the first link is confirmed, adopted by every device
  that joins. Stored in `sync_meta.group_id`; carried in `hello`, `request_v4` and device records.
  A device that already belongs to a different group refuses (`remove it there first`).
- `device id`: random per-device id (`sync_meta.device_id`); it is the **origin** in every clock.
- Later (not now): accounts. The account id replaces the group id, device ids stay origins, nothing
  else in record keys, clocks, tombstones or sealing changes. Keep both opaque.
- **Leaving / removing.** Turning sync off on a device (`stop_device_sync`) ends that link only;
  nothing is deleted. *Removing a device from the group* (`removeDevice`) publishes a signed
  **removal certificate** (`device_removal` record: target id, signer id, time, signature) and
  tombstones every secret sealed for it. Every device that receives the certificate acts on it only
  if the signer is this device itself or a trusted device that is not a hub (section 14); a bare
  tombstone of a device record is refused by the store. Each member then stops its link with that
  device, refuses its exchanges and revokes its tokens. Its sync key is no longer sealed to. Data
  already on the removed device is not touched. A removal is final until the owner takes it back
  on a device with `forgetRemoval` (local only): the marker and the certificate are cleared there
  and the device can be linked again through a normal confirmed request. Do the same on every
  device that should accept it again.
- Devices relay for each other: the group is a connected graph of links, not necessarily a star. A
  device joined through a phone receives the hub's data through the phone and vice versa; a hub only
  makes this always-available.

## 3. Categories (all on by default, each toggleable per device)

| Category | Records | Notes |
|---|---|---|
| `library` | playlists + entries (order, section assignments, entry notes), Liked Songs, saved albums/artists, custom radio stations, bookmarks, notes | Liked Songs syncs without enabling Settings or connections. |
| `history` | play history | one immutable session ID per play, registered by the engine; each device keeps its first copy, and a differing copy is not published again |
| `settings` | shared settings | only the allow-list `SYNCED_SETTING_KEYS`; never audio device, paths, window, tab bar, secrets |
| `connections` | sealed connection secrets | section 7; YouTube included |
| `sources` | confirmed source matches of saved provider tracks (the verified playback source cache: recording, fingerprint, provider, provider id, permanent URL, expiry, match evidence) | advisory: the receiving device re-checks the evidence before it plays from a source; the evidence keeps only its known fields (no secrets, no file paths); an expired match or one for a track the receiver does not have is not applied (kept and retried when the track arrives) |

A link carries the **intersection** of what both owners kept on: the requester proposes, the accepting
device may narrow (`accept` with `categories`). A device never receives categories it switched off,
and ops of an unagreed category are dropped on receipt. Device records (public key, name, hub flag)
travel on any link.

Downloaded files are **not copied**. A synced track from a file on another device shows "on <device>"
and streams from it over the pairing link when reachable; downloadable one by one (*Not yet*: the
"on <device>" row and the stream proxy; sync already carries the track metadata).

## 4. Link establishment (both humans confirm)

1. A: `start_device_sync {peer, categories}`. A calls B's `device_sync_peer hello` (protocol,
   hub flag, group id), then `request_v4 {deviceId,name,categories,nonce,groupId}`.
2. B stores a pending request with a 6-digit code and shows "<A> wants to sync <categories>".
   B's owner presses Accept (optionally narrowing categories). Only then does B's status show the code.
3. A's owner types the code. A sends `confirm_v4 {proof = HMAC-SHA256(key=nonce, msg=code)}`; B checks
   it in constant time (5 attempts, 10 minute expiry, request bound to the requesting token).
4. Both store an `active` link; B adopts or founds the group and returns its id; A adopts it. A runs
   the first exchange immediately.

`dryRun` on the request validates peer, reachability, compatibility and reports how many records
would be sent, creating no state. The initiator holds the connection (address, pinned
fingerprint, owner token) in the platform store; the responder is stateless apart from the link.

## 5. Replication

### 5.1 Clocks, records, conflicts
- HLC string `"{wall_ms:013}-{counter:06}-{origin}"`; string order is the total order. Receiving
  advances the local clock; wall clocks more than 5 minutes ahead are rejected.
- Per-record last-writer-wins. State per `(kind,key)`: `{hlc, origin, deleted, fp, payload}`.
- A *conflict resolved* is counted when an op and the local state came from different origins and
  differ, and one overwrote the other.
- Notes and bookmark notes carry a per-record version vector. The current write is
  `hlc`. For each author of observed predecessors, retain its greatest HLC, with
  the newest entry in `base` and the rest in optional `ancestors`. An author's clock
  increases on every write, so a predecessor covers only clocks from **that author**
  at or below that entry. Compare each head with the other record's context in
  both directions. Total HLC order chooses the winner but cannot prove ancestry.
- Local edits, tombstones, recreations, restores and recovery extend the context.
  Conflict merges join both parents by per-author maximum and publish a fresh HLC.
  A relay preserves the context and can itself merge concurrent live texts.
  The group limit bounds context to 64 authors. With further device churn, evicted
  evidence is unknown and a replay may preserve an extra copy. Protocol 2 stores
  compact retained clocks by author on read. Already discarded evidence is unavailable.
- Most local changes are found by diffing the live tables against `sync_records` (`collect`).
  An untouched default setting is not a local edit.
- Playlist entries have a stable **entry id** and a **position key** (base-62 fractional index);
  order is `(position, entry id)`. Moves rewrite one key; concurrent inserts at one spot keep both;
  concurrent reorders of different entries both survive; same entry is LWW.
  Only entries outside the longest run already in order get new keys. A new run gets evenly spaced
  keys in one pass, and an entry added at either end counts on in steps of one. Neighbours are
  rewritten only when no key of at most 4,096 characters fits between them.
- A playlist section assignment is a separate library record keyed by playlist and stable
  entry ID, so moving an entry and assigning that entry to a section can merge independently.
  A section UUID assigns the entry, and explicit null clears it. A missing legacy record
  leaves the local assignment intact. Local changes record the edit with the hierarchy
  update. Sync projects received assignments when the entry and section are available.
  Reordering duplicate recordings preserves each local occurrence's annotations.

### 5.2 Independent delivery cursors and relay

- Every record kind has its own stream. Library records, history, settings, playback sources,
  sealed connections, playlist section assignments and membership advance independently.
  The live Liked Songs choice has a separate stream because either Library or Settings permits it.
- Each sender assigns a new, increasing local delivery sequence to every winning write, including
  arrivals from another device. `sync_outbox` holds just the current sequence for each record.
  Its original HLC and origin still decide conflicts. An older change that reaches a hub late
  gets a new position on the hub even if the hub already forwarded a later HLC from that origin.
- A receiver records the sequence it accepted from each direct sender for each stream and origin
  in `sync_receipts`. It commits the receipt with the record and any pending live write. An already
  superseded operation also counts as received. A rejected operation prevents advancement past
  it in that stream and origin. A lost reply can only cause an idempotent retry. A device may
  receive the same version back on a different hop. An equal HLC never creates a new delivery.
- The wire vector reports only receipts for the other end of this link, keyed by
  `@2:<sender>:<stream>:<origin>` with decimal sequence values. Each side saves the vector
  reported by that peer in `sync_peers.vv`. Pending counts, delivery and compaction all use
  the same cursors. Missing cursors start at zero. A disabled category makes no progress
  from traffic in other categories. Enabling it sends all outstanding current records.
- Each link rotates the first stream and origin, then selects one outstanding record
  from each in turn. Sort the selected page by sender sequence before transmission.
  Never advance past an unsendable record in its stream. A rejected change remains
  pending and the link reports a delivery warning until progress resumes.
- Local changes exceeding 256 KiB of serialized JSON or 512 bytes of key stay local.
  Status reports a warning until the record fits. An oversized playlist organization
  must be reduced before it can sync. Other streams continue independently.
- Each batch carries up to 500 operations in increasing sender sequence order. The initiator
  requests current permissions and receipts before uploading. Subsequent pages use `continue`
  to reuse local collection. Only the returned vector acknowledges delivery. The initiator dials
  every 30 s and on demand (`syncNow`).
- One exchange moves at most 200 pages. The store step that applies a reply also keeps the marker
  `incomplete:<device>` when more is known to come, from the first reply on, and removes it with the
  last page. So the marker also survives a lost connection or a restart.
  At the page limit the next run starts at once, after the other devices had their turn; an exchange
  in which 20 pages in a row got nothing through stops and waits for the next timed run. Results carry
  `complete` per device; status carries `incomplete` per device and `unappliedChanges` (received
  records that cannot be written yet, without source hints that wait for their song).
- A stop is final for everything already running. Every stop, unlink and removal raises a count per
  link. An exchange notes the count when it is admitted and compares it at each store step, under the
  same lock, also when it answers the other device or resumes a stopped link. A stop first marks the
  link stopped, then waits up to 30 s for the running step; if that does not end, the stop reports an
  error and may be repeated. A remote `unlink` is confirmed under the same rule, else it is repeated
  at the next contact. A resume drops a stop notice the other device has not heard yet.
- Written changes are announced as `automation-library-changed` or `play-history-changed` with
  `{at, source: "sync"}` and no names or ids. The first is sent at once, further ones at gaps growing
  from 1 s to 16 s while changes keep coming. An open page reads its loaded rows again, keeps its
  place and selection, and waits while a row is dragged, a move is saved, a row menu is open or a field
  in a row has the focus. That is checked before reading and again right before the rows change. Rows of
  a playlist carry `playlistEntryId`, which names one entry for good, also between copies of a song.
  Selection and removal use it; without it (an older host) a changed list drops the selection.
  Guests never receive `play-history-changed`.
- On first open after upgrading, seed the sending order from all surviving records including
  tombstones. Clear old peer vectors and one-time replay markers. Infer no receipts from v1
  maxima, including on unchanged links. A previous build's already-purged keys cannot be
  reconstructed from a maximum clock alone.

### 5.3 Deletions and the 30-day Trash
- Deleting a playlist, bookmark, note, radio station or saved item produces a tombstone that keeps
  the **last live payload**. Tombstones sync everywhere.
- Every device lists deletions of the last 30 days (`get_device_sync_status.trash`) and can
  `restore` one (an ordinary newer write, so the restore syncs too). Entry and playlist restores
  bring back the same entry ids and order.
- After 30 days compaction may discard the recoverable payload once every linked peer that
  selected this category has acknowledged its delivery sequence. Stopped links count until
  removed. Pending local writes retain their payload. With no links nothing is compacted.
  Membership expiry and capacity limits apply only to live records.
- The key, deletion flag, origin, HLC and delivery sequence remain in the replica indefinitely.
  New links and newly enabled categories receive these deletions even after compaction. Older
  copies cannot replace them. A newer deliberate library restore wins normally. History session
  deletions are permanent even if a peer collects the same old session under a later HLC.

- History tombstones carry a null payload from creation. Each compaction pass examines at
  most 2,000 candidate records in one transaction and persists the last clock, kind and key.
  A pass can compact zero rows before reaching the end. Later passes wrap and revisit skipped
  records. Collection uses a partial index excluding compacted evidence.
- An in-memory SQLite fixture with 25,000 compacted history deletions, 36-character
  UUID keys, one 32-character origin, 53-character clocks and 4 KiB pages used about
  **532 bytes per retained deletion** including delivery indexes. Keeping the older
  partial tombstone index raised that to **594 bytes**. New indexes exclude compacted
  keys. These figures measure allocated page growth from an empty schema. Real profiles
  can use more space from fragmentation, longer keys, WAL and uncompacted records.

**Future work.** Introduce a 128 MiB soft budget per profile and a protocol for authoritative
checkpoints or retired origin generations. Require stale replicas to resynchronize before
discarding their deletion evidence. Age or size alone cannot safely authorize eviction.

## 6. Wire protocol

Tool `device_sync_peer` runs over the existing owner-authenticated `POST /v1/call` with scope
`control`. The handler checks the owner's token and the device binding for the link.
Protocol **4** uses `hello`, `request_v4`, `confirm_v4`,
`exchange_v4 {protocol, from, vv, ops[], continue} -> {protocol, vv, ops[], more}` and `unlink`.
Versioned operations prevent pre-4 builds from merging pages on existing links in either direction.
Both endpoints must upgrade. Protocol 4 requires support for `archivedText`.
When present on a note or bookmark, this field carries a separately sequenced
original text. Persist it before acknowledging delivery even if the carrier
record is stale. On upgrade, re-offer stored versions once with fresh sequences
because older receipts only prove delivery of the carrier.
Each wire operation includes `delivery: [sender, sequence]`.
The sender must match the authenticated peer and sequences must increase within a page.
Validation of every op: known kind, key <= 512 B, payload <= 256 KiB, parseable clock matching
origin, setting keys re-checked against the allow-list **on apply**, category agreed.
The local user tools (manage scope, owner only) are `start_device_sync` (`dryRun`; actions
`request`, `confirm`, `accept`, `decline`, `syncNow`, `sendConnections` (seal again), `useConnections`,
`setConnections`, `setAiKey`, `removeDevice`, `restore`), `get_device_sync_status`, `stop_device_sync`.
Status: peers (hub flag, state, categories, last sync, pending changes, conflicts), "synced via",
group id, known devices, Trash, incoming request with code, connection outcomes. No tokens or keys.

### Beats, key, tempo, loudness and tap corrections

Whole-song measurements and tap corrections travel in their own `exchange_v4` request, `op: "beats"`, not as sync records
(`storage_beat_sync.rs`): `"beats": {"have", "epoch", "upto", "more", "items": [[kind, key, rank, origin, payload]]}`.
A hub says `"beats": true` in its ordinary answers; one without it is never sent the request. The protocol number stays.

- **When:** only on links where both devices share the library. Every device's ordinary exchange comes first, then one
  page per device in turn, for at most 20 s; what is left waits for the next run, which starts at once. A device that does not answer
  within 10 s is left out until the next run.
  A page holds at most 400 items or 128 KB. A failure is logged and never fails the sync.
- **Exact audio only:** a file's hash, a server's song ID, or a stream whose encoding is known. A tap made where the
  encoding is not known stays on its device, because equally long encodes can start at different moments.
- **Key:** a hash of the file's content, or of provider, source ID and encoding. Never a local row ID. The length
  the beats were found on is part of the payload and is checked before use. Sources that are not proven to be the
  song (`playback_only`) are left out, and so is everything computed for guests.
- **Analyses:** the greater (method, model context, bytes) wins; no clocks. Raise `BEAT_METHOD` with
  `ANALYZER_VERSION`. Synced beats stay in `beat_sync` (at most 50,000) and are used where the device's own are
  missing or from a shorter context.
- **Other measurements.** Kinds 2, 3 and 4 carry tempo, musical key and loudness independently. A peer
  that knows only grids (0) and taps (1) skips them. The new reader uses a fresh position so an upgrade
  can retrieve fields an older reader skipped. The same library permissions, directions, page limits and
  50,000-row cache apply. On upgrade, exchange visits existing cache keys in small batches.
- Each field prefers the newer method, then confidence or completeness, then canonical payload bytes.
  Only whole files and whole streams with proven audio identity qualify. A stream level needs at least
  99% coverage. Older stream levels without a verified rendition stay local. No waveform, tags, paths,
  file seals, decoder proofs or recording IDs travel. A device binds the result to its own asset or
  resolved encoding. Local tags and manual edits including cleared fields take precedence.
- Volume uses the level and peak, including a measured stereo mix when available. Album levels are
  derived locally from the members. Playback still verifies local files and decoder capabilities.
  Receiving a measurement never changes the gain of an active song.
- **Corrections:** the later edit wins (time, then device ID), a removal leaves a dated marker. They always apply
  over an analysis because they live in their own table.
  `beat_tap_shared` remembers which ones name exact audio. Restoring a backup does not bring back a correction that was
  removed after it was made.
- **Position:** each device numbers its rows; a peer remembers `epoch:number`. A new or restored database has a new
  epoch or a lower number and is read from the start, which changes nothing that is already there.
- **Backup:** backups contain the corrections as before, not `beat_sync`. Restored corrections count as edits when
  they differ from what the device knew.
- A hub with an older version does not pass beats on.
- Not sent: results computed for guests, onset prints and the fine levels of the zoomed view.

## 6a. Per-device sync access

Sync tools are manage scope, and manage tokens exist only with the global `remoteManage` opt-in.
Instead of turning that on for every paired device, the owner can allow **one device** to sync:

- A paired control-tier (or higher) device calls `request_device_sync_access`. The owner sees, in
  Settings, Paired devices: "Allow <name> (device <id>) to sync your library and connections?" with
  **Accept** and **Decline**.
- Accept (`set_device_sync_access {deviceId, allowed: true}`, manage scope, the owner at the app or a
  manage token) sets `syncAllowed` on that device's token record. The device keeps its tier. It
  gains exactly `start_device_sync`, `get_device_sync_status` and `stop_device_sync` (policy
  `SYNC_TOOLS`), and counts as owner for the `device_sync_peer` link checks. Nothing else of the
  manage scope opens up. The categories it may sync are still chosen per link (section 3).
- Decline, or **Stop syncing** later (`allowed: false`), clears the flag and any pending request.
  Revoking the device removes it with the token. Other paired devices keep their own state.
- Never available to: guests (browser or party), downloads-only devices, read-only devices. A device
  cannot answer for itself. No global `remoteManage` is needed.
- Tests: decline keeps the control tier; accept enables sync; revoke removes it; guests and
  downloads-only devices cannot hold it; the policy opens only the sync tools; the request is shown
  in the client list.

The paired device's **Sync library, history and settings** and **Sync saved sign-ins and keys** switches apply in both directions
on its link, within the link's negotiated categories. Sync library covers library items, history,
shared settings, and confirmed sources. Sync saved sign-ins and keys covers sealed provider connections.
Membership records still travel on any link carrying an enabled category.

Switching library sync off pauses those records while connection sync can continue. Turning it
back on resumes with the same link and original record clocks. Each stream continues from
its last receipt on that link, including records that arrived through another device while paused.

## 7. Connections and secrets

- Each device has an **X25519 sync key pair**; the private half is in the platform secret store
  (daemon: owner-only file; desktop keyring and Android Keystore via the same `SecretStore` trait,
  *Not yet* wired in the apps). The public half is in its replicated `device` record.
- A device that has a connection and a link with the `connections` category **seals** it for every
  device that wants it: ephemeral X25519 -> SHA-256 KDF bound to both public keys -> ChaCha20-Poly1305,
  AAD `sender>recipient|provider`. The result is the replicated record `sealed_secret/<provider>/<recipient>`
  (ciphertext only). The hub, and anything else on the path, stores and forwards ciphertext and
  cannot open it. A device that joins later gets secrets re-sealed by any online device that has them.
- Only the recipient opens it and hands it to the platform store. Receiver rules: an existing
  connection is kept (`kept-existing`, shown in the status); to replace one, disconnect it on the receiver first; Jellyfin
  with an admin token -> a new API key named `Burrata <device>` via `POST /Auth/Keys` (`created-key`),
  otherwise the token is copied with a note (`copied-with-note`); Navidrome cannot mint a second
  credential from a token, so it is copied with the same note; Spotify, Lidarr, slskd, Discogs,
  Last.fm, AcoustID are copied. **YouTube travels like the others** (the Connections category is on by default): the stored YouTube session is sealed end to end, a hub only relays
  it, and the receiver verifies it with YouTube before keeping it (the same check as the YouTube
  session handoff). An existing YouTube sign-in is kept; a receiving device never overwrites a sign-in it has.
  Risk: YouTube may rotate or invalidate cookies when a session appears on a second device or
  address; if the check fails the receiver shows "Sign in to YouTube on this device" and the other
  device keeps working.
- **Hub is relay-only by default** (`connectionProviders = []` in its device record, so nobody seals
  for it). `useConnections {providers}` on the hub opts specific connections in; the group then seals
  those for the hub too.
- **Automatic.** Nobody sends connections by hand: a connection is sealed for every trusted member
  device that receives connections when the device joins, on every exchange (a new or added
  connection is picked up within the 30 s sync tick, or at once when the host calls
  `connections_changed`), and after approving a device. `sendConnections` only seals again.
- **Per-device switch.** `setConnections {enabled}` (local) turns the Connections category off or
  on for this device. Off: nothing is sealed for it or from it and nothing received is opened
  (`connectionsEnabled` in the status); the other categories are unaffected.
  A key already on a relay counts as sent and can still reach another device while the sender is offline, until the relay receives the withdrawal from any device.
- **Sync AI key** (`setAiKey {enabled}`, local only, status `syncAiKey`) defaults off on each
  device, including after updates. Both devices need it and Connections enabled. Turning either
  off leaves existing copies. The signed provider list must explicitly name `lyrics_translation`.
  Older devices advertising all connections do not receive it. Hubs also need `useConnections`
  and the sender's `allowHub` grant. Guest and party sessions cannot participate.
  Session-only AI keys never leave the device. Only a saved key, provider, validated base URL,
  main model and per-task models travel sealed. Restore keeps the local key’s address binding
  out of portable backups and preserves it alongside the local connection settings.
  An open Connections form saves only edits. Stale AI edits are rejected after import.
  Unknown providers and invalid addresses are refused. An existing key or changed service
  configuration is kept. The staged key stays inaccessible until the service settings and
  local consent changes commit together. Translation, AI first, automatic artist information
  and song matching (including look-ahead) start off. Ask AI and Explain with AI require
  an explicit request. Languages, limits, usage and consent stay local.
- Secrets exist in plaintext only in the sealing/opening moment inside the process. They are never in
  `sync_records`, status, tool results, events, audit, or logs; `ConnItem` has a redacted `Debug`.

## 8. Security notes
- Owner tier enforced in the handler from the authenticated token (not a request field); a link is
  bound to the token that confirmed it.
- Hub compromise exposes library data (it is a replica) but not sealed secrets.
- The sync code never touches the filesystem beyond the SQLite store.
- Size, batch, attempt and clock-skew caps; constant-time proof check.
- Known limits: LWW can overwrite a concurrent edit (counted as a conflict, recoverable only for
  deletions via Trash); a malicious owner-tier peer can write any library record (it is the owner).

## 9. API and tools
Manage scope, owner only: `start_device_sync`, `get_device_sync_status`, `stop_device_sync`;
internal: `device_sync_peer`. CLI: `burrata sync start|status|accept|confirm|stop|remove|restore`.
Gaps are logged in `docs/api-improvements.md`.

## 10. Tests
Store: HLC order, fractional keys, tombstones, delete-vs-edit, convergence, reorder/insert
concurrency, entry notes, setting allow-list, hostile ops, per-stream receipts, late hub arrivals,
v1 migration, interrupted paging, compaction, stale copies after linking, Trash restore, groups.
Service tests cover protocol mismatch, delivery order and permission changes on serialized pages.
Daemon (in-process daemons over HTTPS):
confirmation flow and owner tier, two-way sync, hub catch-up with the desktop shut down,
concurrent edits through the hub, Trash restore through the hub, sealed secret unreadable by the hub
(secret absent from hub files and every tool result), YouTube offered and stored like the other sign-ins, Jellyfin key creation and
fallback, unlink deletes nothing, removal cuts a device off everywhere. UI: vitest.

## 11. Hosts, hub admission and what is still open

Hosts. One service (`DeviceSyncService`) on every platform. The headless daemon, the desktop app
and the Android embedded daemon all build it with `StoredPeerDirectory` (peer list without secrets
in `sync-peers.json`; each peer token in the platform credential store under `sync-peer:<id>`) and
`CredentialSecrets` (the sync private key under `device-sync:device-sync-key`). The credential
store is the OS keyring on the desktop, the Keystore-encrypted store on Android and the keyring or
encrypted file on a server. No secret is a plaintext file. The peer list is replaced atomically;
a damaged list is reported and never overwritten or read as empty. A device is paired to another with the
`pairPeer` action (address, code, optional fingerprint), the same on every host.

Sign-ins. `BuiltinConnections` covers slskd, Discogs, Last.fm, AcoustID, Lidarr and the optional AI key everywhere. The
desktop adds `DesktopSignIns` (Jellyfin and Navidrome through the app's own sign-in services, whose
password lives in the system keyring). The app stores a password, not a token, so those items travel
marked `secretKind: password` and are copied with a note; the Jellyfin API-key route (section 7) is
used when the sender holds a token. Spotify and YouTube sessions travel like the other sign-ins on the desktop app: the managed
session exports its stored session, and the receiver keeps it only after the provider confirms whose it
is (the same status check as signing in). Android and the headless server have no managed session
manager yet (the shared provider-session crate holds only validation and storage shapes), so they
neither send nor keep these two until that manager exists; the receiver shows "sign in on this device".

Play history and saved tracks. History is a registered `SyncDomain` (one record per session id,
category `history`). Saved single tracks are records of kind `saved_track` (provider tracks only);
a remote removal is held back while the track is in a playlist, favourited or has a local file.

Hub admission. A member that joins through another member is introduced to every hub the
introducer is linked to. The new member (initiator) calls `hubs` on the member it joined; that
member asks each of its hubs to `admit` the newcomer. The hub mints an owner-tier device token and
remembers `admit:<device id> = <token id>|<expiry 10 min>`. The newcomer joins the hub with that
token and `confirm` proof `admitted`, which the hub accepts only when the calling token is the
minted one. Hubs the newcomer already has are offered to the member in the other direction
(`receive_hub`). Only a hub with a token minter (headless daemon) can admit. Tokens move only over
pinned-TLS owner channels and are stored in the credential store.

Still open: the "on <device>" row and the cross-device stream proxy; an account-based group;
Spotify copy; an API-key sign-in mode for Jellyfin in the desktop app.

## 12. Security hardening (review round 1)

- Device keys. Each device has an X25519 sealing key and an Ed25519 signing key (derived from the
  one stored secret). Both public keys are exchanged inside the confirmed link and pinned
  (`member:<id>`). Each side signs an endorsement of the other's keys at confirmation. A device
  record is accepted for sealing only if it carries a valid self-signature and is pinned here or
  endorsed by a trusted member (chain). A hub stores and relays records but cannot introduce one.
- Sealed secrets are signed by the sender and opened only when the sender is trusted. The `forced`
  overwrite is gone: an existing sign-in is never replaced. The Jellyfin endpoint must be an
  http(s) URL without credentials.
- Pairing steps (`accept`, `confirm`, `pairPeer`, `removeDevice`, `useConnections`, `setConnections`, `setAiKey`,
  `sendConnections`, `restore`) and the pairing code in status need a person at the device: the
  device's own browser/app session or an admin token minted on it. A remote bearer manage token
  gets a refusal and never sees the code.
- Removal revokes the removed device's owner tokens on this device and says which secrets it
  already holds. A removed device cannot republish its record.
- Hub admission: one live grant per device (a repeat revokes the previous), at most 8 pending,
  unredeemed grants revoked after 10 minutes, a grant is only offered for a hub the group already
  vouches for, and the hub must prove its identity with a signed challenge before anything is sent.
- Replication: forward clock skew 5 minutes, counter bounded, peer acknowledgements from the
  future ignored, batches also cut at 512 KiB, a record that cannot be written locally is held and
  never turned into a tombstone, a stopped link keeps holding tombstones until the device is removed.
- A credential store read error is an error: the sync key is never regenerated on a failed read.
- Known limits: op origins are not individually signed (a peer can still claim another origin
  within the 5 minute skew); secrets are not zeroized in memory; the CLI takes codes as arguments.

## 13. Hardening, round 2

- Trust. A device is trusted for sealing and for opening its secrets when its record is validly
  self-signed with a sequence number that never goes backwards, it was not removed, and it is
  pinned here (confirmed link), approved here by the owner (`approveDevice`), or endorsed by a
  trusted member that is not a hub. A hub's endorsement never counts, so a hub cannot introduce a
  device. A device that only a hub vouched for is listed as `pendingApproval` and gets nothing
  until a person at this device approves it. Secrets from a sender that is not trusted yet wait
  (outcome `waiting-for-approval`) and are opened after approval.
- Removal is final. The device record becomes a tombstone, `removed:<id>` is stored permanently
  on every device that sees it, the pins are deleted, the link stops, and its access tokens
  (`link:<id>`, `admit:<id>`) are revoked on every device that holds them, the hub included. No
  later record clears the marker. A live device record must be authored by that device and a
  live sealed secret by its sender.
- Rule for connections (replaces "Send connections again overwrites"): a receiving device never
  overwrites a sign-in it already has. To replace one, disconnect it on the receiver first.
  `sendConnections` only seals again (for example after approving a device). Pass both `peer`
  (the recipient's device ID) and `providers` (the sign-ins to resend) to limit a recovery
  to those sign-ins and that device. Existing device and connection permissions still apply.
- Clock: an op more than 5 minutes ahead is refused, and the link shows "the clocks differ by more
  than 5 minutes". Records that cannot be written locally are kept, retried on every exchange and
  counted in the status (`unappliedRecords`).
- Signed texts are JSON arrays (no separator ambiguity). A hub grant is dialled only after the hub
  is known to the group, and an address that fails verification is forgotten.
- What "local" means (the only callers who may accept, confirm, pair, remove, approve, restore, or
  see a pairing code): a request from the device's own browser or app session (cookie, same
  origin, with the `X-Burrata-Request` header, never a guest), a call made inside the app itself,
  or a bearer token of the Admin tier, which can only be minted on the device. A remote bearer
  manage token is never local. Note that an Admin token used from another machine, and a request
  that reaches the loopback listener through a reverse proxy, also count as local.
- Secrets are zeroized after use (the connection secret, the key text read from the store); the CLI
  reads pairing and confirmation codes from stdin or a prompt, and warns if one is given as an
  argument.

## 14. Hardening, round 3 (simplified trust model)

- **No endorsement chains.** Nothing another device publishes makes a device trusted. A device is
  trusted for sealing, and for opening its secrets, only if its record is validly self-signed with
  a sequence number that never goes backwards, it was not removed, and its keys were (a) pinned
  here over a direct, human-confirmed link, or (b) approved here by the person at this device
  (`approveDevice`). The key exchange at confirmation still has each side prove it holds the
  other's keys, but no endorsement is stored or published. Sections 12 and 13 that mention
  endorsements are superseded by this one.
- **One exception: a hub introduction.** A device that joins through another member (no code,
  see section 11) learns the hub from that member, which passes the hub keys it pinned itself.
  This is one hop from a device pinned here over a confirmed link that is not a hub; it is not
  stored or published as an endorsement, and the hub must prove exactly those keys and its hub
  role with its own signature before the device pins it (as a hub, which holds no secrets until
  `allowHub`). A hub never introduces anyone, and nothing else is introduced this way.
- **Approval by key.** `pendingApproval` shows name, id and a key fingerprint (six groups of four
  hex digits, SHA-256 over both public keys); each device shows its own fingerprint in its status
  so the person can compare them. `approveDevice` takes the id or the fingerprint; a name works
  only when exactly one device has it, otherwise it is refused. The approval stores the exact
  keys: a later record with other keys is not trusted.
- **Hub role is fixed at pin time.** `member:<id>` stores `pubkey|sigkey|hub`. The hub flag and the
  record sequence number are signed inside the challenge-verified `hello` (and, for the device that
  was dialled, inside the signed `request`), so the role was proven by the device's own key when
  the owner confirmed the link. The `hub` field of a later record is display only and is never
  believed: a hub that republishes itself as a non-hub gains nothing, and a non-hub cannot become
  a hub. Hub admission (`join_grant`) needs a device pinned as a hub.
- **A hub receives sealed secrets only for providers the owner allowed here.** `allowHub` (local
  only; peer + providers; CLI `sync allow-hub <hub> <provider>...`) stores `hubgrant:<id>` on the
  sealing device. A hub's own record cannot grant access. For the AI key its signed opt-in is
  also required. By default a hub gets nothing. YouTube can be granted like any other connection. An empty list withdraws it.
- **A pinned identity is replaced only by the owner.** A known device id that arrives with other
  keys or another hub role (its key store was reset, or its database was copied) is never pinned by
  pairing, automatic joining or a hub admission. The status marks the request `identityChanged`,
  the pairing dialog explains it, and `accept` (on the device asked) or `confirm` (on the device
  asking) needs `replaceIdentity: true` (CLI `--replace-identity`) plus the usual code. Replacing
  revokes the old link's tokens, takes back what this device sealed for the old keys and drops the
  old approval, hub grants and delivery receipts; library data stays. A device that was reinstalled
  completely has a new id and simply joins as a new device.
- **Names.** An id always wins over a name, and a name two devices share is refused. When a
  confirmed pairing proves the same device again, the entry of its earlier pairing is forgotten.
- **Removal needs a certificate.** See section 2. The certificate text is
  `["remove", target, signer, time]` signed by the signer's Ed25519 key. A certificate by a hub, by
  an unknown device, with a bad signature or naming its own signer is ignored. Removing on a hub's
  own console works on that hub; to reach the other devices, remove from a non-hub device. A hub
  that is removed from the group is removed by a non-hub's certificate like any device.
- **Bounds.** At most 64 device and removal records are stored; unconfirmed devices are listed
  (16 at most) but nothing is remembered for them, so injected records cannot grow the metadata.
  The sequence high-water mark (`seq:<id>`) is only kept for pinned or approved devices and starts
  from the sequence proven in `hello`. Residual: a device whose newest record has not reached
  this one yet, and which proved no sequence at the link (sequence 0), can be shown an older signed
  record once; with hubs no longer able to widen a device's role this only affects a non-hub's
  own `connectionProviders`.
- **Clock warning is not an error.** A clock difference over 5 minutes shows as `clockWarning` on
  the peer; the link stays `active` and `lastSyncAt` keeps advancing.
- **Revocation retry.** The `link:<id>` and `admit:<id>` metadata stay until the revoke succeeded
  (revoking a token that no longer exists counts as done) and every exchange retries them.
- **Memory.** The plaintext buffers used to seal and open a secret are zeroized after use, the
  parsed secret is moved (not copied) into the connection item, which zeroizes it on drop.

## Paused links and who dials (spec)

A link made by the other device dialling in (this computer is the `responder`) only moves while this computer is
listening, that is while Settings, Devices and Sharing, "Visible on your network" is on. Before, such a link kept
state `active` with no error while nothing could reach it. `get_device_sync_status` now reports, per peer:

* `state: "paused"` when a responder link is waiting for this computer to become visible,
* `blockedReason` (plain words, also set to the last error of an active link), `blockedFix: "turnOnSharing"`,
* `lastAttemptAt` (the last time changes moved, shown as "last seen").

The device row reads "Paused · This computer isn't visible on your network. Waiting for Android phone (last seen
09:14)." with a "Turn on visibility" button. The listening flag is set by the sharing switch
(`burrata_service::device_sync::set_listening`); a headless server never sets it (always reachable).

Either side dialling (not built): the link role is pinned when the pairing is proven. For the desktop to dial a phone
that dialled it, the phone would have to mint a token for the desktop and publish a reachable address (it is usually
behind NAT or asleep, and its server is only on while the app runs). That needs a role-agnostic "reachability
record" per link (last good address, token, who may dial), a second token on the phone, and a tie-break when both
dial at once. Until then the desktop must be visible for a phone link to sync, and the row says so.

## Note conflicts keep both texts

When two devices changed the same note (or a bookmark's note) at once, the later edit still wins the record, but the other text is appended to it as "Note (from <device name>)" and the conflict is logged (`sync_conflicts`, the newest 200). Both devices do the same merge, so they end with identical text, and a text that is already contained is not appended or logged again. `get_device_sync_status` returns `conflictLog {total, items}` (newest 20); Devices and Sharing shows "N conflicts resolved" with the details. Nothing is deleted; the table is additive.

## Stopped and removed links (both sides agree)

- Stopping a link tells the other device. If it cannot be reached the notice is kept and sent at
  every later exchange until it arrives; a stopped device that is contacted answers "not active",
  so the caller marks the link stopped with the reason. No side shows a dead peer as active.
- Status per link: `stoppedBy` (`us`, `them`, `removed`), `stoppedReason` (words for the person),
  `canResume` (a stop that was not a removal) and `canLinkAgain`.
- `resume` restarts a stopped link on both ends (refused for a removed device). "Link again"
  clears an earlier removal on this device (`forgetRemoval`) and then needs a fresh pairing from
  Share on network with the code confirmed.


Playlist source grouping travels with Library sync as a separate record keyed by playlist ID. The record contains
a known source label such as Spotify, YouTube or Local. A device can group a copied playlist before it has any
browser receipt or mirror binding. Origin URLs, import receipts, file paths, account IDs and write permissions stay
on the device that owns them. Playlist renames and moves do not change the source group.
