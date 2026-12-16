# Release integration, December 14

These decisions supersede conflicting defaults in earlier plans. Keep release
changes local through review. Batch the approved integration for CI.

* A single Liked Songs identity must preserve both populated device playlists,
  respect later removals and converge on repeated exchanges. Keep original
  records recoverable. Share organization independently of display layout.
  Exchange saved provider sign-ins only with permitted trusted owned devices.
* Guest links identify the host. Keep admission, expiry and permissions
  independent of QR display. Guests receive capabilities only. Never forward
  credentials. Preserve explicit device revocation.
* Allow direct placement into the configured main library without requiring
  Lidarr. Preserve existing connector setups. Verify matching and metadata,
  never overwrite, journal placement, verify bytes and commit before retirement.
  Retain undo. Separate transfer, import and Jellyfin confirmation. Test
  disconnects, retries and mixed playlists. No live file moves without review.
* Exclude internal staging from recursive discovery. Preserve existing media.
  Search and filters stay visible as artwork and titles scroll away.
* Validate the merged desktop, server, mobile and web builds before publishing.
  Confirm favorites on desktop before any Android reinstall. Complete button standardization before release. Record live evidence privately.

## Qualification order

1. After explicit push approval, dispatch one full-matrix CI workflow on the
   integration branch with Android enabled. Verify the run SHA before use.
   A skip-CI marker on the integration tip suppresses the duplicate push run.
   Keep the desktop installer workflow untagged for qualification.
2. On an isolated profile exercise folder listing, adding a folder, staging
   exclusion and list scrolling. Check the filter popover, narrow screens,
   keyboard navigation and a selection with actions visible.
3. Keep the old phone profile until the exact source favorites are in the
   desktop active list. Prefer a compatible in-place upgrade for the first
   exchange. Verify the recording identities, visible hearts and subsequent
   unlike and relike, plus nested folders, section assignment and root order.
   Verify Spotify, YouTube and Jellyfin sign-ins arrive on the trusted Android
   device when each provider is allowed. Confirm a provider-specific account
   operation succeeds, preserve any independent existing sign-in, and cover
   denied delivery on an isolated profile using test credentials.
4. Configure the server music directory and directLibraryFolder to the same
   existing main library. Use jellyfinLibraryFolder only for a different
   mount namespace. Test a track, album and mixed playlist with the client
   disconnected. Check tags, artwork, one copy, restart recovery, occupied
   destinations and Jellyfin playback. Keep historical staged jobs separate.
5. Reuse a printed guest link across sharing periods. Verify closed access,
   code entry, a late join, individual overrides, selected playlists,
   expiry and revocation. Check party and paired devices remain independent.
6. Record remaining Android parity, extension, web, typed contract and
   installer results before considering publication. Do not tag this branch.

## Additional sharing acceptance

* From Junco's owner web client over Tailscale, start guest access on Junco's
  local network. Verify a LAN guest can join without Tailscale and that the
  owner can still manage Junco over Tailscale. Keep network controls under
  the host's folded Advanced settings. Ordinary LAN guests use a separately
  enabled guest-only HTTP link at the host's LAN IP. They do not need a LAN
  hostname or certificate. Traffic is unencrypted; enable it only on a
  trusted LAN. Do not enable owner access on that listener or change the
  scope of existing LAN Party-only configurations.
* Allow guest access to configured library connections such as Jellyfin and
  Subsonic independently of playlist visibility. Verify no playlists, selected
  playlists, and all playlists both with and without a shared library source.
  Allow playback of tracks in shared playlists, and keep unrelated tracks,
  private account details, and credentials outside the grant. Verify the same
  rules for library views, search, artwork, and playback.

## Multilingual identity and playback (required)

Verify automatic artist linking from both the native-script and alternate-name
provider pages. Use verified catalog aliases and independent artist evidence
across writing systems, including Greek, Cyrillic, Japanese, Arabic, Hangul,
and Devanagari. Preserve the original names and scripts in the UI.

For playback, qualify alternate titles on a fresh profile without preloading
lyrics. Bind each alias to the exact recording and applicable edition. Test
that a similar spelling, ambiguous alias, or different performance cannot
select audio on its own.

## Mandatory resource efficiency gate (open)

Block publication until the candidate passes matched tests on Junco, desktop,
Android and web. Record exact build, library size, device, foreground state,
elapsed time and completed work. Compare with the prior build on the same
hardware and data. Include the 97-entry, 12-exchange fixture and a realistic
large library. Keep measurements private and free of account data.

* Sample CPU time, peak and settled memory, disk and network traffic, and
  wakeups where available. Include Android background and screen-off behavior.
  Measure cold start, ten minutes of settled idle, unchanged sync, catch-up,
  peer outage and reconnect, playback, and background download/import where supported.
* Profile sustained loads on the exact executable. Check shared code on each
  affected surface. Remove redundant scans, retries and hydration. Require
  bounded queues, memory stabilizing across repeated cycles, and CPU returning
  to baseline between jobs. An unexplained saturated worker, ongoing memory
  growth, or stalled exchange blocks release.
* Compare cost per completed operation and latency. Investigate regressions
  and confirm favorites, organization, playback, permissions and import still
  pass. A restart, dropped work or a single quiet sample cannot qualify a build.

### Android sync and battery policy

Use the same handset, exact builds, profile, paired peer and verified network
for matched screen-off samples. Record Android's per-app battery mode, standby
bucket, Doze state, and whether the device is charging. Compare CPU time,
network traffic, and wakeups with sync on and off. Include idle, pending edits
and reconnect. Treat short samples as process measurements, not battery-life
estimates.

Test with Android's default battery policy and with per-app background activity
restricted. Queue changes while the phone is idle or restricted, verify that
work is deferred without repeated costly retries, and confirm it converges once
Android allows network access or the user opens Burrata. Test any opt-in battery
exemption separately. Restore the handset's initial policy after the test.

## Button standardization (required)

Use the shared button styles for primary, secondary, destructive and icon
actions across desktop, web and Android. Verify light and dark themes, focus,
disabled and pressed states, accessible names, touch targets and narrow layouts.
Include player, sidebar, filters, settings, dialogs and list actions. Check that
sticky controls begin below banners and remain reachable as content scrolls.
