//! Monochrome on a player behind a window. The person's check and what it earned stay in the
//! window's process; the player asks for them when it needs them, keeps nothing and never
//! writes them anywhere. With no window the answer is "none", and the next source plays.
use burrata_providers::{
    monochrome_playback::{AuthSourceFailure, MonochromeAuthSource, PlaybackSession},
    monochrome_resolver::AuthConfig,
};
use burrata_service::handlers::window::WindowBridgeHost;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// The window answers from memory and one small file; longer means it is stuck.
const ANSWER: Duration = Duration::from_secs(3);

pub(crate) struct WindowAuth {
    window: Arc<dyn WindowBridgeHost>,
    /// Learned with the last proof; asked for apart from it.
    origin: Mutex<Option<String>>,
}

impl WindowAuth {
    pub(crate) fn new(window: Arc<dyn WindowBridgeHost>) -> Self {
        Self {
            window,
            origin: Mutex::new(None),
        }
    }

    async fn ask(&self, kind: &str, payload: Value) -> Option<Value> {
        self.window
            .ask_app(kind, payload, ANSWER)
            .await
            .ok()
            .filter(|answer| !answer.is_null())
    }
}

#[async_trait::async_trait]
impl MonochromeAuthSource for WindowAuth {
    async fn current_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
        let answer = self.ask("monochrome.auth", Value::Null).await;
        let text = |key: &str| {
            answer
                .as_ref()
                .and_then(|answer| answer[key].as_str())
                .map(str::to_owned)
        };
        if let Ok(mut origin) = self.origin.lock() {
            *origin = text("origin");
        }
        Ok(text("apiToken").map(|token| AuthConfig::new(token, text("jwt"))))
    }

    async fn fresh_auth(&self) -> Result<Option<AuthConfig>, AuthSourceFailure> {
        self.ask("monochrome.authRejected", Value::Null).await;
        Ok(None)
    }

    fn endpoint(&self) -> Option<String> {
        self.origin.lock().ok()?.clone()
    }

    async fn current_session(&self) -> Option<PlaybackSession> {
        let answer = self.ask("monochrome.session", Value::Null).await?;
        Some(PlaybackSession {
            session: answer["session"].as_str()?.to_owned(),
            origin: answer["origin"].as_str()?.to_owned(),
        })
    }

    async fn session_rejected(&self, session: &str) {
        self.ask("monochrome.sessionRejected", json!({"session": session}))
            .await;
    }
}
