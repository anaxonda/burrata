//! Additive keyring migration from the desktop's per-install Spotify name (`spotify:{session_id}`)
//! to the shared keeper's per-account name (`spotify:{accountId}`). The old entry is never
//! deleted or changed here; the new entry is written, read back and compared, and removed again
//! only if that comparison fails (the new entry, never the old one). YouTube keeps the same name
//! under both schemes (`youtube:{session_id}`), so it needs no migration.

pub(crate) trait KeyStore: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>, String>;
    fn write(&self, name: &str, value: &str) -> Result<(), String>;
    fn remove(&self, name: &str) -> Result<(), String>;
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Migration {
    /// No old entry; nothing to move.
    NothingToMove,
    /// The new entry already holds the same value.
    AlreadyCurrent,
    /// The new entry was written and read back identically.
    Copied,
    /// The new entry could not be verified and was removed; the old entry is untouched.
    RolledBack,
}

pub(crate) fn spotify_names(session_id: &str, account_id: &str) -> (String, String) {
    (
        format!("spotify:{session_id}"),
        format!("spotify:{account_id}"),
    )
}

pub(crate) fn migrate_spotify_key(
    store: &dyn KeyStore,
    session_id: &str,
    account_id: &str,
) -> Result<Migration, String> {
    let (old_name, new_name) = spotify_names(session_id, account_id);
    if old_name == new_name {
        return Ok(Migration::AlreadyCurrent);
    }
    let Some(old) = store.read(&old_name)? else {
        return Ok(Migration::NothingToMove);
    };
    if store.read(&new_name)?.as_deref() == Some(old.as_str()) {
        return Ok(Migration::AlreadyCurrent);
    }
    store.write(&new_name, &old)?;
    match store.read(&new_name) {
        Ok(Some(back)) if back == old => Ok(Migration::Copied),
        _ => {
            let _ = store.remove(&new_name);
            Ok(Migration::RolledBack)
        }
    }
}

pub(crate) struct OsKeyStore(pub &'static str);

impl KeyStore for OsKeyStore {
    fn read(&self, name: &str) -> Result<Option<String>, String> {
        let entry = crate::subsonic::os_keyring_entry(self.0, name).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn write(&self, name: &str, value: &str) -> Result<(), String> {
        crate::subsonic::os_keyring_entry(self.0, name)
            .map_err(|e| e.to_string())?
            .set_password(value)
            .map_err(|e| e.to_string())
    }
    fn remove(&self, name: &str) -> Result<(), String> {
        crate::subsonic::os_keyring_entry(self.0, name)
            .map_err(|e| e.to_string())?
            .delete_credential()
            .or_else(|e| match e {
                keyring::Error::NoEntry => Ok(()),
                other => Err(other),
            })
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    struct Memory {
        entries: Mutex<HashMap<String, String>>,
        corrupt_writes: bool,
    }
    impl KeyStore for Memory {
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            Ok(self.entries.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<(), String> {
            let stored = if self.corrupt_writes {
                format!("{value}x")
            } else {
                value.to_owned()
            };
            self.entries.lock().unwrap().insert(name.to_owned(), stored);
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), String> {
            self.entries.lock().unwrap().remove(name);
            Ok(())
        }
    }

    // The format the desktop wrote before: a random per-install id names the entry.
    const SESSION: &str = "0d3f5a7c9e1b4d6f8a2c4e6081a3c5e7";
    const ACCOUNT: &str = "31abcdefghijklmnopqrstuvwxyz";
    const COOKIE: &str = "sp_dc=AQDfakecookie0123456789; sp_key=fake-key";

    #[test]
    fn the_old_entry_is_copied_to_the_keepers_name_and_kept() {
        let store = Memory::default();
        store.write(&format!("spotify:{SESSION}"), COOKIE).unwrap();
        assert_eq!(
            migrate_spotify_key(&store, SESSION, ACCOUNT),
            Ok(Migration::Copied)
        );
        assert_eq!(
            store
                .read(&format!("spotify:{ACCOUNT}"))
                .unwrap()
                .as_deref(),
            Some(COOKIE)
        );
        assert_eq!(
            store
                .read(&format!("spotify:{SESSION}"))
                .unwrap()
                .as_deref(),
            Some(COOKIE)
        );
        assert_eq!(
            migrate_spotify_key(&store, SESSION, ACCOUNT),
            Ok(Migration::AlreadyCurrent)
        );
    }

    #[test]
    fn a_changed_cookie_is_mirrored_again_without_touching_the_old_entry() {
        let store = Memory::default();
        store.write(&format!("spotify:{SESSION}"), COOKIE).unwrap();
        store
            .write(&format!("spotify:{ACCOUNT}"), "sp_dc=stale")
            .unwrap();
        assert_eq!(
            migrate_spotify_key(&store, SESSION, ACCOUNT),
            Ok(Migration::Copied)
        );
        assert_eq!(
            store
                .read(&format!("spotify:{ACCOUNT}"))
                .unwrap()
                .as_deref(),
            Some(COOKIE)
        );
    }

    #[test]
    fn nothing_is_done_without_an_old_entry() {
        let store = Memory::default();
        assert_eq!(
            migrate_spotify_key(&store, SESSION, ACCOUNT),
            Ok(Migration::NothingToMove)
        );
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn a_new_entry_that_does_not_read_back_is_removed_and_the_old_one_survives() {
        let mut store = Memory::default();
        store
            .entries
            .lock()
            .unwrap()
            .insert(format!("spotify:{SESSION}"), COOKIE.to_owned());
        store.corrupt_writes = true;
        assert_eq!(
            migrate_spotify_key(&store, SESSION, ACCOUNT),
            Ok(Migration::RolledBack)
        );
        assert!(store.read(&format!("spotify:{ACCOUNT}")).unwrap().is_none());
        assert_eq!(
            store
                .read(&format!("spotify:{SESSION}"))
                .unwrap()
                .as_deref(),
            Some(COOKIE)
        );
    }

    #[test]
    fn the_names_are_the_ones_the_keeper_builds() {
        use burrata_provider_session::traits::CredentialKey;
        assert_eq!(
            CredentialKey::spotify(ACCOUNT).unwrap().as_str(),
            spotify_names(SESSION, ACCOUNT).1
        );
        assert_eq!(
            CredentialKey::youtube(SESSION).unwrap().as_str(),
            format!("youtube:{SESSION}")
        );
    }
}
