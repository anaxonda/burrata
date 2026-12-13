//! The desktop's media-server passwords: OS keyring entries under the legacy
//! `org.burrata.discovery.*` service names, so saved sign-ins keep working.
use burrata_service::media_server::ServerSecrets;

pub(crate) struct KeyringSecrets;

impl ServerSecrets for KeyringSecrets {
    fn get(&self, service: &str, key: &str) -> Result<Option<String>, String> {
        match crate::subsonic::os_keyring_entry(service, key).and_then(|entry| entry.get_password())
        {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn set(&self, service: &str, key: &str, secret: &str) -> Result<(), String> {
        crate::subsonic::os_keyring_entry(service, key)
            .and_then(|entry| entry.set_password(secret))
            .map_err(|error| error.to_string())
    }

    fn delete(&self, service: &str, key: &str) -> Result<(), String> {
        match crate::subsonic::os_keyring_entry(service, key)
            .and_then(|entry| entry.delete_credential())
        {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}
