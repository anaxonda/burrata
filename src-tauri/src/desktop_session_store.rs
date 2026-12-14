//! The desktop's adapters for the shared `SessionKeeper`: the OS keyring as the credential store
//! (same service and names as before) and the controller's in-memory session state, saved to the
//! same `session.json`. One implementation of credential read-back and state persistence, shared
//! with the keeper instead of a second copy in the controller.
use super::provider_key_migration::KeyStore;
use burrata_provider_session::traits::{
    CredentialKey, CredentialStore, SessionStateStore, StoreError,
};
use burrata_provider_session::{PersistedSession, SecretBytes};
use std::sync::Arc;

pub(crate) struct KeyringCredentialStore {
    keys: Arc<dyn KeyStore>,
}

impl KeyringCredentialStore {
    pub(crate) fn new(keys: Arc<dyn KeyStore>) -> Self {
        Self { keys }
    }
}

fn unavailable(reason: String) -> StoreError {
    StoreError::Unavailable(reason)
}

#[async_trait::async_trait]
impl CredentialStore for KeyringCredentialStore {
    async fn load(&self, key: &CredentialKey) -> Result<Option<SecretBytes>, StoreError> {
        let (keys, name) = (self.keys.clone(), key.as_str().to_owned());
        let value = tokio::task::spawn_blocking(move || keys.read(&name))
            .await
            .map_err(|e| unavailable(e.to_string()))?
            .map_err(unavailable)?;
        Ok(value.map(|text| SecretBytes(text.into_bytes())))
    }

    /// Written, read back and compared before it counts as saved.
    async fn save(&self, key: &CredentialKey, value: SecretBytes) -> Result<(), StoreError> {
        let (keys, name) = (self.keys.clone(), key.as_str().to_owned());
        let text = String::from_utf8(value.0.clone()).map_err(|_| StoreError::Corrupt)?;
        tokio::task::spawn_blocking(move || {
            keys.write(&name, &text)?;
            match keys.read(&name)? {
                Some(back) if back == text => Ok(()),
                _ => Err("The saved credential did not read back".to_owned()),
            }
        })
        .await
        .map_err(|e| unavailable(e.to_string()))?
        .map_err(unavailable)
    }

    async fn delete(&self, key: &CredentialKey) -> Result<(), StoreError> {
        let (keys, name) = (self.keys.clone(), key.as_str().to_owned());
        tokio::task::spawn_blocking(move || keys.remove(&name))
            .await
            .map_err(|e| unavailable(e.to_string()))?
            .map_err(unavailable)
    }

    fn kind(&self) -> &'static str {
        "os-keyring"
    }
}

/// The controller's session state as the keeper's state store. The controller keeps one copy in
/// memory; the keeper reads and writes that copy, so there is one state and one writer path.
pub(crate) struct ControllerSessionState {
    pub(crate) state: Arc<std::sync::Mutex<super::SessionState>>,
    pub(crate) save: Arc<dyn Fn(&PersistedSession) -> Result<(), String> + Send + Sync>,
}

impl SessionStateStore for ControllerSessionState {
    fn load(&self) -> Result<Option<PersistedSession>, StoreError> {
        let state = self.state.lock().map_err(|_| StoreError::Corrupt)?;
        Ok(Some(state.persisted.clone()))
    }

    fn save(&self, persisted: &PersistedSession) -> Result<(), StoreError> {
        let mut state = self.state.lock().map_err(|_| StoreError::Corrupt)?;
        (self.save)(persisted).map_err(unavailable)?;
        state.persisted = persisted.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::provider_key_migration::KeyStore;
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, String>>, bool);
    impl KeyStore for Memory {
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<(), String> {
            let stored = if self.1 {
                "other".to_owned()
            } else {
                value.to_owned()
            };
            self.0.lock().unwrap().insert(name.to_owned(), stored);
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn block<F: std::future::Future>(future: F) -> F::Output {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn credentials_round_trip_under_the_keepers_names_and_delete_is_idempotent() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = KeyringCredentialStore::new(Arc::new(Memory::default()));
        let key = CredentialKey::spotify("31abc").unwrap();
        rt.block_on(async {
            assert!(store.load(&key).await.unwrap().is_none());
            store
                .save(&key, SecretBytes(b"sp_dc=fake".to_vec()))
                .await
                .unwrap();
            assert_eq!(store.load(&key).await.unwrap().unwrap().0, b"sp_dc=fake");
            store.delete(&key).await.unwrap();
            store.delete(&key).await.unwrap();
            assert!(store.load(&key).await.unwrap().is_none());
        });
        let _ = block(async {});
    }

    #[test]
    fn a_save_that_does_not_read_back_is_an_error() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = KeyringCredentialStore::new(Arc::new(Memory(Mutex::default(), true)));
        let key = CredentialKey::youtube("sess-1").unwrap();
        let error = rt
            .block_on(store.save(&key, SecretBytes(b"{}".to_vec())))
            .unwrap_err();
        assert!(matches!(error, StoreError::Unavailable(_)));
    }
}
