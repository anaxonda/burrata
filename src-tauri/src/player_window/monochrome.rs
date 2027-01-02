//! What the player asks of the person's Monochrome check, which lives in this process. The
//! answers go to the player over the window's own connection: never to the page, never to a log.
use burrata_providers::{
    monochrome_playback::MonochromeAuthSource as _,
    monochrome_verification::{MonochromeVerification, VerificationAuthSource},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::Manager as _;

/// The same rules as in the app: when to ask the person, and what a refusal forgets.
pub(super) fn start(app: &tauri::AppHandle, check: Arc<MonochromeVerification>) {
    app.manage(Arc::new(VerificationAuthSource::new(
        check,
        Some(Arc::new(crate::monochrome_check::TauriCheckNotifier(
            app.clone(),
        ))),
    )));
}

pub(super) async fn answer(
    app: &tauri::AppHandle,
    kind: &str,
    payload: &Value,
) -> Result<Value, String> {
    let auth = app
        .try_state::<Arc<VerificationAuthSource>>()
        .ok_or("The Monochrome check is not ready")?
        .inner()
        .clone();
    lend(&auth, kind, payload).await
}

async fn lend(auth: &VerificationAuthSource, kind: &str, payload: &Value) -> Result<Value, String> {
    let unusable = || "The Monochrome check gave an unusable value".to_owned();
    Ok(match kind {
        "monochrome.auth" => match auth.current_auth().await.map_err(|_| unusable())? {
            Some(proof) => {
                let header = proof.authorization_header().map_err(|_| unusable())?;
                json!({
                    "apiToken": header.strip_prefix("Bearer ").ok_or_else(unusable)?,
                    "jwt": proof.turnstile_header().map_err(|_| unusable())?,
                    "origin": auth.endpoint(),
                })
            }
            None => Value::Null,
        },
        "monochrome.authRejected" => {
            auth.fresh_auth().await.map_err(|_| unusable())?;
            Value::Null
        }
        "monochrome.session" => match auth.current_session().await {
            Some(held) => json!({"session": held.session, "origin": held.origin}),
            None => Value::Null,
        },
        "monochrome.sessionRejected" => {
            let session = payload["session"].as_str().ok_or_else(unusable)?;
            auth.session_rejected(session).await;
            Value::Null
        }
        _ => return Err("This window cannot do that".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_player_gets_what_the_check_holds_and_a_refused_session_is_forgotten() {
        let check = Arc::new(MonochromeVerification::new());
        let auth = VerificationAuthSource::new(check.clone(), None);
        for kind in ["monochrome.auth", "monochrome.session"] {
            assert_eq!(lend(&auth, kind, &Value::Null).await, Ok(Value::Null));
        }
        check.store_session("made-up-session", None, None).unwrap();
        let lent = lend(&auth, "monochrome.session", &Value::Null)
            .await
            .unwrap();
        assert_eq!(lent["session"], "made-up-session");
        lend(
            &auth,
            "monochrome.sessionRejected",
            &json!({"session": "made-up-session"}),
        )
        .await
        .unwrap();
        assert_eq!(
            lend(&auth, "monochrome.session", &Value::Null).await,
            Ok(Value::Null)
        );
    }
}
