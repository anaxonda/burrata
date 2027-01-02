//! The headless and Android implementations of the provider-session storage traits.
//!
//! Credentials reuse the connector credential store the host already built (the Keystore-keyed
//! encrypted file on Android, the keyring or encrypted file on a server), so there is one
//! place secrets live. Non-secret session state is a small JSON file.
use burrata_provider_session::reset::KEYRING_SERVICE;
use burrata_provider_session::traits::{
    CredentialKey, CredentialStore, SessionStateStore, StoreError,
};
use burrata_provider_session::{PersistedSession, SecretBytes};
use burrata_providers::connections::{
    os_secret_delete, os_secret_get, os_secret_set, CredentialStore as ConnectorCredentials,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

const NAMESPACE: &str = "provider-session/";

pub struct ConnectorBackedCredentials {
    inner: Arc<dyn ConnectorCredentials>,
    namespace: &'static str,
    kind: &'static str,
}

/// The keyring entries of the desktop app's sign-ins: its own service name, one per account.
pub struct AppSignInEntries;

impl ConnectorCredentials for AppSignInEntries {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        os_secret_get(KEYRING_SERVICE, name)
    }
    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        os_secret_set(KEYRING_SERVICE, name, secret)
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        os_secret_delete(KEYRING_SERVICE, name)
    }
}

impl ConnectorBackedCredentials {
    /// `kind` is reported to the UI: `"android-keystore"` or `"encrypted-file"`.
    pub fn new(inner: Arc<dyn ConnectorCredentials>, kind: &'static str) -> Self {
        Self {
            inner,
            namespace: NAMESPACE,
            kind,
        }
    }

    /// For the desktop app's library: the entries the app wrote, under the names it uses.
    pub fn of_app(entries: Arc<dyn ConnectorCredentials>) -> Self {
        Self {
            inner: entries,
            namespace: "",
            kind: "os-keyring",
        }
    }

    fn name(&self, key: &CredentialKey) -> String {
        format!("{}{}", self.namespace, key.as_str())
    }
}

#[async_trait::async_trait]
impl CredentialStore for ConnectorBackedCredentials {
    async fn load(&self, key: &CredentialKey) -> Result<Option<SecretBytes>, StoreError> {
        let inner = self.inner.clone();
        let name = self.name(key);
        tokio::task::spawn_blocking(move || inner.get(&name))
            .await
            .map_err(|_| StoreError::Unavailable("storage task failed".into()))?
            .map(|value| value.map(|text| SecretBytes(text.into_bytes())))
            .map_err(StoreError::Unavailable)
    }

    async fn save(&self, key: &CredentialKey, value: SecretBytes) -> Result<(), StoreError> {
        let text = std::str::from_utf8(&value.0)
            .map_err(|_| StoreError::Corrupt)?
            .to_owned();
        let inner = self.inner.clone();
        let name = self.name(key);
        tokio::task::spawn_blocking(move || inner.set(&name, &text))
            .await
            .map_err(|_| StoreError::Unavailable("storage task failed".into()))?
            .map_err(StoreError::Unavailable)
    }

    async fn delete(&self, key: &CredentialKey) -> Result<(), StoreError> {
        let inner = self.inner.clone();
        let name = self.name(key);
        tokio::task::spawn_blocking(move || inner.delete(&name))
            .await
            .map_err(|_| StoreError::Unavailable("storage task failed".into()))?
            .map_err(StoreError::Unavailable)
    }

    fn kind(&self) -> &'static str {
        self.kind
    }
}

/// `managed-provider-session.json` style state: written to a temporary file and renamed.
pub struct JsonSessionState {
    path: PathBuf,
}

impl JsonSessionState {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn in_dir(dir: &Path) -> Self {
        Self::new(dir.join("provider-session.json"))
    }

    /// The desktop app's own state file, which the app goes on reading.
    pub fn of_app(dir: &Path) -> Self {
        Self::new(dir.join("managed-provider-session/session.json"))
    }
}

