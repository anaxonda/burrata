//! Client side of a Burrata daemon, shared by the desktop app (and later the
//! Android app). It owns everything that touches the network so a webview never
//! sees the device token or has to trust a certificate:
//!
//! - [`pairing`]: the QR / pasted-link payload (addresses, one-time code,
//!   certificate fingerprint).
//! - [`pin`]: a rustls verifier that accepts exactly one certificate
//!   fingerprint, plus a probe that shows the fingerprint of a server for the
//!   user to confirm.
//! - [`client`]: [`client::RemoteClient`] (calls, pairing, SSE events).
//! - [`discover`]: finding the host that is showing a typed numeric code on the
//!   local network.
//! - [`proxy`]: a loopback HTTP proxy so an audio decoder that knows nothing
//!   about pinning can play the daemon's `/v1/stream/...` URLs.
//!
//! The crate has no storage: the caller keeps the token (OS keyring) and the
//! profile (address, fingerprint).
pub mod client;
pub mod discover;
pub mod pairing;
pub mod pin;
pub mod proxy;

pub use client::{Connection, PairedDevice, RemoteClient, RemoteError, SseEvent};
pub use pairing::PairingPayload;
pub use pin::Fingerprint;
