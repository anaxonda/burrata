# Guest listening (permissions)

A guest is a visitor who listens on their own device through a link. There are no access levels: each guest has a set of
plain switches, and the server enforces every one. A guest starts with nothing.

| Switch (plain label) | Values | What it allows |
|---|---|---|
| Your library | None, Selected playlists, All | Browse and play the host's library; Selected shows only the chosen playlists and the tracks in them |
| Search online | on/off | Search YouTube, SoundCloud, Bandcamp through the host's matching (never the host's own accounts); works with the library hidden |
| Your playback | None, Add to queue, Full control | See what the host is playing; add to the host's queue; pause, seek, play |
| Playlists in their browser | on/off | The guest keeps playlists in their own browser (no server effect) |
| Save their playlists on your server | on/off | Slice 2 (tools follow) |
| Export playlists | on/off | Export a playlist they can see |
| Edit your playlists | None, Selected, All | Add, append and move entries (never remove or delete) |
| Save to their device | on/off | The guest's browser may keep a copy of a track it may play |
| Download on your server | on/off | Ask the host's server to download |
| Spotify sign-in | Off, Matching and metadata, + Spotify search, + my Spotify playlists | The host makes the calls; the guest never receives the credential |
| YouTube sign-in | Off, + my YouTube playlists | YouTube search needs no sign-in and stays under Search online |
| Time limit | 1 hour, Today, Until stopped | Session lifetime |
| Require a code | on/off | The link needs the typed code (default: open); enforced with the link in slice 2 |

Never for a guest, whatever the switches say: deleting, settings, sign-ins (the credential itself), history, notes,
bookmarks, other guests, device pairing, sharing, and anything that needs a confirmation.

## How it works

* `crates/burrata-daemon/src/guest_access.rs` holds the switches and `gate`: deny by default, an explicit tool list per
  switch, arguments checked (playlist ids, search sources, provider). `filter_result` trims `list_playlists`;
  `may_stream` decides streams and the download route.
* The switches live on the guest's token record (additive field). The host's default for new guests is stored in the
  token file (`guestPolicy`); with no policy set, new guests keep the older read-only guest behaviour.
* Tools (manage scope, one path for desktop, web and Android): `get_guest_access`, `set_guest_access` (one guest, or
  the default for new guests; `permissions: null` clears the default), `give_guest_lasting_access` (a guest becomes a
  paired device under Your devices). Removing a guest uses `revoke_paired_device`.
* A party is a preset of the same set (`GuestPermissions::party_preset`); party guests keep their existing, stricter
  tool list until the party moves onto the permission records.
* Tests: `guest_access.rs` unit tests (per switch) and `tests/guest_access.rs` (end to end: hidden playlists, owner
  routes, streams, download, per-guest updates, lasting access).
