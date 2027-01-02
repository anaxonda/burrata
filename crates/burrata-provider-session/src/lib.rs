//! One implementation of the managed provider sessions for every platform.
//! Batch 1: validation, secrets and the persisted session shape. See
//! `docs/specs/provider-sessions.md`.
#[cfg(test)]
mod catalog_tests;
pub mod errors;
pub mod http;
pub mod keeper;
pub mod provider_ops;
#[cfg(test)]
mod read_tests;
pub mod reset;
pub mod spotify_catalog;
pub mod spotify_profile;
pub mod spotify_read;
pub mod spotify_verify;
pub mod traits;
pub mod validate;
pub mod verifier;
#[cfg(test)]
mod verify_tests;
pub mod youtube_playlists;
pub mod youtube_verify;
pub use validate::*;

#[cfg(test)]
mod migration_tests {
    use super::*;

    /// A session file written by the Node-backed desktop controller. It must load as it is.
    const STORED: &str = r#"{
      "sessionId":"5d2f9a4e-0000-4000-8000-000000000001",
      "accounts":{
        "spotify":{"accountId":"31abcdefg","revision":4},
        "youtube":{"accountId":"UCabcdefghijklmnopqrstuv","revision":2}
      },
      "backgroundOptIn":true,
      "nativeTransportOptIn":true,
      "nativeStopped":false,
      "youtubeReconnectRequired":false,
      "someFieldAFutureVersionAdded":{"x":1}
    }"#;

    #[test]
    fn a_stored_session_loads_with_its_accounts_and_revisions() {
        let session: PersistedSession = serde_json::from_str(STORED).unwrap();
        assert_eq!(session.session_id, "5d2f9a4e-0000-4000-8000-000000000001");
        assert_eq!(session.accounts["spotify"].account_id, "31abcdefg");
        assert_eq!(session.accounts["spotify"].revision, 4);
        assert_eq!(session.accounts["youtube"].revision, 2);
        assert!(session.background_opt_in && session.native_transport_opt_in);
        assert!(!session.native_stopped && !session.youtube_reconnect_required);
    }

    #[test]
    fn an_older_file_without_the_newer_fields_gets_defaults() {
        let session: PersistedSession = serde_json::from_str(r#"{"sessionId":"abc"}"#).unwrap();
        assert!(session.accounts.is_empty());
        assert!(!session.background_opt_in && !session.native_transport_opt_in);
        assert!(!session.native_stopped && !session.youtube_reconnect_required);
    }

    #[test]
    fn saving_and_loading_again_keeps_every_known_field() {
        let session: PersistedSession = serde_json::from_str(STORED).unwrap();
        let again: PersistedSession =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        assert_eq!(
            again.accounts["youtube"].account_id,
            "UCabcdefghijklmnopqrstuv"
        );
        assert_eq!(again.session_id, session.session_id);
        let text = serde_json::to_string(&session).unwrap();
        assert!(text.contains("\"sessionId\"") && text.contains("\"accounts\""));
        assert!(
            !text.contains("cookie"),
            "no credential field exists in the saved state"
        );
    }
}

#[cfg(test)]
mod send_tests {
    fn assert_send<T: Send + 'static>() {}
    #[test]
    fn login_results_cross_threads() {
        assert_send::<crate::traits::CapturedLogin>();
        assert_send::<crate::traits::LoginError>();
        assert_send::<crate::traits::CancelToken>();
    }
}
