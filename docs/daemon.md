# Burrata daemon

`burrata-daemon` is the headless Burrata: the same automation API as the desktop app (`/v1/tools`, `/v1/commands`, `/v1/call`, `/v1/events`, `/v1/events/ws`, plus the `/automation/*` aliases), served from the Tauri-free crates, with no window. It has its own library and data directory, `org.burrata.daemon` under your user data directory, and never touches the desktop app's data. Commands that drive the desktop window answer `UNSUPPORTED`.

## Install

Linux x64 release builds attach `burrata-daemon` and `burrata-cli` in `burrata-daemon-linux-x64-<version>.tar.gz` (workflow artifact `daemon-linux-x64-<commit>`). Other platforms build from source: `cargo build --release -p burrata-daemon -p burrata-cli`.

```sh
install -Dm755 burrata-daemon ~/.local/bin/burrata-daemon
install -Dm755 burrata-cli ~/.local/bin/burrata-cli
install -Dm644 packaging/burrata-daemon.service ~/.config/systemd/user/burrata-daemon.service
systemctl --user daemon-reload
systemctl --user enable --now burrata-daemon
loginctl enable-linger "$USER"   # optional: run while logged out
```

## Run

```sh
burrata-daemon [--data-dir DIR] [--listen ADDR] [--allow-network] [--tls-san NAME] [--no-playback]
```

By default it listens on an ephemeral loopback port and writes `automation.json` (full token) and `automation-read.json` (read-only token) into the data directory, owner-only. SIGTERM or SIGINT stop it gracefully. One daemon per data directory (`daemon.lock`). Audio plays on the daemon machine's default output; `--no-playback` skips the engine.

## CLI on the same machine

```sh
burrata-cli --data-dir ~/.local/share/org.burrata.daemon status
burrata-cli --data-dir ~/.local/share/org.burrata.daemon library "query"
burrata-cli --data-dir ~/.local/share/org.burrata.daemon --read-only tools
```

`BURRATA_DATA_DIR` works in place of `--data-dir`.

## Network access

Off by default. To serve other devices, set `DATA_DIR/daemon.json` (or pass `--listen` with `--allow-network`):

```json
{ "listen": "0.0.0.0:8787", "remoteManage": false, "tlsSans": ["nas.lan"] }
```

- **HTTPS only.** A self-signed certificate is created on first run in `DATA_DIR/tls/` and reused. A loopback HTTP listener keeps serving the local discovery files and the local CLI.
- **Device tokens only.** The loopback discovery tokens are refused on the network listener. Mint one token per device, on the machine running the daemon:

  ```sh
  burrata-daemon token create --tier control --name "kitchen tablet"     # shown once
  burrata-daemon token create --tier read --name tv --out ~/tv.token     # written 0600
  burrata-daemon token list                                              # name, tier, created, last used
  burrata-daemon token revoke tv                                         # by id or name; immediate
  ```

  Works with the daemon running (it goes through the daemon) or stopped. Tokens are stored hashed (`device-tokens.json`).
- **Tiers.** `read`: read tools. `control`: plus playback and playlists. `manage`: plus manage tools, only when `remoteManage` is true. `admin`: like manage, plus two-step deletions (mint it on the device).
- **Remote manage** (`remoteManage`, default false): without it, manage-scope tools answer `REMOTE_FORBIDDEN` for every token and deletions are refused.
- **Deletions** (removals such as `remove_radio_station`, `remove_playlist_entries`, `clear_*`, `cancel_download`): admin token plus `remoteManage`, in two steps. Call with `"dryRun": true`; the answer carries a `confirmationToken` (bound to the tool, arguments and token; valid 2 minutes; single use). Repeat the call without `dryRun` and with `"confirmationToken": "..."`.
- **Never remote:** factory reset, wipe library, delete all downloads, account removal. They answer `REMOTE_FORBIDDEN` for any token.
- **Privacy.** Event streams and state sent to network clients have local paths and signed or private URLs removed; remote clients cannot request `localPath` or provenance fields.
- **Audit.** Every remote call is recorded with the token's name (`get_automation_audit` returns them under `remote`; changes and refusals are also appended to `DATA_DIR/remote-audit.log`).

### Pairing: pin the fingerprint

At startup the daemon prints the certificate's SHA-256 fingerprint; show it any time with:

```sh
burrata-daemon fingerprint        # SHA256:AB:CD:...
```

Compare it on the client before trusting the daemon, and pin it. A client that does not match must refuse to connect. The certificate is never regenerated unless you delete `DATA_DIR/tls/`; then every client must be paired again.

Raw HTTPS example:

```sh
curl --cacert cert.pem -H "Authorization: Bearer $(cat tv.token)" https://nas.lan:8787/v1/tools
```

(`cert.pem` is `DATA_DIR/tls/cert.pem` copied to the client after you verified its fingerprint.)
