//! What a factory reset removes from the keyring for the managed sign-ins, shared by the app and
//! the player.
use crate::PersistedSession;
use std::{fs, path::Path};

/// The keyring service of the sign-ins the app keeps for Spotify and YouTube.
pub const KEYRING_SERVICE: &str = "org.burrata.discovery.provider-session";

const UNKNOWN: &str = "Old managed provider credentials could not be identified. The new profile requires reconnecting.";
const KEPT: &str = "The system keyring could not remove an old managed provider credential. The new profile cannot use it. Unlock the keyring and remove Burrata's provider-session entries if needed.";

/// Delete the entries of the profile set aside at `old_profile`. `delete(service, user)` answers
/// whether the entry is gone. The result is a warning for the user.
pub fn reset_profile_credentials(
    old_profile: &Path,
    delete: &dyn Fn(&str, &str) -> bool,
) -> Option<String> {
    let file = old_profile.join("managed-provider-session/session.json");
    let metadata = match fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(UNKNOWN.into()),
    };
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Some(UNKNOWN.into());
    }
    let session = fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PersistedSession>(&bytes).ok())
        .filter(|session| {
            (16..=128).contains(&session.session_id.len())
                && session
                    .session_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    let Some(session) = session else {
        return Some(UNKNOWN.into());
    };
    let mut names: Vec<String> = ["spotify", "youtube"]
        .iter()
        .map(|provider| format!("{provider}:{}", session.session_id))
        .collect();
    names.extend(
        session
            .accounts
            .get("spotify")
            .map(|account| format!("spotify:{}", account.account_id)),
    );
    let failed = names
        .iter()
        .filter(|name| !delete(KEYRING_SERVICE, name))
        .count();
    (failed > 0).then(|| KEPT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyring that is locked or not there: the reset goes on and says what is left.
    #[test]
    fn an_unreachable_keyring_is_named() {
        let dir = std::env::temp_dir().join(format!("burrata-reset-{}", std::process::id()));
        let root = dir.join("managed-provider-session");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("session.json"),
            br#"{"sessionId":"0123456789abcdef0123"}"#,
        )
        .unwrap();
        assert_eq!(
            reset_profile_credentials(&dir, &|_, _| false).as_deref(),
            Some(KEPT)
        );
        assert_eq!(reset_profile_credentials(&dir, &|_, _| true), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
