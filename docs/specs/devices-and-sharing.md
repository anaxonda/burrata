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
   - *Sync my library and sign-ins* (`set_device_sync_access`, or `stop_device_sync` for a link-only device),
   - *Allow it to control playback here* (`update_paired_device` with `control`; only read-only and control devices),
   - *Rename* (`update_paired_device` with `name`),
   - *Remove* (asks first; `revoke_paired_device`, plus `start_device_sync` `removeDevice` for a link).
   Incoming and outgoing sync requests, group approvals and the hub suggestion appear above or below the list.
3. **+ Add a device**: turns sharing on first, then shows the QR and the number together (`create_share_invite`) and a field
   for a number typed from another device (`start_device_sync` `pairPeer` with `code`). When a new device appears, one short
   question follows (sync my library and sign-ins, allow control; control on and sync off by default: sync is always opt-in) and applies the answers.
4. **Party**: Start a party (turns sharing on first) / Guest QR and link / Show party screen (QR and now playing, for a TV) / End party.
5. **Advanced** (collapsed): port, plain-HTTP guest links, address, fingerprint, status, guest limits and share library
   (party), connection results, sync trash, and adding by address.

**Listen only** gives new guests access to saved music, Jellyfin, Subsonic and all playlists, with beats and no downloads. **Downloads, playlists and parties** adds saving songs to the device, online search, browser playlists, saving playlists on the server and starting a party. Choosing either preset preserves the link duration and code requirement. Current guests keep their grants.

**Guest permissions → Guest link → Keep guest access open after restart** is off by default.
When enabled, an open guest link remains open on the host's already enabled guest networks
after restart, with the same code and deadline. It does not turn on LAN access or open a closed
link. **Stop guest access** closes admission across restarts, without changing this preference.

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

## Visible on, the guest page and one-click add (decided 2026-12-13)

- **Header.** Every Burrata shows "<name> · Visible on: Tailscale ☐ / Local network ☐" (`get_server_visibility`,
  `set_server_visibility`; owner devices only, refused while the server is locked to its machine). Each switch gets its own
  HTTPS listener on that address only; nothing else on the machine is opened. The Tailscale switch is hidden when the
  machine has no tailnet address. Turning Local network on asks first. The Party guest page uses plain HTTP on
  the local network and is controlled separately under the host's **Manage → Advanced** settings. A headless server can
  also opt in to ordinary LAN guests there. Their reusable link and QR use the server's LAN IP over unencrypted HTTP.
  It requires no LAN name or certificate, and does not enable owner access on that listener. Ordinary LAN guests pair
  over HTTPS as a new device if they need lasting access. Guest browsers keep their sign-in per address, so reserve
  the machine's address in the router. The choice is saved in `daemon.json` (`visibleOn`, `guestHttp`) and applied by
  a supervised restart (a server not run by a service manager saves it and says to restart).
- **Same-account add, no code.** A device or server signed in to the same Tailscale account can be added with one click
  ("Found on Tailscale: junco · Add", `list_tailnet_servers`, `link_server` with `tailnet`). The server accepts a code-less
  pairing only when the request arrives over HTTPS from a tailnet address and `tailscale whois` says that address belongs
  to the same Tailscale user as the server's own login. Tagged and shared-in devices, LAN and plain HTTP are never accepted;
  every use is logged; `disableTailnetPairing` in `daemon.json` turns it off. The same rule lets a browser on the tailnet
  claim a server that has no owner yet (`/v1/web/pair` with `tailnet`). A first start with no owner also prints a one-time
  setup code to the journal.
- **Sync is explicit.** Adding or pairing never starts sync; "Sync with this device" is a per-device switch (off by default),
  in the add question and in the device menu. Once the owner turns it on there is no second approval.
- **Grouping.** The device list shows "Syncing together", "Paired only" and "Servers".
- **No LAN announcing.** Burrata sends no mDNS or other announcement. It answers pairing probes on the local network only
  while a code is open.

### Choosing the LAN address

On Linux, macOS and Windows, desktop sharing uses an active private IPv4 address on Ethernet or Wi-Fi.
Private addresses come before link-local ones. Within each group, a default gateway wins, then a
lower gateway metric where available. Only on a tie does a direct hardware interface beat a layered
one. Interface name and address break remaining ties.

- Linux follows sysfs `lower_*` links through bridges, bonds, teams, VLANs and macvlans. At least
  one path must reach a non-virtual device. A bridge with only veth or tap members cannot qualify.
- macOS accepts `enN` and follows bridge members, bond interfaces and VLAN parents reported by
  `ifconfig -a` back to `enN`. Unknown or missing membership information fails closed.
- Windows requires an up Ethernet or Wi-Fi adapter with the IP Helper `HardwareInterface` bit.
  A virtual Ethernet name, private address and gateway cannot prove an external Hyper-V uplink.
  Even an external switch is skipped. If only virtual adapters have IPv4, use a physical adapter
  with its own private IPv4 address or choose Tailscale HTTPS.

VPN policy routes, point-to-point links and tailnets cannot supply a desktop LAN fallback.
Tailscale HTTPS remains a separate choice.
Headless servers with only a container or private tunnel route and Android can still use the route fallback.

While desktop LAN sharing or guest HTTP is enabled, the app checks every 15 seconds. With no LAN it
waits, keeping any selected and available Tailscale HTTPS listener. It never opens a wildcard listener.
A changed address restarts the share with the saved ports, paired devices and pinned identity. Open
connections close and temporary invitations and party sessions may need to be recreated. New links and
QR codes use the new address. Browser cookies remain scoped to their original host.

### One "Visible on" on every host (2026-12-13)

The desktop app and the Android app answer `get_server_visibility` / `set_server_visibility` with the headless
server's own listener code (`burrata_daemon::visibility` for the rules and the answer, `embedded::listening` for the
addresses): one HTTPS listener per chosen address (the Tailscale address when present, the local network address), the
guest page on the local network address only, and a certificate that names each chosen address. A change applies at
once by restarting the app's own listeners (a headless server restarts under its service manager). Turning anything
on the first time needs the one-time confirmation (`acknowledged: true`, the same as `set_network_share`); the page
asks and retries. The **Guest QR & link** action shows the first-use explanation inline and confirms on that tap.
`set_network_share` stays as the on/off, port and plain-HTTP tool. The Tailscale switch is disabled
where the machine has no tailnet address.


## Guest entry and own-device defaults

The playbar indicator opens Devices and Sharing. One tap on **Guest QR & link** starts sharing if needed and
opens or reuses guest admission with the saved defaults. The sheet shows the QR and Copy link together.
**Guest permissions** and **Party permissions** use separate folded groups with visible summaries. You can
edit guest defaults while sharing is off. Saving defaults preserves current sessions and the active link’s
deadline. Code changes apply immediately to new joins. Only **Stop guest access** ends guest admission.
**Connected guests** lists current listening sessions and offers per-guest changes, removal and
lasting paired access. **Start a party** opens the separate party experience. The Add a device review starts with
sync and playback control selected for eligible devices. Owners can change either choice before applying it.
