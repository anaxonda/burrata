//! Spotify and YouTube sign-ins for device sync on hosts that keep them with the shared
//! `SessionKeeper` (the headless server and Android). Jellyfin and Navidrome stay with
//! `MediaServerSignIns`; this wraps it.
use super::connections::{ConnItem, SignInHost};
use crate::media_server::MediaServerSignIns;
use burrata_provider_session::keeper::{KeeperError, SessionKeeper};
use burrata_provider_session::traits::Provider;
use burrata_provider_session::SecretString;
use std::sync::Arc;

pub struct SessionSignIns {
    pub servers: MediaServerSignIns,
    pub keeper: Arc<SessionKeeper>,
}

const SESSION_PROVIDERS: [Provider; 2] = [Provider::Spotify, Provider::Youtube];

/// Runs a short future to completion from a synchronous caller without depending on which
/// kind of runtime that caller is inside.
fn run_blocking<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .map(|runtime| runtime.block_on(future))
    })
    .join()
    .ok()
    .flatten()
}

pub fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Spotify => "Spotify",
        Provider::Youtube => "YouTube",
    }
}

/// The sentence a person sees when a session could not be kept.
pub fn keeper_error_text(provider: Provider, error: &KeeperError) -> String {
    let name = provider_label(provider);
    match error {
        KeeperError::Rejected => {
            format!("{name} did not accept the session. Sign in to {name} on this device.")
        }
        KeeperError::Unavailable(_) => {
            format!("Could not reach {name} to check the session. Try again shortly.")
        }
        KeeperError::Malformed => format!("The {name} session was not in a usable form."),
        other => other.to_string(),
    }
}

impl SignInHost for SessionSignIns {
    fn export(&self) -> Vec<ConnItem> {
        let mut items = self.servers.export();
        for provider in SESSION_PROVIDERS {
            let keeper = self.keeper.clone();
            let found = run_blocking(async move { keeper.export_for_sync(provider).await })
                .and_then(Result::ok)
                .flatten();
            if let Some((secret, account)) = found {
                items.push(ConnItem {
                    provider: provider.as_str().into(),
                    secret: secret.0.clone(),
                    settings: serde_json::json!({"accountId": account}),
                });
            }
        }
        items
    }

    fn has(&self, provider: &str) -> bool {
        match Provider::parse(provider) {
            Some(provider) => self.keeper.account(provider).ok().flatten().is_some(),
            None => self.servers.has(provider),
        }
    }

    fn store(&self, item: ConnItem) -> crate::BoxFuture<'_, Result<(), String>> {
        let Some(provider) = Provider::parse(&item.provider) else {
            return self.servers.store(item);
        };
        Box::pin(async move {
            self.keeper
                .import_from_sync(provider, SecretString(item.secret.clone()))
                .await
                .map(|_| ())
                .map_err(|error| keeper_error_text(provider, &error))
        })
    }
}