impl SessionStateStore for JsonSessionState {
    fn load(&self) -> Result<Option<PersistedSession>, StoreError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| StoreError::Corrupt),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError::Unavailable(e.kind().to_string())),
        }
    }

    fn save(&self, state: &PersistedSession) -> Result<(), StoreError> {
        let unavailable = |e: std::io::Error| StoreError::Unavailable(e.kind().to_string());
        let mut folders = std::fs::DirBuilder::new();
        folders.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folders, 0o700);
        if let Some(dir) = self.path.parent() {
            folders.create(dir).map_err(unavailable)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(state).map_err(|_| StoreError::Corrupt)?;
        let mut file = std::fs::OpenOptions::new();
        file.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        file.open(&tmp)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(unavailable)?;
        std::fs::rename(&tmp, &self.path).map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, sync::Mutex};

    #[derive(Default)]
    struct Memory(Mutex<BTreeMap<String, String>>);
    impl ConnectorCredentials for Memory {
        fn get(&self, p: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(p).cloned())
        }
        fn set(&self, p: &str, s: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(p.into(), s.into());
            Ok(())
        }
        fn delete(&self, p: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(p);
            Ok(())
        }
    }

    #[tokio::test]
    async fn credentials_round_trip_under_a_private_namespace_and_delete() {
        let memory = Arc::new(Memory::default());
        let store = ConnectorBackedCredentials::new(memory.clone(), "encrypted-file");
        let key = CredentialKey::spotify("31abc").unwrap();
        assert!(store.load(&key).await.unwrap().is_none());
        store
            .save(&key, SecretBytes(b"sp_dc=1".to_vec()))
            .await
            .unwrap();
        assert_eq!(store.load(&key).await.unwrap().unwrap().0, b"sp_dc=1");
        assert!(memory
            .0
            .lock()
            .unwrap()
            .contains_key("provider-session/spotify:31abc"));
        store.delete(&key).await.unwrap();
        assert!(store.load(&key).await.unwrap().is_none());
        assert_eq!(store.kind(), "encrypted-file");
    }

    #[tokio::test]
    async fn non_text_secrets_are_refused_not_mangled() {
        let store = ConnectorBackedCredentials::new(Arc::new(Memory::default()), "encrypted-file");
        let key = CredentialKey::youtube("s1").unwrap();
        assert_eq!(
            store.save(&key, SecretBytes(vec![0xff, 0xfe])).await,
            Err(StoreError::Corrupt)
        );
    }

    #[test]
    fn session_state_round_trips_and_reports_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonSessionState::in_dir(dir.path());
        assert!(store.load().unwrap().is_none());
        let state: PersistedSession =
            serde_json::from_str(r#"{"sessionId":"abc","backgroundOptIn":true}"#).unwrap();
        store.save(&state).unwrap();
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.session_id, "abc");
        assert!(back.background_opt_in);
        std::fs::write(dir.path().join("provider-session.json"), b"{nope").unwrap();
        assert_eq!(store.load().unwrap_err(), StoreError::Corrupt);
    }

    #[tokio::test]
    async fn the_apps_sign_ins_are_found_where_the_app_left_them() {
        let keyring = Arc::new(Memory::default());
        keyring.set("spotify:31abc", "sp_dc=1").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("managed-provider-session")).unwrap();
        std::fs::write(
            dir.path().join("managed-provider-session/session.json"),
            br#"{"sessionId":"0123456789abcdef","accounts":{"spotify":{"accountId":"31abc","revision":2}},"nativeTransportOptIn":true}"#,
        )
        .unwrap();
        let state = JsonSessionState::of_app(dir.path());
        let session = state.load().unwrap().unwrap();
        let account = &session.accounts["spotify"].account_id;
        let credentials = ConnectorBackedCredentials::of_app(keyring.clone());
        let key = CredentialKey::spotify(account).unwrap();
        assert_eq!(credentials.load(&key).await.unwrap().unwrap().0, b"sp_dc=1");
        // What the player saves, the app reads back: same names, same fields.
        state.save(&session).unwrap();
        assert!(state.load().unwrap().unwrap().native_transport_opt_in);
        assert!(!dir.path().join("provider-session.json").exists());
        assert_eq!(keyring.0.lock().unwrap().len(), 1);
    }
}
