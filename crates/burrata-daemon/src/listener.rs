//! Proof of being the daemon that wrote the discovery files. A client asks before it sends a
//! token, so that a program which took over a stopped daemon's port gets none. The secret is
//! new at every start and only this account can read it.
use std::path::Path;

use axum::{extract::Query, routing::get, Json, Router};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use uuid::Uuid;

use burrata_engine::profile_lock::LISTENER_FILE;

#[derive(Deserialize)]
struct Challenge {
    nonce: String,
}

/// The port is part of what is signed, so that an answer cannot be fetched from elsewhere.
fn proof(secret: &str, port: u16, nonce: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(format!("{port}\n{nonce}").as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Write the record of a listener on `port` reached at `url`, and answer its challenges.
pub(crate) fn publish(data_dir: &Path, url: &str, port: u16) -> Result<Router, String> {
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let record = serde_json::to_vec(&json!({"url": url, "secret": secret}))
        .map_err(|error| error.to_string())?;
    crate::secrets::write_owner_only(data_dir, LISTENER_FILE, &record)
        .map_err(|error| format!("cannot write the listener record: {error}"))?;
    Ok(Router::new().route(
        "/automation/hello",
        get(move |Query(challenge): Query<Challenge>| {
            let answer = proof(&secret, port, &challenge.nonce);
            async move { Json(json!({"proof": answer})) }
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_holds_for_one_port_nonce_and_secret() {
        let base = proof("s", 1, "n");
        assert_eq!(base.len(), 64);
        for other in [proof("t", 1, "n"), proof("s", 2, "n"), proof("s", 1, "m")] {
            assert_ne!(base, other);
        }
    }
}
