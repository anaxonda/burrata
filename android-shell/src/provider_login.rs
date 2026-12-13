//! The Android `LoginSurface`: the Kotlin `ProviderLogin` object opens a WebView sign-in window
//! and Rust polls it for the captured cookies. Strings cross the boundary and nothing else. The
//! crate re-validates the cookie header and page context it receives.
use burrata_provider_session::traits::{CancelToken, CapturedLogin, LoginError, LoginSurface, Provider};
use burrata_provider_session::{
    SecretString, SPOTIFY_COOKIE_ORIGINS, SPOTIFY_NAVIGATION_HOSTS, YOUTUBE_COOKIE_ORIGINS,
    YOUTUBE_NAVIGATION_HOSTS, YOUTUBE_PAGE_CONTEXT_MAX_BYTES, YOUTUBE_PAGE_CONTEXT_SCRIPT,
};
use std::time::{Duration, Instant};

const CLASS: &str = "org.burrata.discovery.ProviderLogin";
const SIG_STR2: &str = "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
const SIG_STR1: &str = "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;";
const POLL_EVERY: Duration = Duration::from_millis(400);
const SIGN_IN_LIMIT: Duration = Duration::from_secs(15 * 60);

pub struct AndroidLoginSurface;

#[cfg(target_os = "android")]
fn call(method: &str, sig: &str, args: &[&str]) -> Result<String, String> {
    crate::storage::call_class(CLASS, method, sig, args)
}

#[cfg(not(target_os = "android"))]
fn call(_: &str, _: &str, _: &[&str]) -> Result<String, String> {
    Err("provider sign-in needs Android".into())
}

fn config(provider: Provider) -> String {
    let (start, hosts, origins, script) = match provider {
        Provider::Spotify => (
            "https://accounts.spotify.com/en/login",
            SPOTIFY_NAVIGATION_HOSTS,
            SPOTIFY_COOKIE_ORIGINS,
            None,
        ),
        Provider::Youtube => (
            "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com",
            YOUTUBE_NAVIGATION_HOSTS,
            YOUTUBE_COOKIE_ORIGINS,
            Some(YOUTUBE_PAGE_CONTEXT_SCRIPT),
        ),
    };
    serde_json::json!({
        "startUrl": start,
        "hosts": hosts,
        "cookieOrigins": origins,
        "pageContextScript": script,
    })
    .to_string()
}

/// Reads one polled result: `None` while pending.
fn parse(provider: Provider, text: &str) -> Option<Result<CapturedLogin, LoginError>> {
    if text.is_empty() {
        return None;
    }
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Some(Err(LoginError::Failed("Sign-in returned an unreadable result".into()))),
    };
    if let Some(error) = value.get("error").and_then(|e| e.as_str()) {
        return Some(Err(match error {
            "cancelled" => LoginError::Cancelled,
            "blocked" => LoginError::Blocked("The sign-in page is not allowed".into()),
            other => LoginError::Failed(other.chars().take(80).collect()),
        }));
    }
    let header = value
        .get("cookieHeader")
        .and_then(|h| h.as_str())
        .unwrap_or_default()
        .to_owned();
    let page_context = value
        .get("pageContext")
        .and_then(|c| c.as_str())
        .filter(|c| c.len() <= YOUTUBE_PAGE_CONTEXT_MAX_BYTES)
        .map(str::to_owned);
    Some(Ok(CapturedLogin {
        provider,
        cookie_header: SecretString(header),
        page_context,
    }))
}

#[async_trait::async_trait]
impl LoginSurface for AndroidLoginSurface {
    fn available(&self, _provider: Provider) -> bool {
        cfg!(target_os = "android")
    }

    async fn sign_in(&self, provider: Provider, cancel: CancelToken) -> Result<CapturedLogin, LoginError> {
        let id = format!("{}-{}", provider.as_str(), std::process::id() as u64 ^ now_nanos());
        let cfg = config(provider);
        let started = call_blocking("start", SIG_STR2, vec![id.clone(), cfg]).await;
        started.map_err(LoginError::Failed)?;
        let begun = Instant::now();
        loop {
            if cancel.is_cancelled() {
                let _ = call_blocking("cancel", SIG_STR1, vec![id.clone()]).await;
                return Err(LoginError::Cancelled);
            }
            if begun.elapsed() > SIGN_IN_LIMIT {
                let _ = call_blocking("cancel", SIG_STR1, vec![id.clone()]).await;
                return Err(LoginError::TimedOut);
            }
            let polled = call_blocking("poll", SIG_STR1, vec![id.clone()])
                .await
                .map_err(LoginError::Failed)?;
            if let Some(done) = parse(provider, &polled) {
                return done;
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    }

    async fn close(&self, provider: Provider) {
        let _ = provider;
    }
}

fn now_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0)
}

async fn call_blocking(method: &'static str, sig: &'static str, args: Vec<String>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        call(method, sig, &refs)
    })
    .await
    .map_err(|_| "sign-in task failed".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_results_wait_and_errors_map() {
        assert!(parse(Provider::Spotify, "").is_none());
        assert!(matches!(parse(Provider::Spotify, r#"{"error":"cancelled"}"#), Some(Err(LoginError::Cancelled))));
        assert!(matches!(parse(Provider::Spotify, r#"{"error":"blocked"}"#), Some(Err(LoginError::Blocked(_)))));
        assert!(matches!(parse(Provider::Spotify, "{nope"), Some(Err(LoginError::Failed(_)))));
    }

    #[test]
    fn a_capture_carries_the_cookie_header_and_a_bounded_page_context() {
        let ok = parse(Provider::Youtube, r#"{"cookieHeader":"SAPISID=x","pageContext":"{}"}"#).unwrap().unwrap();
        assert_eq!(ok.cookie_header.0, "SAPISID=x");
        assert_eq!(ok.page_context.as_deref(), Some("{}"));
        let big = format!(r#"{{"cookieHeader":"a=b","pageContext":"{}"}}"#, "x".repeat(3000));
        assert!(parse(Provider::Youtube, &big).unwrap().unwrap().page_context.is_none());
    }

    #[test]
    fn the_start_config_uses_the_crates_allow_lists() {
        let cfg: serde_json::Value = serde_json::from_str(&config(Provider::Youtube)).unwrap();
        assert!(cfg["hosts"].as_array().unwrap().iter().any(|h| h == "music.youtube.com"));
        assert!(cfg["pageContextScript"].as_str().unwrap().contains("VISITOR_DATA"));
        let spotify: serde_json::Value = serde_json::from_str(&config(Provider::Spotify)).unwrap();
        assert!(spotify["pageContextScript"].is_null());
    }
}
