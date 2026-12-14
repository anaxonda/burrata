# Devices and Sharing (Settings)

One section replaces "Share on network", "Sync with another device" and "Connect to another Burrata". It is one Svelte
component (`src/DevicesAndSharing.svelte`), the same on desktop, web (owner) and the Android app. It calls shared tools
only; there are no platform copies.

Layout, top to bottom:

1. **This computer · Visible on your network** with the share switch (`get_network_share`, `set_network_share`). The first
   time, a short alert explains what sharing exposes.
2. **Your devices**: syncing devices form one "Syncing together" group (hub marked, last sync, paused reason); the rest are "Paired only". Every paired device (`get_network_share` clients, never guests) and every device-sync link
   (`get_device_sync_status` peers), merged by name into one row each. Status reads "Syncing · Can control this",
   "Paired", "Offline", or, for a link with no pairing record on this computer, "Remote · Syncing" / "Remote · Offline".
   The row menu holds:
   - *Sync library and connections* (`set_device_sync_access`, or `stop_device_sync` for a link-only device),
   - *Allow it to control playback here* (`update_paired_device` with `control`; only read-only and control devices),
   - *Rename* (`update_paired_device` with `name`),
   - *Remove* (asks first; `revoke_paired_device`, plus `start_device_sync` `removeDevice` for a link).
   Incoming and outgoing sync requests, group approvals and the hub suggestion appear above or below the list.
3. **+ Add a device**: turns sharing on first, then shows the QR and the number together (`create_share_invite`) and a field
   for a number typed from another device (`start_device_sync` `pairPeer` with `code`). When a new device appears, one short
   question follows (sync library and connections, allow control; control on and sync off by default: sync is always opt-in) and applies the answers.
4. **Party**: Start a party (turns sharing on first) / Guest QR and link / Show party screen (QR and now playing, for a TV) / End party.
5. **Advanced** (collapsed): port, plain-HTTP guest links, address, fingerprint, status, guest limits and share library
   (party), connection results, sync trash, and adding by address.

## `update_paired_device`

Manage scope, dry-run capable, shared by the desktop, web and Android through the embedded server. `deviceId` plus `name`
(1 to 64 characters, unique, never a reserved guest name) and/or `control` (true: control tier, false: read-only, which also
ends its sync access). Guests, downloads-only, manage and admin devices keep their tier. A device cannot change its own
control. The name is stored in the host's pairing record and is what every list shows; it is not copied to other devices.

Not offered: "Play on this device" (there is no tool that targets playback at another paired device).

## Indicator and entry points

While sharing is on, a small icon (a "Party" pill during a party) shows on the playback bar (desktop player bar, phone mini-player and Now Playing). Tapping
it opens Settings, Connections, Devices and Sharing; it is hidden while that page is open. There is exactly one way to add a
device ("+ Add a device"); sync is a per-device switch in the device's menu and in the question after adding. No separate
"Pair" or "Sync with another device" entry exists.
After a device is added, "Add another device" shows a fresh code (codes stay single-use).
