# Pairing by typed number (LAN discovery)

Status: implemented on the `claude-pair-by-code` branch. Binding for desktop, Android and the sync pairing path.

## Goal

Pairing is instant. The primary paths are the QR code (it carries the address and the certificate fingerprint) and the
eight-digit number. A typed number pairs as soon as the last digit is in; nothing else to press and no address to type.
The pasted link or address stays as a fallback under Advanced, for a device that is not on the same network.

## One path

The discovery is Rust, in `burrata_remote::discover`, and nothing else implements it. It is reached through the shared
tool `discover_pairing_host` (`{code}` returns `{addresses: [..], fingerprint}`), which the desktop's Tauri command of
the same name wraps, and which the Android page calls over the app's embedded daemon like any other tool. The sync
`pairPeer` action calls the same function when it is given a number and no address. The only Kotlin is the camera
scanner (`BurrataAndroid.scanQr`, Google's code scanner, no camera permission).

## Who offers a number

A host that is sharing (desktop "Share on network", the Android app's share, a networked `burrata-daemon`) listens on
UDP port `47870`. It answers a search only while an owner code is outstanding (created by Settings, Devices and Sharing, Add a device,
Pair, or `burrata-daemon pair`). Guest and party codes are never offered. Nothing on offer: no reply to a pairing search.

## Wire format (version 2): SPAKE2 keyed by the number

The number is the password of a SPAKE2 exchange (RustCrypto `spake2`, `Ed25519Group`). The device that typed it is side
A (identity `burrata/pair/client/v2`), the host is side B (`burrata/pair/host/v2`). Messages are the crate's 33-byte
group elements.

```
probe = "BPR2" | A(33)                                                   (37 bytes)
K     = the 32-byte key SPAKE2 derives from the code and the two messages
mac   = HMAC-SHA-256(K, "burrata/pair/confirm/v2\0" | A | B | port(2, big endian) | fingerprint(32))
reply = "BPA2" | B(33) | port | fingerprint | mac                        (103 bytes)
```

The searching device sends the probe to the limited broadcast address, the multicast group `239.255.71.87`, the
broadcast address of its network and the loopback address, and repeats the same probe while it waits (3 s). A host with
several outstanding codes runs one exchange per code and sends one reply for each (normally one); only the reply for
the right code verifies. The reply is unicast to the sender, so its source address is the host's address and the host
announces no address of its own. The client accepts a reply only when the MAC verifies under the key derived from the
number it typed and the probe it sent. It then pairs over HTTPS **pinned to the fingerprint in that reply**, the same
pinning the link path uses; the number goes only over that pinned connection.

## Locating a paired device again

Device sync uses the same port when a paired device's saved address stops answering (its address changed, or another
device now has it). A sharing host answers this at any time, but only to a private, loopback or tailnet source that
already knows its certificate:

```
probe = "BPL1" | nonce(16) | SHA-256("burrata/locate/probe\0" | nonce | fingerprint | 0(2))   (52 bytes)
reply = "BPF1" | port(2) | SHA-256("burrata/locate/reply\0" | nonce | fingerprint | port(2))  (38 bytes)
```

A reply is only a hint: a certificate is public, so these hashes authenticate nothing. The searching device keeps an
address only after the TLS handshake there matches the pinned certificate (before the device token is sent) and the
device signs a fresh challenge with its pinned sync key. It never accepts another fingerprint. It searches only after a
failed sync, only the local network, never for a link set to Tailscale only, at most four addresses per search, and
waits 1 minute, doubling to 30, between searches (a sync asked for by a person searches at once). Both devices need a
build with this search.

## Security

- A device that only listens learns nothing about the number: SPAKE2 messages and the confirmation MAC cannot be
  tested against guesses without one side's secret exponent, so an eight-digit number is not brute-forceable offline
  from anything sent on the network (this replaces an earlier design that stretched the number with SHA-256 and was
  brute-forceable from one sniffed probe).
- An active attacker gets exactly one guess per exchange: as a fake host it can answer one probe with one guess, and as
  a fake client it can start one exchange with one guess. A wrong guess yields nothing the client or host accepts.
- Hosts bound the exchanges they start (`ProbeBudget`): 8 distinct exchanges per source and 40 in total per minute (a
  repeated identical probe is the same exchange and costs nothing). With the five-minute life of an owner code that
  is a few hundred guesses at most against 10^8 numbers, and each wrong guess reaches no redemption.
- The fingerprint comes from a host that proved it knows the number, so an impostor that does not know it cannot make
  the client pin its certificate or send it the number.
- The number is single use, short lived and rate limited by the host exactly as before: redemption is
  `/v1/pair/device` with its existing per-peer and global lockout. Discovery adds no way to redeem.
- Residual risk, accepted: someone who sees the number on the screen can pair, as with any code, and an attacker who
  floods probes can use up the exchange budget and make pairing fail until it recovers (pairing is then done by the QR
  code or the Advanced link).

## Where it is used

| Screen | Typed number | QR | Fallback (Advanced) |
|---|---|---|---|
| Settings, Connect to a Burrata server (desktop) | `discover_pairing_host` then `remote_pair` | pasted link (no camera) | link or address, fingerprint confirmation |
| Settings, Devices and Sharing, Advanced (Android pairing link) | `discover_pairing_host` then `connectRemote` with a pinned link | `BurrataAndroid.scanQr` then `connectRemote` | pasted link |
| Settings, Devices and Sharing, Add a device, Enter a code | `start_device_sync` `pairPeer` with only `code` (the shared service discovers the host) | none | address and code |
| Browser (web) | the pairing page, already numbers only and auto-pairing | the QR opens the page | none |

All typed fields are the one component `PairCodeField.svelte`: digits only, at most eight, the eighth digit pairs, the
field empties afterwards.

## Tests

`crates/burrata-remote/src/discover.rs`: round trip, wrong code, several codes, impostor and tampered replies
(swapped fingerprint, port, point, MAC), a reply replayed against a fresh probe, garbage packets, a UDP loopback find,
a silent host, and the exchange budget.
