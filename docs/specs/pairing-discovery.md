# Pairing by typed number (LAN discovery)

Status: implemented on the `claude-pair-by-code` branch. Binding for desktop, Android and the sync pairing path.

## Goal

Pairing is instant. The primary paths are the QR code (it carries the address and the certificate fingerprint) and the
eight-digit number. A typed number pairs as soon as the last digit is in; nothing else to press and no address to type.
The pasted link or address stays as a fallback under Advanced, for a device that is not on the same network.

## Who offers a number

A host that is sharing (desktop "Share on network", the Android app's share, a networked `burrata-daemon`) listens on
UDP port `47870` (`burrata_remote::discover::Responder`). It answers a search only while an owner code is outstanding
(created by Settings, Share on network, Pair, or `burrata-daemon pair`). Guest and party codes are never offered.

## Wire format (version 1)

Both datagrams are fixed length. `code` is the eight ASCII digits.

```
K     = SHA-256("burrata/pair/v1\0" || code), then 100 000 more rounds of K = SHA-256(K)
tag   = SHA-256("burrata/pair/tag\0" || K)[0..8]
probe = "BPR1" || nonce(16, random) || tag                                        (28 bytes)
mac   = HMAC-SHA-256(key = K, "burrata/pair/reply/v1\0" || nonce || port(2, big endian) || fingerprint(32))
reply = "BPA1" || nonce || port || fingerprint || mac                              (86 bytes)
```

The searching device sends the probe to the limited broadcast address, the multicast group `239.255.71.87`, the
broadcast address of each local network and the loopback address, and repeats it while it waits (3 s). The reply is
unicast to the sender; its source address is the host's address, so the host announces no address of its own. The
client accepts a reply only when the nonce matches and the MAC verifies under the key it derived from the typed
number. It then pairs over HTTPS **pinned to the fingerprint in that reply**, the same pinning the link path uses.

Reference vector (code `12345678`, nonce `00..0f`, port 8787, fingerprint `AABBCC..99` twice) is the
`known_answer_vector` test in `crates/burrata-remote/src/discover.rs`; the Android implementation
(`PairDiscovery.kt`) must produce the same bytes.

## Security

- The number is single use, short lived and rate limited exactly as before: redemption is `/v1/pair/device` with its
  existing per-peer and global lockout. Discovery adds no way to redeem or to guess.
- The 100 000-round stretch makes an offline guess of an eight-digit number cost about 10^13 hashes, whether the
  attacker overheard the probe (the tag) or asked a host itself (the MAC). A device on the network that sees the
  broadcast therefore cannot learn the number inside its lifetime.
- A host answers only probes whose tag matches an outstanding code; a source whose probes keep missing (8 per
  minute) is ignored for five minutes. Hosts reveal nothing otherwise.
- The fingerprint comes from a host that proved it knows the number (the MAC), so an impostor on the network that does
  not know the number cannot make the client pin its certificate or send it the number.
- The number itself is sent only inside the pinned HTTPS connection.
- Residual risk, accepted: someone who learns the number by looking at the screen can pair, as with any code. They
  must also be on the same network (the host only accepts LAN peers).

## Where it is used

| Screen | Typed number | QR | Fallback (Advanced) |
|---|---|---|---|
| Settings, Connect to a Burrata server (desktop) | `remote_discover` then `remote_pair` | pasted link (no camera) | link or address, fingerprint confirmation |
| Settings, Connect to another Burrata (Android) | `BurrataAndroid.discoverHost` then `connectRemote` | `BurrataAndroid.scanQr` (Google code scanner, no camera permission) then `connectRemote` | pasted link |
| Settings, Device sync, Pair another device | `start_device_sync` `pairPeer` with only `code` (the shared service discovers the host) | none | address and code |
| Browser (web) | the pairing page, already numbers only and auto-pairing | the QR opens the page | none |

All typed fields are the one component `PairCodeField.svelte`: digits only, at most eight, the eighth digit pairs, the
field empties afterwards.
