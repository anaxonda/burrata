//! A read-only live check of this computer's kept Spotify and YouTube sessions through the shared
//! Rust verifier. Ignored by default: run with
//! `BURRATA_LIVE_DATA_DIR=<app data dir> cargo test -p burrata live_session_check -- --ignored --nocapture`.
//! It reads the saved session list and the keyring entries, asks the providers who the sessions
//! belong to, and prints only "verified" or "rejected" and the length of the account id. It never
//! writes to the app's files or the keyring, and never signs out.
use burrata_provider_session::keeper::{Verifier, VerifyError};
use burrata_provider_session::traits::Provider;
use burrata_provider_session::verifier::HttpVerifier;
use burrata_provider_session::{PersistedSession, SecretString};
use std::sync::Arc;

const SERVICE: &str = "org.burrata.discovery.provider-session";

#[tokio::test]
#[ignore = "live: contacts Spotify and YouTube with the saved sessions"]
async fn live_session_check() {
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let http = Arc::new(http);
    let verifier = HttpVerifier::with_system_clock(http.clone());
    let spotify = burrata_provider_session::spotify_verify::SpotifyVerifier::default();
    for provider in [Provider::Spotify, Provider::Youtube] {
        let name = provider.as_str();
        let Some(account) = state.accounts.get(name) else {
            println!("{name}: no saved session");
            continue;
        };
        let entry = keyring::Entry::new(SERVICE, &format!("{name}:{}", state.session_id))
            .expect("keyring entry");
        let secret = match entry.get_password() {
            Ok(secret) => SecretString(secret),
            Err(_) => {
                println!("{name}: saved account but no stored credential");
                continue;
            }
        };
        if provider == Provider::Spotify {
            // Only a fixed step label and status class are printed, never a value.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if let Err((error, step)) = spotify.verify_traced(http.as_ref(), &secret.0, now).await {
                println!("spotify detail: {}", spotify.last_detail());
                println!(
                    "spotify diagnosis: step {step}: {}",
                    match error {
                        VerifyError::Rejected => "rejected".to_owned(),
                        VerifyError::Unavailable(reason) => format!("unavailable ({reason})"),
                    }
                );
            }
        }
        match verifier.verify(provider, &secret).await {
            Ok(verified) => println!(
                "{name}: verified, profile id length {} (saved account id length {}), same account as saved: {}",
                verified.account_id.len(),
                account.account_id.len(),
                verified.account_id == account.account_id
            ),
            Err(VerifyError::Rejected) => println!("{name}: rejected"),
            Err(VerifyError::Unavailable(_)) => println!("{name}: provider unavailable (no verdict)"),
        }
    }
}
