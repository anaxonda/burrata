//! The link to another Burrata server (a library server or a download server): pairing, the
//! saved profile without its token, and the calls made over it. Used by the desktop app and
//! by a player that stands in for it; the token stays in the credential store.
use burrata_providers::connections::CredentialStore;
use burrata_remote::{client::RemoteClient, Connection, Fingerprint, RemoteError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const PROFILE_FILE: &str = "remote-server.json";
const DEVICE_NAME: &str = "Burrata desktop";

/// What is remembered about the server (never the token).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub address: String,
    /// `SHA256:AB:CD:..`; empty for a loopback http server.
    pub fingerprint: String,
    pub device_id: String,
    pub name: String,
    pub tier: String,
    /// Remote mode is on (the app opens against the server).
    pub enabled: bool,
}

pub struct ServerLink {
    dir: PathBuf,
    secrets: Arc<dyn CredentialStore>,
    client: Mutex<Option<(Profile, Arc<RemoteClient>)>>,
}

fn secret_name(device_id: &str) -> String {
    format!("remote-server:{device_id}")
}

fn text(error: RemoteError) -> String {
    error.to_string()
}

impl ServerLink {
    pub fn new(dir: PathBuf, secrets: Arc<dyn CredentialStore>) -> Self {
        Self {
            dir,
            secrets,
            client: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(Profile, Arc<RemoteClient>)>> {
        self.client.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn profile(&self) -> Option<Profile> {
        serde_json::from_slice(&std::fs::read(self.dir.join(PROFILE_FILE)).ok()?).ok()
    }

    fn save_profile(&self, profile: &Profile) -> Result<(), String> {
        let path = self.dir.join(PROFILE_FILE);
        let temp = self.dir.join(format!("{PROFILE_FILE}.tmp"));
        std::fs::write(
            &temp,
            serde_json::to_vec_pretty(profile).map_err(|e| e.to_string())?,
        )
        .and_then(|_| std::fs::rename(&temp, &path))
        .map_err(|e| format!("cannot save the server settings: {e}"))
    }

    pub fn status_value(&self) -> Value {
        match self.profile() {
            Some(profile) => json!({
                "paired": true,
                "enabled": profile.enabled,
                "address": profile.address,
                "fingerprint": profile.fingerprint,
                "name": profile.name,
                "tier": profile.tier,
                "deviceId": profile.device_id,
            }),
            None => json!({"paired": false, "enabled": false}),
        }
    }

    /// The client for the paired server, built once for the saved profile: another program
    /// may have linked a different server since.
    pub fn client(&self) -> Result<Arc<RemoteClient>, String> {
        let profile = self
            .profile()
            .ok_or("This app is not paired with a server.")?;
        if let Some((saved, client)) = self.lock().as_ref() {
            if *saved == profile {
                return Ok(client.clone());
            }
        }
        let token = self
            .secrets
            .get(&secret_name(&profile.device_id))?
            .ok_or("The device token is missing from the system keyring. Pair again.")?;
        let fingerprint = if profile.fingerprint.is_empty() {
            None
        } else {
            Some(Fingerprint::parse(&profile.fingerprint)?)
        };
        let client = Arc::new(
            RemoteClient::new(&Connection {
                address: profile.address.clone(),
                fingerprint,
                token,
            })
            .map_err(text)?,
        );
        *self.lock() = Some((profile, client.clone()));
        Ok(client)
    }

    fn reset(&self) {
        *self.lock() = None;
    }

    pub async fn pair(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<Fingerprint>,
        name: Option<&str>,
    ) -> Result<Value, String> {
        self.pair_profile(addresses, code, fingerprint, name, false)
            .await
    }

    pub async fn pair_profile(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<Fingerprint>,
        name: Option<&str>,
        downloads: bool,
    ) -> Result<Value, String> {
        // No code: a server of the same Tailscale account (the server asks Tailscale).
        let code = if code.trim().is_empty() {
            String::new()
        } else {
            burrata_remote::pairing::normalize_code(code)?
        };
        let mut last = "Enter the server's address.".to_owned();
        for address in addresses {
            let address = burrata_remote::pairing::normalize_address(address)?;
            if downloads && (!address.starts_with("https://") || fingerprint.is_none()) {
                return Err("A download server needs HTTPS and a confirmed certificate.".into());
            }
            match RemoteClient::pair_with_access(
                &address,
                fingerprint,
                &code,
                name.unwrap_or(DEVICE_NAME),
                downloads,
            )
            .await
            {
                Ok(device) => {
                    if downloads && device.tier != "downloads" {
                        return Err("The server must support download-only pairing. Update Burrata on the server.".into());
                    }
                    std::fs::create_dir_all(&self.dir)
                        .map_err(|_| "Cannot create server profile")?;
                    self.reset();
                    // Forget the previous server's token first.
                    if let Some(previous) = self.profile() {
                        let _ = self.secrets.delete(&secret_name(&previous.device_id));
                    }
                    self.secrets
                        .set(&secret_name(&device.device_id), &device.token)?;
                    self.save_profile(&Profile {
                        address,
                        fingerprint: fingerprint.map(|f| f.to_string()).unwrap_or_default(),
                        device_id: device.device_id,
                        name: if downloads {
                            name.unwrap_or("Home").to_owned()
                        } else {
                            device.name
                        },
                        tier: device.tier,
                        enabled: false,
                    })?;
                    return Ok(self.status_value());
                }
                // A wrong or used code is final: another address will not help.
                Err(error @ RemoteError::Daemon { .. })
                | Err(error @ RemoteError::PinMismatch)
                | Err(error @ RemoteError::UpdateNeeded(_)) => return Err(text(error)),
                Err(error) => last = text(error),
            }
        }
        Err(last)
    }

    pub fn forget(&self) -> Result<Value, String> {
        self.reset();
        if let Some(profile) = self.profile() {
            self.secrets.delete(&secret_name(&profile.device_id))?;
        }
        let _ = std::fs::remove_file(self.dir.join(PROFILE_FILE));
        Ok(self.status_value())
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<Value, String> {
        let mut profile = self
            .profile()
            .ok_or("This app is not paired with a server.")?;
        if enabled {
            // Refuse to switch to a server that cannot be reached or no longer
            // accepts this device: the app would open to an empty screen.
            self.client()?
                .call_tool("get_capabilities", json!({}))
                .await
                .map_err(text)?;
        }
        self.reset();
        profile.enabled = enabled;
        self.save_profile(&profile)?;
        Ok(self.status_value())
    }
}

pub fn download_link(dir: &Path, secrets: Arc<dyn CredentialStore>) -> ServerLink {
    ServerLink::new(dir.join("download-server"), secrets)
}

pub async fn linked_call(
    dir: &Path,
    secrets: Arc<dyn CredentialStore>,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    if !matches!(
        tool,
        "download_on_server"
            | "list_download_operations"
            | "resolve_album_import"
            | "find_server_candidates"
            | "download_server_status"
    ) {
        return Err("Unsupported download action".into());
    }
    let link = download_link(dir, secrets);
    if tool == "download_server_status" {
        return Ok(download_server_status(&link).await);
    }
    let profile = link
        .profile()
        .ok_or("Pair a download server in Settings.")?;
    if profile.tier != "downloads"
        || profile.fingerprint.is_empty()
        || !profile.address.starts_with("https://")
    {
        return Err("Pair your download server again.".into());
    }
    link.client()?.call_tool(tool,args).await.map_err(|error|match error{
        RemoteError::Unauthorized=>"Download server access was revoked. Pair again in Settings.".into(),
        RemoteError::PinMismatch=>"The download server certificate changed. Check it before pairing again.".into(),
        RemoteError::Daemon{..}=>"The server declined this download request. Check its version and download settings.".into(),
        _=>"Cannot reach the download server. Check the connection.".into(),
    })
}

/// Who the download link points at and whether it answers. Never an error: an
/// unlinked or unreachable server is an answer the caller needs to see.
async fn download_server_status(link: &ServerLink) -> Value {
    let Some(profile) = link.profile() else {
        return json!({"linked": false, "reachable": false, "reason": "No download server is paired"});
    };
    let mut status = json!({
        "linked": true,
        "name": profile.name,
        "address": profile.address,
        "enabled": profile.enabled,
        "role": "device",
    });
    let probe = match link.client() {
        Ok(client) => client
            .call_tool("list_download_operations", json!({"linked": true}))
            .await
            .map(|_| ())
            .map_err(|error| match error {
                RemoteError::Unauthorized => "Access was revoked; pair again".to_string(),
                RemoteError::PinMismatch => "The server certificate changed".to_string(),
                _ => "The server did not answer".to_string(),
            }),
        Err(_) => Err("Pair your download server again".to_string()),
    };
    status["reachable"] = json!(probe.is_ok());
    if let Err(reason) = probe {
        status["reason"] = json!(reason);
    }
    status
}

/// The shared tools `get_server_link_status`, `link_server` and `unlink_server`.
fn link_target(
    dir: &Path,
    secrets: &Arc<dyn CredentialStore>,
    kind: &str,
) -> Result<ServerLink, String> {
    match kind {
        "library" => Ok(ServerLink::new(dir.to_path_buf(), secrets.clone())),
        "downloads" => Ok(download_link(dir, secrets.clone())),
        _ => Err("kind must be library or downloads".into()),
    }
}

/// The shared tools `get_server_link_status`, `link_server` and
/// `unlink_server`: what Settings does for the library server and the
/// download server, for automation and the CLI. Tokens stay in the keyring.
pub async fn server_link_tool(
    dir: &Path,
    secrets: Arc<dyn CredentialStore>,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    let kind = args["kind"].as_str();
    match tool {
        "get_server_link_status" => match kind {
            Some(kind) => Ok(link_target(dir, &secrets, kind)?.status_value()),
            None => Ok(json!({
                "library": link_target(dir, &secrets, "library")?.status_value(),
                "downloads": link_target(dir, &secrets, "downloads")?.status_value(),
            })),
        },
        "unlink_server" => link_target(dir, &secrets, kind.ok_or("kind is required")?)?.forget(),
        "link_server" => {
            let kind = kind.ok_or("kind is required")?;
            let target = link_target(dir, &secrets, kind)?;
            let payload = crate::device_sync::resolve_pairing(&args).await?;
            if payload.fingerprint.is_none() {
                return Err("Give the server's certificate fingerprint (a pairing link carries it, or run `burrata-daemon fingerprint` on the server).".into());
            }
            let downloads = kind == "downloads";
            let name = args["name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty() && name.len() <= 64)
                .unwrap_or("Home");
            target
                .pair_profile(
                    &payload.addresses,
                    &payload.code,
                    payload.fingerprint,
                    downloads.then_some(name),
                    downloads,
                )
                .await
        }
        _ => Err(format!("Unknown tool: {tool}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, String>>);
    impl CredentialStore for Memory {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, secret: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(key.into(), secret.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn profile_round_trips_without_the_token_and_forget_clears_both() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Memory::default());
        let mode = ServerLink::new(dir.path().to_path_buf(), secrets.clone());
        assert_eq!(mode.status_value()["paired"], false);
        let profile = Profile {
            address: "https://10.0.0.2:7878".into(),
            fingerprint: "SHA256:AA".into(),
            device_id: "dev1".into(),
            name: "Burrata desktop abc".into(),
            tier: "control".into(),
            enabled: true,
        };
        mode.save_profile(&profile).unwrap();
        secrets.set(&secret_name("dev1"), "brt_secret").unwrap();
        assert_eq!(mode.profile(), Some(profile));
        let on_disk = std::fs::read_to_string(dir.path().join(PROFILE_FILE)).unwrap();
        assert!(!on_disk.contains("brt_secret"));
        assert_eq!(mode.status_value()["enabled"], true);
        mode.forget().unwrap();
        assert_eq!(mode.status_value()["paired"], false);
        assert_eq!(secrets.get(&secret_name("dev1")).unwrap(), None);
    }

    #[tokio::test]
    async fn linked_call_allows_resolve_album_import_and_denies_unrelated_tools() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({
            "operationId": "00000000-0000-0000-0000-000000000000",
            "action": "importNow"
        });
        let allowed = linked_call(
            dir.path(),
            Arc::new(Memory::default()),
            "resolve_album_import",
            args.clone(),
        )
        .await;
        assert_eq!(allowed, Err("Pair a download server in Settings.".into()));
        for tool in [
            "get_download_operation",
            "retry_download_operation",
            "retry_download_import",
            "download_album",
            "link_server",
            "remote_set_enabled",
        ] {
            let denied =
                linked_call(dir.path(), Arc::new(Memory::default()), tool, args.clone()).await;
            assert_eq!(denied, Err("Unsupported download action".into()), "{tool}");
        }
    }
}
