# Next release: macOS install, bundled Soulseek, user accounts

Status: discussed with the owner on 2026-12-18. **Deferred to the release after the public release.** Nothing here is a gate for the current release. Decisions already made are marked as such; everything else is a proposal or an open question.

## 1. macOS install without warnings

**Today.** The macOS build is neither signed nor notarized (`release.yml` has no signing or notarization step). Gatekeeper reports that the app cannot be checked or is damaged. Current macOS no longer offers right-click → Open; users must use System Settings → Privacy & Security → "Open Anyway", or the Terminal.

**Proposal.**
- Apple Developer Program account (99 USD per year, registered to a person or organization; owner's decision).
- A "Developer ID Application" certificate. CI signs the app and DMG, submits to Apple notarization, and staples the ticket to the DMG. Tauri supports this directly; secrets in GitHub (certificate, password, Apple ID or App Store Connect API key).
- Result: download, open, drag to Applications, with at most the normal "downloaded from the internet" prompt. Verify with a test install on a real Mac.
- Without an account, the only option is a clearer first-start guide ("Open Anyway" with screenshots). Homebrew does not avoid the warning for unsigned apps.
- Windows has the same question (SmartScreen). A code-signing certificate helps but is costlier and reputation builds gradually. Optional.

Effort: small to medium, plus the owner's account.

## 2. Soulseek (slskd) for non-technical users

**Today.** Burrata talks to an existing slskd through its API. The "managed" slskd is the repository's Docker Compose setup (`deploy/slskd`, `managed_slskd_settings.rs` edits its YAML). Fine for the owner and Junco, too much for non-technical users.

**Options.**

| Option | How | Pro | Con |
|---|---|---|---|
| A. Download on demand (recommended) | Settings → Soulseek → "Set up": Burrata downloads the official slskd release for the platform, verifies the checksum, runs it as a managed background process, generates the API key, asks only for the Soulseek username and password | Small app; same update path; same flow on desktop and server | Needs a download on first setup |
| B. Bundle in the installer | slskd shipped inside the installer | Works offline at once | About 60 to 100 MB more per platform; AGPL obligations |
| C. Own Soulseek client in Rust | Implement the protocol | No extra program | Very large effort and maintenance |

**Points to settle.**
- License: slskd is AGPL-3.0. Fetching the official release separately is the cleanest route; bundling requires providing source and license text.
- Platforms: desktop (Linux, Windows, macOS) and servers. Not Android (slskd is a .NET server); phones download through the user's server, which already works.
- Soulseek network expects sharing: a sensible default shared folder and a clear note in the setup; the user is responsible for what they download and share.
- Resources: slskd needs roughly 100 to 200 MB RAM; run it only while Soulseek is in use or downloads are pending.

Effort for A: medium (download and checksum, process lifecycle, config, setup UI, update path, tests on three systems).

## 3. User accounts

### Decided (owner, 2026-12-13)

- **This release:** nearby (LAN and hotspot) with guests, party and the owner's own devices, without accounts; the owner remotely over Tailscale.
- **Next release:** accounts for other people. Required for access from outside (Tailscale or internet), over HTTPS with a real certificate. Public exposure via Tailscale Funnel or the owner's own domain, owner's choice. Optional nearby.
- **Admin = owner:** creates and deletes accounts (no self-signup), resets passwords, sets each account's permissions and storage limit, sees their devices. The admin account is created automatically when remote access is first enabled.
- **Owner devices:** paired devices keep working without login; login only on new devices.
- **Permissions:** no levels, categories only, the same model as guests and devices: library (none / selected / all, plus Jellyfin, Subsonic, playlists), search online, playback, edit playlists, downloads, storage.
- **Owner sign-ins can be shared** as an optional permission, off by default, in steps: Spotify (a) metadata for their searches, (b) plus Spotify searches, (c) plus the owner's playlists; YouTube similarly. The credential never leaves the server.
- **Accounts can share playlists** with each other and co-edit, if permitted.
- **No separate admin UI:** everything in the same Devices and Sharing section.
- **Sync:** today one sync group belongs to the owner. Later it maps to the owner account; each account gets its own group.
- **Saved idea:** "listen together" (synced playback including remote users) builds on accounts.

### Groundwork in the current release

Architecture item B4: one central permission table (categories to tools and routes) from which token tiers, web roles and tool scopes are derived. Accounts then add a "who" to it instead of a fourth model.

### Open questions for the owner

1. Login method: password only, or also passkeys, or login via Tailscale identity?
2. Two-factor authentication for the admin?
3. Data per account: separate libraries, history and likes, or a shared library with separate history and likes? (Most important architecture question.)
4. Downloads by accounts: into the shared library on the server, a separate folder, or both (with a storage limit)?
5. Each account's own service sign-ins (their own Spotify), in addition to sharing the owner's?
6. Account deletion: what happens to their playlists and shared items?
