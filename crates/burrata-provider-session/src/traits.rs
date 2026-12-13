//! The three things a platform supplies: where credentials live, how the user signs in,
//! and where the non-secret session state is kept. Everything else is in this crate.
use crate::validate::{PersistedSession, SecretBytes};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Spotify,
    Youtube,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Spotify => "spotify",
            Provider::Youtube => "youtube",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "spotify" => Some(Provider::Spotify),
            "youtube" => Some(Provider::Youtube),
            _ => None,
        }
    }
}

/// Names a stored credential. The text forms (`spotify:<accountId>`, `youtube:<sessionId>`)
/// are the keyring user names the desktop already uses, so stored sessions keep loading.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialKey(String);

impl CredentialKey {
    pub fn spotify(account_id: &str) -> Result<Self, StoreError> {
        Self::checked(format!("spotify:{account_id}"))
    }

    pub fn youtube(session_id: &str) -> Result<Self, StoreError> {
        Self::checked(format!("youtube:{session_id}"))
    }

    /// Rebuilds a key from its stored text form.
    pub fn from_text(text: &str) -> Result<Self, StoreError> {
        Self::checked(text.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn checked(text: String) -> Result<Self, StoreError> {
        let valid = (3..=200).contains(&text.len())
            && text.split_once(':').is_some_and(|(kind, id)| {
                matches!(kind, "spotify" | "youtube")
                    && !id.is_empty()
                    && id.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@')
                    })
            });
        if valid {
            Ok(Self(text))
        } else {
            Err(StoreError::InvalidKey)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    InvalidKey,
    Unavailable(String),
    Corrupt,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::InvalidKey => f.write_str("Credential name is invalid"),
            StoreError::Unavailable(reason) => {
                write!(f, "Credential storage is unavailable: {reason}")
            }
            StoreError::Corrupt => f.write_str("Stored session data is unreadable"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Desktop: the OS keyring. Android: Keystore-wrapped files. Daemon: the keyring when there
/// is one, else an encrypted file under the data directory.
#[async_trait::async_trait]
pub trait CredentialStore: Send + Sync {
    async fn load(&self, key: &CredentialKey) -> Result<Option<SecretBytes>, StoreError>;
    async fn save(&self, key: &CredentialKey, value: SecretBytes) -> Result<(), StoreError>;
    async fn delete(&self, key: &CredentialKey) -> Result<(), StoreError>;
    /// `"os-keyring"`, `"android-keystore"` or `"encrypted-file"`.
    fn kind(&self) -> &'static str;
}

/// Non-secret session state: confirmed accounts, revisions and opt-ins.
pub trait SessionStateStore: Send + Sync {
    fn load(&self) -> Result<Option<PersistedSession>, StoreError>;
    fn save(&self, state: &PersistedSession) -> Result<(), StoreError>;
}

/// A cancel flag shared between the caller and the platform surface.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the sign-in surface hands back. The cookie header is already filtered to the
/// provider's allow-listed names; the crate validates it again before use.
pub struct CapturedLogin {
    pub provider: Provider,
    pub cookie_header: crate::validate::SecretString,
    /// YouTube only: the JSON text of the Music page context (at most 2,048 bytes).
    pub page_context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    Unavailable,
    Cancelled,
    TimedOut,
    Blocked(String),
    Failed(String),
}

/// The sign-in window. Desktop: a Tauri webview. Android: a WebView. Daemon: none.
#[async_trait::async_trait]
pub trait LoginSurface: Send + Sync {
    fn available(&self, provider: Provider) -> bool;
    /// Opens the provider's sign-in page and resolves with the captured login once the user
    /// is signed in, or an error if the window is closed, cancelled or times out.
    async fn sign_in(
        &self,
        provider: Provider,
        cancel: CancelToken,
    ) -> Result<CapturedLogin, LoginError>;
    async fn close(&self, provider: Provider);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_keys_use_the_names_the_desktop_keyring_already_holds() {
        assert_eq!(
            CredentialKey::spotify("31abc").unwrap().as_str(),
            "spotify:31abc"
        );
        assert_eq!(
            CredentialKey::youtube("9f2c-77").unwrap().as_str(),
            "youtube:9f2c-77"
        );
        assert!(CredentialKey::from_text("youtube:abc").is_ok());
    }

    #[test]
    fn credential_keys_refuse_other_providers_and_odd_characters() {
        for text in [
            "tidal:1",
            "spotify:",
            "spotify:a b",
            "spotify:../x",
            "youtube:a/b",
            ":x",
            "",
        ] {
            assert_eq!(
                CredentialKey::from_text(text),
                Err(StoreError::InvalidKey),
                "{text}"
            );
        }
    }

    #[test]
    fn cancel_tokens_are_shared_between_clones() {
        let token = CancelToken::default();
        let other = token.clone();
        assert!(!other.is_cancelled());
        token.cancel();
        assert!(other.is_cancelled());
    }
}
