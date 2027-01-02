# Burrata daemon

`burrata-daemon` is the headless Burrata: the same automation API as the desktop app (`/v1/tools`, `/v1/commands`, `/v1/call`, `/v1/events`, `/v1/events/ws`, plus the `/automation/*` aliases), served from the Tauri-free crates, with no window. It has its own library and data directory, `org.burrata.daemon` under your user data directory, and never touches the desktop app's data. Commands that drive the desktop window answer `UNSUPPORTED`.

## Install

The Linux x64 job in [Tagged prerelease on GitHub Actions](https://github.com/anaxonda/burrata/actions/workflows/release.yml) publishes a workflow artifact named `daemon-linux-x64-<commit>` for 30 days. Choose the successful run for your release tag or source commit and download that artifact. The archive is separate from the desktop installers and release-page downloads. Sign in to GitHub if required. If the artifact has expired, build from source.

Unzip the downloaded Actions artifact. In the directory with the tarball and its checksum file, run:

```sh
sha256sum -c burrata-daemon-linux-x64-*.tar.gz.sha256 &&
  tar -xzf burrata-daemon-linux-x64-*.tar.gz
```

Keep the extracted files together so the daemon can find its resources:

| Path | What for |
| --- | --- |
| `burrata-daemon`, `burrata-cli` | the daemon and the command line client |
| `web/` | the built web UI, served at `/` by default (a `dist` or `../share/burrata/web` directory also works; `--web-ui DIR` overrides) |
| `tools/` | the same yt-dlp, Node, ffmpeg, ffprobe and fpcalc the desktop app bundles, with their licenses |
| `youtube-support/bgutil/` | the BgUtils token provider (server build and yt-dlp plugin) YouTube needs, run with the bundled Node |

From the extracted directory, verify the two commands without starting a server:

```sh
./burrata-daemon --version
./burrata-cli help
```

You can run both by absolute path. If you install the extracted directory at `~/.local/opt/burrata-daemon`, add that directory to your shell's `PATH` to use the bare commands. Start in the foreground with `burrata-daemon --no-speakers`, or use the included Linux user service. For systemd, create the profile and music directories listed in the unit's `ReadWritePaths`. Adjust those paths for custom locations and set `ExecStart` to the installed daemon executable. Then run:

```sh
install -Dm644 ~/.local/opt/burrata-daemon/burrata-daemon.service ~/.config/systemd/user/burrata-daemon.service
systemctl --user daemon-reload
systemctl --user enable --now burrata-daemon
```

The managed YouTube tools look for `tools/` and `youtube-support/` next to the daemon. A bare executable falls back to tools such as `yt-dlp`, `node` and `ffmpeg` on `PATH` and may have limited YouTube support.

The project supplies no standalone macOS or Windows daemon package. From a checkout, build both executables with `cargo build --release --locked -p burrata-daemon -p burrata-cli`. The default target directory is `src-tauri/target/release/`, with `.exe` filenames on Windows. For the web UI, run `npm ci` and `npm run build` from the checkout, then start the daemon with `--web-ui /absolute/path/to/dist`.

A data directory with a library made before 0.1.69 is refused until it has been
started once with `--server-library`.

The token in `DATA_DIR/automation.json` is new at every start and the file is
removed on a clean stop: read it each time, or make a lasting token with
`burrata-daemon token create`.

## First setup on a headless server

```sh
burrata-cli --data-dir "${XDG_DATA_HOME:-$HOME/.local/share}/org.burrata.daemon" settings set musicDirectory=/srv/music/burrata
```

- **Music and download folder.** There is no folder picker on a server. `settings set musicDirectory=/absolute/folder` (tool `update_settings`) sets the folder downloads land in; it must be an absolute path to an existing folder the daemon can write (checked with a throwaway file) and is stored resolved. `playlistDirectories=["/srv/playlists"]` works the same way (existing folders, at most 32). Tool locations (`ytDlpPath` and friends) stay unchangeable through automation. The desktop app keeps its own picker and still refuses these keys over automation.
- **Speakers.** Audio plays on the machine's default output unless started with `--no-speakers` (or `"speakers": false` in `daemon.json`) or `--no-playback`. Either flag means the daemon builds no playback engine at all, so it never opens an audio device: `play_tracks`, `queue_tracks`, `resume_playback`, `seek_playback`, `speakers_take` and the other playback tools answer `UNSUPPORTED` with the reason, and `speakers_status` reports why. Browsers and apps play on their own devices from `/v1/stream`.
- **Connector credentials** (Lidarr, Jellyfin, slskd, Discogs, ...). Stored in the OS keyring when it works. A server whose keyring is missing or locked falls back automatically to `DATA_DIR/secrets/credentials.enc` (0600), encrypted with ChaCha20-Poly1305 under a random key in `credentials.enc.key` (0600, separate file). `--secrets-file PATH` (or `"secretsFile"` in `daemon.json`) forces a file store at that path, key in `PATH.key`. Secrets are never logged or printed; deleting the key file makes the stored credentials unreadable, and a damaged file is an error, never silently empty. The encryption keeps secrets out of backups and casual reads; anyone who can read both files as the daemon user can decrypt them.
- **Remote management from the server.** `burrata-daemon manage enable` (also `disable`, `status`) updates `onlyLocalChanges` and the legacy `remoteManage` key in `daemon.json`; `burrata-daemon --remote-manage` does it for one run. Remote management also turns the manage permission switch on at start (manage tools otherwise answer `PERMISSION_DENIED`, even to admin tokens); restart a running daemon to apply it.

## CLI on the same machine

```sh
profile="${XDG_DATA_HOME:-$HOME/.local/share}/org.burrata.daemon"
burrata-cli --data-dir "$profile" --read-only status
burrata-cli --data-dir "$profile" --read-only library "query"
burrata-cli --data-dir "$profile" tui
```

These paths use Linux defaults. `BURRATA_DATA_DIR` works in place of `--data-dir`. See the [CLI guide](cli.md#interactive-terminal) to start a private, temporary daemon process from the terminal.

## Network access

The server [checks GitHub for new Burrata releases](connections.md#burrata-updates). `status` reports `burrataUpdate.enabled` and `burrataUpdate.version` (null without a notice). The manage tool `burrata_update` accepts actions `enable`, `disable`, `check` and `hide` (with the displayed `version`).

From an already connected owner browser with management access, open **Settings → Connections → Devices & Sharing → Local network** and confirm **Turn on**. A supervised server restarts to apply the change. Keep the current connection enabled until the new one works. The plain HTTP guest page is a separate option.

For initial setup on a loopback-only server, set `DATA_DIR/daemon.json` (or pass `--listen` with `--allow-network`):

```json
{ "listen": "0.0.0.0:8787", "onlyLocalChanges": true, "tlsSans": ["nas.lan"] }
```

- **HTTPS only.** A self-signed certificate is created on first run in `DATA_DIR/tls/` and reused. A loopback HTTP listener keeps serving the local discovery files and the local CLI.
- **Device tokens only.** The loopback discovery tokens are refused on the network listener. Mint one token per device, on the machine running the daemon:

  ```sh
  burrata-daemon token create --access playback --name "kitchen tablet"  # shown once
  burrata-daemon token create --access library --name tv --out ~/tv.token  # written 0600
  burrata-daemon token list                                              # name, what it may do, created, last used
  burrata-daemon token revoke tv                                         # by id or name; immediate
  ```

  Works with the daemon running (it goes through the daemon) or stopped. Tokens are stored hashed (`device-tokens.json`).
- **Tiers.** `read`: read tools. `control`: plus playback and playlists. `manage`: plus manage tools, when remote management is enabled. `admin`: like manage, plus two-step deletions (mint it on the device).
- **Remote manage** is enabled for owners by default. Set `onlyLocalChanges: true` to lock changes to the server. The legacy `remoteManage: false` alone does not lock it. With the lock active,, manage-scope tools answer `REMOTE_FORBIDDEN` for every token and deletions are refused.
- **Deletions** (removals such as `remove_radio_station`, `remove_playlist_entries`, `clear_*`, `cancel_download`): admin token plus remote management, in two steps. Call with `"dryRun": true`; the answer carries a `confirmationToken` (bound to the tool, arguments and token; valid 2 minutes; single use). Repeat the call without `dryRun` and with `"confirmationToken": "..."`. Both are fields of the call envelope, siblings of `name` and `arguments` (`{"name":"cancel_download","arguments":{"jobId":"J"},"dryRun":true}`); `arguments.dryRun` is a different, tool-level option and does not start the two-step flow. From the CLI: `burrata-cli call cancel_download --arg jobId=J --dry-run`, then `burrata-cli call cancel_download --arg jobId=J --confirmation-token TOKEN`.
- **Never remote:** factory reset, wipe library, delete all downloads, account removal. They answer `REMOTE_FORBIDDEN` for any token.
- **Privacy.** Event streams and state sent to network clients have local paths and signed or private URLs removed; remote clients cannot request `localPath` or provenance fields.
- **Audit.** Every remote call is recorded with the token's name (`get_automation_audit` returns them under `remote`; changes and refusals are also appended to `DATA_DIR/remote-audit.log`).

### Pairing: pin the fingerprint

At startup the daemon prints the certificate's SHA-256 fingerprint; show it any time with:

```sh
burrata-daemon fingerprint        # SHA256:AB:CD:...
```

Compare it on the client before trusting the daemon, and pin it. A client that does not match must refuse to connect. The certificate is never regenerated unless you delete `DATA_DIR/tls/`; then every client must be paired again.

### Pairing codes and party guest links (Share on network)

- **One QR, one number.** Settings, Share on network, Pair shows a single QR and an 8-digit numeric code. The QR is a browser link `https://host:port/#pair=12345678&fp=SHA256:...`: a browser opens the web UI and pairs at once; the Burrata Android/desktop app recognises the same link and pins `fp`. Typing the number on another device pairs as soon as the eighth digit is entered.
- **Why 8 digits is enough.** About 26.6 bits, but a code is single use, lives 5 minutes, and wrong guesses are limited per peer (8 a minute, then a minute of lockout) and across the whole budget (64 a minute, then a minute of lockout). There are three separate budgets: owner pairing of apps (`/v1/pair/device`), browser joins over HTTPS (`/v1/web/pair`) and the plain-HTTP party listener, so a flood of wrong party codes on the plain listener never locks owner pairing over HTTPS. A locked request gets `429 PAIRING_LOCKED` with `Retry-After` (seconds); the lock never consumes the code. An attacker gets a few hundred guesses per code at most, roughly a 1 in 300 000 chance, and every failure is visible as a lockout. Guest and party codes keep the lettered alphabet (about 39.6 bits) and are not typed.
- **Checking the certificate in a browser.** The QR's `fp` is the fingerprint of the certificate the link's own address serves: the browser-trusted chain's leaf when the link uses a browser-trusted name (Tailscale, a domain), else the pinned self-signed certificate. A Burrata app pins it. A browser cannot: when the address has no browser-trusted certificate (the self-signed one, or the built-in CA before it is trusted), the browser warns, and pairing safely relies on you comparing the fingerprint. The Pair view shows its first bytes next to the code ("Certificate AB:CD:EF:..."); continue past the warning only when the browser's certificate details show the same fingerprint. Clicking through on an untrusted network lets a man in the middle read the code and pair as the owner.
- **Ports.** HTTPS starts on 8787; when busy the next free port is used and remembered. Settings, Share on network, Advanced lists 8787, 8443, 9443, 8080 and Custom; a chosen port is never moved.
- **Plain-HTTP party listener.** A separate listener (first tried 8788, auto-chosen and remembered) serves only the web UI files and the party guest API: join with a party code, search (library search only when the host shares the library), queue view/add with the host's limits, vote, now playing, and streaming/artwork for guests. It accepts only private, link-local and unique-local peers (never loopback, which a local reverse proxy or tunnel would use to forward the internet to it, public addresses or the Tailscale range; loopback is allowed only by the test-only `lan_only = false` setting), refuses any request carrying `Forwarded`, `X-Forwarded-*`, `X-Real-IP` or `Via` headers, caps open connections (128 overall, 16 per peer) and the time to send request headers (10 s), uses its own session cookie (`burrata_party`, not the HTTPS listener's `burrata_session`, so neither listener accepts the other's cookie), allows party guests an explicit allow-list of tools (the party tools, playback state and online catalog search; library reads only while the host shares the library) and streams or signs links only for tracks in the party queue (any track while the host shares the library), requires the `Host` header to be the interface address the connection arrived on (a name or a different port is `421`), refuses bearer tokens and any non-party session, and refuses every owner, paired-device, pairing, invitation, certificate and management endpoint with `403 PLAIN_HTTP_SCOPE`. Owner pairing codes are not redeemable there and are not consumed by the attempt. The host sees "Guest links use plain HTTP on your local network" with a switch to turn it off; party links then use HTTPS. When a browser-trusted certificate exists (for example a Tailscale name), party links use HTTPS automatically. With no local network address (or only loopback) there is no plain link and no plain port is opened; the host is told why. A plain listener that cannot bind (every nearby port busy) leaves HTTPS sharing up, and the reason shows in `get_network_share` (`plainHttp.error`) and in the sharing settings.
- **Save window: a second plain port for iPhone home-screen apps.** An iOS home-screen app cannot save a file over plain HTTP, but an address on another port opens in a window of iOS with an X that leads back, and a download works in there. So beside the plain-HTTP guest listener (not beside the older party-only one) runs a second one on the next free port after it (8789 beside 8788, up to 50 further, never the HTTPS port). It starts and stops with the guest listener and is chosen anew each time, so it stays the same as long as the guest port does and that port is free. **A firewall that lets only the guest port through must let this port through too**; otherwise the window on the phone stays empty. If no port is free the server logs it, and the page tells iPhone users to open Burrata in Safari.
  - It serves one static page with its script and style, `GET /v1/save-window/<ticket>` and signed `GET /v1/stream/<id>/download` links (also of zip files); everything else is `404`. It knows no cookie, session or token and removes them from requests. The LAN-only rule, connection caps, `Host` check, refusal of proxied requests, and the permission, revocation and rate checks of download links are those of the guest listener.
  - `GET /v1/web/session` on the guest listener gives the port as `saveWindowPort` (null: none; never for party guests).
  - The page makes up a ticket (32 lowercase hex digits), opens `http://<same host>:<port>/#ticket=…&kind=song|zip&name=…` in the tap, and tells the guest listener what it is for: `POST /v1/save-window` with `{"ticket","trackId","format"}` or `{"ticket","zip":{…as for /v1/zip}}`, or the ticket alone when the songs could not be loaded. An online song of a guest counts as one `/v1/stream/sign` (`429 RATE_LIMITED`). It takes the session, header and origin rule of `/v1/stream/sign`. A ticket cannot be named twice (`409 TICKET_TAKEN`).
  - The window asks for its ticket: `{"state":"waiting"}` (also for unknown, used and expired tickets), `running` with `done` and `total` for a zip file, `ready` with `downloadUrl`, or `failed` with `error`. `ready` and `failed` are told once. A ticket lasts 2 minutes, one for a zip file as long as the window asks; at most 4 per device. It ends when the device is removed or its permissions change.

Raw HTTPS example:

```sh
curl --cacert cert.pem -H "Authorization: Bearer $(cat tv.token)" https://nas.lan:8787/v1/tools
```

(`cert.pem` is `DATA_DIR/tls/cert.pem` copied to the client after you verified its fingerprint.)

## Soulseek batch folders

In Connections → Soulseek / slskd → Advanced download settings, an owner can set a relative download subfolder. The same setting is available through the connection tools with the usual manage permission.

```sh
burrata-cli call save_connections --json '{"settings":{"slskd":{"downloadSubfolder":"burrata/albums"}}}'
burrata-cli call get_connections
```

This sends `burrata/albums/<batch-id>` as the destination for each batch. Keep `downloadsPath` pointed at the local mount of slskd’s completed downloads root. Use an empty subfolder for the original `<batch-id>` layout. Absolute paths and parent components are rejected. Finish active transfers before changing this setting so retries can find their files. The setting leaves slskd’s incomplete directory unchanged.

## Streaming formats

When resolution fails, the full local caller and authenticated owners with control access receive `error.diagnostics` alongside `SOURCE_UNAVAILABLE`. It includes a classified `reason`, the matching or last attempted `provider` (null if no attempt was recorded), and bounded `attempts`. Guest, read-only and signed-link requests receive the generic error. A lookup that ran out of time is not a missing song: it answers `503 LOOKUP_TIMEOUT` (also in the `X-Burrata-Error` header, and as `probeError.code` of `/v1/stream/sign`). The lookup of an exact YouTube song goes on for up to 75 seconds then, and asking again joins it.

`GET /v1/stream/<trackId>` serves browser-playable sources (MP3, FLAC, Opus, AAC/MP4) as they are, with byte ranges (`Accept-Ranges: bytes`); a source that answers with an HTML, XML or JSON page instead of audio gives `502 SOURCE_FAILED`; `start=` is ignored there (`X-Burrata-Start: 0`) and clients seek with `Range`. Other sources are transcoded live to Opus in WebM, or with `format=aac` to fragmented MP4 (for Safari): a transcode has no byte ranges (`Accept-Ranges: none`) and honours `start=<seconds>`. `format=aac` on a source that already is AAC (and `format=opus` on Opus) passes the file through unchanged rather than re-encoding it, so it answers like any pass-through source. `download=1&tags=1` writes a tagged temp file first and serves it with ranges. `GET /v1/stream/<trackId>/download` sends a file to keep. The same address with `prepare=1` makes that file ready (looked up, converted or tagged) and answers `{"ok":true}` when the address can be followed without a wait, or the error the address would give. A long preparation answers 200 early and starts with spaces, so read `ok` from the JSON; closing the request stops the work. With `format=safari` a song whose source also offers AAC is sent in that version instead of being converted.

**Several songs as one zip file** (the web page's "Download as zip"). `POST /v1/zip` with `{"name":"…","kind":"album|playlist|tracks","format":"safari","tracks":[{"id":"…","title":"…","artist":"…"}]}` starts a job for the asking device and answers `202 {"id",…}`. It takes the same session, `X-Burrata-Request: 1` header and origin rule as `/v1/stream/sign`. `GET /v1/zip/<id>` answers `{"state":"running|ready|failed","done","total","failed"}`, with `downloadUrl` and `size` when ready or `error` when failed; `DELETE /v1/zip/<id>` ends it. The link is a signed download link (`/v1/stream/zip:<id>/download`, with byte ranges) and works for the same device only.

- Every song goes through the single download, one after the other: the same permission checks at that moment, format, tags, rate limit and audit entry. Songs are stored uncompressed as `01 Title.m4a` (album) or `01 Artist - Title.m4a`, numbered in the order asked for. Songs that fail are listed with the reason in `Songs not included.txt`, under the titles the page sent; an unshared song and one that does not exist get the same words. When every song fails there is no file (`ALL_FAILED`).
- Limits: 200 songs (`TOO_MANY_SONGS`) and 4 GB (`TOO_LARGE`) per file, 8 GB for all files together, of which guests' at most half, and 2 GB always left free on the disk (`NO_ROOM`; where the system does not tell the free space, 1 GB for all files together instead), one job per device (a newer one replaces it), 3 at once of which 2 guests' (`BUSY`), 2 hours (`TOO_SLOW`), and 5 minutes without a question about it (`STOPPED`).
- A job has one converter shared by all zip files, apart from the players'. Its songs count against a request window of its own, and it uses at most half of the online songs a guest may start per minute.
- Files live in `DATA_DIR/stream-tmp`. They are deleted on cancel and failure, 5 minutes after they were last fetched (asking about a finished file does not keep it), at the latest 1 hour after they were made (a transfer that is running then may finish), as soon as the device is revoked or its permissions change, when the server stops or the desktop app's sharing is switched off, and at its next start. Party guests cannot make zip files.

The web client in Safari asks for `format=safari`, or `format=safari-opus` when the browser reports that it plays Opus. MP3, FLAC and AAC/MP4 (and for `safari-opus` also Opus) pass through with ranges. Anything else is converted once to a complete AAC file and served with byte ranges (`206`, `Content-Range` with the total): parallel requests share the conversion, the first response waits for it, and finished files live in the size-capped `stream-tmp` cache. Radio stays a live pipe. A download with `format=safari` keeps MP3/FLAC/AAC sources and converts others to M4A. At most two ffmpeg conversions run: a `safari` conversion or a download waits up to 20 s for a slot, a live pipe answers `503`.

### Party control and speaker sessions

The install restores an unexpired party paused after a planned or unexpected
restart. The existing link, roles, queue, votes and blocks survive. Recovery
requires the private party-v1.bin checkpoint, its party-v1.key, the matching
device records and native queue. End removes the checkpoint. Invalid or
expired state restores no party. There is no server transfer operation.

Use `party_control` with `{"action":"state"}` to read your roles, playback,
`partyId` and `revision`. Include both values with every change. Refresh after
a conflict. The actor comes from the calling session. A guest host receives
the invitation and member list, never an owner token.

- `give` names a member in `target`. `request` asks to take over. `approve`
  names the pending requester, `refuse` clears the request, and the owner
  can `reclaim` to restore host-only takeover for this party.
  Missing host contact for 60 seconds triggers the departure
  policy when the party is next checked. The local server remains present.
- `settings` takes a party-only settings patch. `block` and `remove` take a
  member ID. `end` ends without saving a playlist. `drop` takes an entry ID.
  `pause` takes `paused` and the current entry ID. A listening starter uses
  `add` with `trackId` and optional `playNext`.
- Only the owner may `move` to `target: "server"` with the current `entryId`.
  The old browser pauses and sends `released` with the entry and position.
  A request expires after 20 seconds. A failed start leaves the old speaker
  assigned. Only that session may send `report` or `ended` for the occurrence.
  Moving to a browser is disabled.
- Vote mode uses `singleGuestSkip` (default true). With only one guest
  connected, one vote skips when enabled. With more guests the usual
  threshold applies. Queue rows include the caller-specific `own` flag.
- The owner can persist `hostControl` and `speakerControl` (host or everyone),
  `takeover` (ask or immediate), and `hostLeaves` (longest, anyone or end).
  The first value in each list is the default for existing settings.

The server keeps a guest-started queue separate until the owner explicitly
returns it to native output. Another native queue prevents the move.

## Guest and party permissions

Run `burrata server guests` to read `get_guest_access`. Use `burrata server guests JSON` for
`set_guest_access`. Copy the current policy into `permissions` and edit the complete object, since
this replaces it. To change one guest, include `guestId` and use that guest’s permissions instead.

* `connectedServices` defaults to true. Matching can send searches and song details to Discogs and Last.fm.
  Missing `spotify` defaults to `matching`. Explicit `off` stays off. Private playlist reads require separate grants.
* `radioStations` takes `{"mode":"selected","stations":["main"]}` or mode `none` or `all`.
  Choose IDs from the owner’s `list_radio_stations`. Guests use the returned shared IDs for streaming,
  `get_station_details` and `resolve_radio_station_artwork`. Only unchanged built-ins and verified
  Radio Browser streams with a single path component or less qualify. The server remembers the last 200
  directory results from non-guest searches and saves matching station IDs and addresses as fingerprints.
  To verify an older station, find the same stream in a directory search and save it again. Custom, private
  and signed links are excluded. Shared streams cannot redirect.
  Up to three guests can listen. The station supplies song tags. Guest requests never start recognition.
* `removeSongs` defaults to false and also requires visibility and edit access.
  Use `burrata call remove_playlist_entries --json '{"playlistId":"example","entries":[{"trackId":"song","ordinal":0}]}'`.
  The host or the authorized guest who removed the entries can pass `{"playlistId":"example","undoGuestRemoval":true}`
  to the same tool while the order is unchanged. Only the last guest removal survives in memory until restart.
  For a selection larger than 500 entries, guests pass the previous response’s `undoToken` with each
  following batch so Undo restores the whole selection. Pass the last token with Undo to reject a stale request.
* Set `guestConversions` only in the defaults, from 1 to `conversionMax` (processor count bounded to 2–32).
  The default is two concurrent guest songs. Each guest gets one. Owner web players retain two separate
  slots. Raising the guest limit increases processor load.

Run `burrata server party` for `get_party`. For example, `burrata server party '{"beats":false}'`
updates the running party and future defaults via `set_party_settings`. Include `"defaultsOnly":true`
to edit only future parties, or pass the current `partyId` to edit only that party. The host’s
`get_party` response includes `defaults` separately from `settings`. Beats initially follow guest defaults. Party guests
use the same signed beat key and bounded `get_stream_beats` lease as listening guests.
