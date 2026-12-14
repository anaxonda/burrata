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
  Confirm favorites on desktop before any Android reinstall. Keep the button
  migration paused. Record live evidence privately.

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
   Verify fresh sign-in delivery only for permitted providers.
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
