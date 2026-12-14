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
