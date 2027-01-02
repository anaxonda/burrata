//! Sign-in in the thin window: the app's own login windows and capture steps. What they get is
//! handed to the player, which verifies and stores it; nothing is kept here.
//! A child of `managed_provider_session`, so that both use one copy of those steps.
use super::*;

/// The YouTube channel a captured sign-in belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Channel {
    pub id: String,
    pub name: String,
}

/// YouTube is confirmed twice, as in the app: the first time only shows the channel. Until the
/// second, the session stays here and nothing is sent to the player, so giving up leaves the
/// previous sign-in as it was.
#[derive(Default)]
struct ChannelCheck(Mutex<Option<(Captured, Channel)>>);

impl ChannelCheck {
    fn waiting(&self) -> Option<(Captured, Channel)> {
        self.0.lock().ok()?.clone()
    }

    fn show(&self, captured: Captured, channel: Channel) {
        if let Ok(mut waiting) = self.0.lock() {
            *waiting = Some((captured, channel));
        }
    }

    fn clear(&self) {
        if let Ok(mut waiting) = self.0.lock() {
            *waiting = None;
        }
    }

    /// The session to hand over, if it was not given up and `now` is still the channel shown.
    fn confirmed(&self, now: &Channel) -> Result<Captured, String> {
        let (captured, shown) = self
            .waiting()
            .ok_or("YouTube account confirmation was cancelled")?;
        if shown.id != now.id {
            self.clear();
            return Err(
                "The active YouTube account changed. Check the channel and confirm again.".into(),
            );
        }
        Ok(captured)
    }
}

/// Ask YouTube whose session this is. Nothing is stored.
async fn channel(captured: &Captured) -> Result<Channel, String> {
    use burrata_provider_session::keeper::{youtube_credential, Verifier as _, VerifyError};
    use burrata_provider_session::traits::{CapturedLogin, Provider};
    let credential = youtube_credential(&CapturedLogin {
        provider: Provider::Youtube,
        cookie_header: SecretString(captured.cookie_header.clone()),
        page_context: captured.page_context.clone(),
    })
    .map_err(|_| "Could not prepare YouTube session verification")?;
    let http = burrata_service::session_http::ReqwestHttp::new()
        .map_err(|_| "Provider verification is unavailable")?;
    let verified = HttpVerifier::with_system_clock(Arc::new(http))
        .verify(Provider::Youtube, &credential)
        .await
        .map_err(|error| match error {
            VerifyError::Rejected => {
                "YouTube did not accept this session. Sign in to YouTube again."
            }
            VerifyError::Unavailable(_) => {
                "Could not reach YouTube to check the session. Try again shortly."
            }
        })?
        .identity_json();
    let id = verified["accountId"]
        .as_str()
        .filter(|id| valid_youtube_channel_id(id))
        .ok_or("YouTube did not return a verified channel identity")?;
    let name = verified["displayName"]
        .as_str()
        .filter(|name| {
            !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
        })
        .ok_or("YouTube did not return a verified account name")?;
    Ok(Channel {
        id: id.to_owned(),
        name: name.to_owned(),
    })
}

/// A captured sign-in on its way to the player's `import_provider_session`.
#[derive(Clone)]
pub(crate) struct Captured {
    pub cookie_header: String,
    pub page_context: Option<String>,
}

pub(crate) struct SignIn {
    app: AppHandle,
    data_dir: PathBuf,
    /// Moves when a sign-in is abandoned, so that a step still running gives up.
    generation: AtomicU64,
    pairing: Mutex<Option<YoutubeHandoffPairing>>,
    /// Kept for a second try after the player could not take it: the page is blanked by then.
    spotify: Mutex<Option<SecretString>>,
    youtube: ChannelCheck,
}

impl SignIn {
    pub(crate) fn new(app: AppHandle, data_dir: PathBuf) -> Self {
        Self {
            app,
            data_dir,
            generation: AtomicU64::new(0),
            pairing: Mutex::new(None),
            spotify: Mutex::new(None),
            youtube: ChannelCheck::default(),
        }
    }

    /// As in the app: Windows has no isolated sign-in window.
    pub(crate) fn available() -> bool {
        cfg!(any(target_os = "linux", target_os = "macos"))
    }

    fn window(&self, provider: &str) -> Option<WebviewWindow> {
        self.app.get_webview_window(login_window(provider).ok()?.0)
    }

    pub(crate) fn is_open(&self, provider: &str) -> bool {
        self.window(provider).is_some()
    }

    pub(crate) fn open(&self, provider: &str) -> Result<(), String> {
        if !Self::available() {
            return Err("This system has no isolated sign-in window".into());
        }
        let window = match self.window(provider) {
            Some(window) => window,
            None => {
                self.generation.fetch_add(1, Ordering::SeqCst);
                if provider == "youtube" {
                    self.youtube.clear();
                }
                open_login_window(&self.app, &self.data_dir, provider)?
            }
        };
        ManagedProviderSession::show_login_window(&window)
    }

    /// The player's status as the page expects it from the app while a window is open.
    pub(crate) fn describe(&self, status: &mut Value) {
        if !Self::available() {
            return;
        }
        status["nativeLoginAvailable"] = true.into();
        status["transport"] = "native-webview-http".into();
        for provider in ["spotify", "youtube"] {
            if self.is_open(provider) {
                status["mode"] = format!("native-login:{provider}").into();
                status["running"] = true.into();
                status["message"] = if provider == "spotify" {
                    "Finish signing in, then confirm the Spotify account to enable read-only access."
                } else {
                    "Finish signing in to YouTube, then check the account and confirm the displayed channel."
                }
                .into();
            }
        }
        if let Some((_, shown)) = self.youtube.waiting().filter(|_| self.is_open("youtube")) {
            status["mode"] = "native-awaiting-youtube-confirmation".into();
            status["pendingYoutubeAccountId"] = shown.id.into();
            status["pendingYoutubeDisplayName"] = shown.name.into();
            status["message"] = "YouTube verified a channel. Review the displayed name and channel ID, then confirm to enable read-only access.".into();
        }
        if let Some(window) = self.window("youtube") {
            status["youtubeLoginPage"] = window
                .url()
                .map(|url| youtube_login_page_classification(&url).to_owned())
                .unwrap_or_else(|_| "unavailable".into())
                .into();
        }
    }

    pub(crate) fn close(&self, provider: &str) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if provider == "spotify" {
            if let Ok(mut cookie) = self.spotify.lock() {
                *cookie = None;
            }
        }
        if provider == "youtube" {
            self.youtube.clear();
        }
        if let Some(window) = self.window(provider) {
            let _ = window.clear_all_browsing_data();
            let _ = window.close();
        }
    }

    pub(crate) async fn return_to_music(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let window = self
                .window("youtube")
                .ok_or("Open the isolated YouTube sign-in window first")?;
            let url = window
                .url()
                .map_err(|_| "Could not verify the YouTube sign-in page")?;
            if valid_youtube_music_page_url(&url) {
                return Ok(());
            }
            validate_youtube_login_return(&url, true)?;
            drop(native_youtube_cookie(window.clone()).await?);
            let music = url::Url::parse("https://music.youtube.com/")
                .expect("fixed YouTube Music origin is valid");
            window
                .navigate(music)
                .map_err(|_| "Could not return the owned YouTube window to Music".into())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(
                "Returning from Google sign-in is supported only in the Linux native session"
                    .into(),
            )
        }
    }

    /// The owner pressed Confirm. The session to hand to the player, or `None` when there is
    /// another step: back to YouTube Music, or the channel to look at first.
    pub(crate) async fn confirm(&self, provider: &str) -> Result<Option<Captured>, String> {
        if provider != "youtube" {
            return self.capture(provider).await;
        }
        if let Some((captured, _)) = self.youtube.waiting() {
            let now = channel(&captured).await?;
            return self.youtube.confirmed(&now).map(Some);
        }
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some(captured) = self.capture(provider).await? {
            let found = channel(&captured).await?;
            if self.generation.load(Ordering::SeqCst) != generation {
                return Err("YouTube account confirmation was cancelled".into());
            }
            self.youtube.show(captured, found);
        }
        Ok(None)
    }

    /// What the open window holds. `None` when it only went back to YouTube Music.
    async fn capture(&self, provider: &str) -> Result<Option<Captured>, String> {
        let generation = self.generation.load(Ordering::SeqCst);
        let window = self
            .window(provider)
            .ok_or("Open the isolated sign-in window first")?;
        if provider == "spotify" {
            let kept = self
                .spotify
                .lock()
                .map_err(|_| "Spotify confirmation is unavailable")?
                .clone();
            let cookie = match kept {
                Some(cookie) => cookie,
                None => {
                    let mut cookies = native_login_cookies(window.clone()).await?;
                    let captured = spotify_cookie_header(&cookies).map(SecretString);
                    for (_, value) in &mut cookies {
                        overwrite_string(value);
                    }
                    let captured = captured?;
                    *self
                        .spotify
                        .lock()
                        .map_err(|_| "Spotify confirmation is unavailable")? =
                        Some(captured.clone());
                    captured
                }
            };
            blank_native_spotify_login_page(&window, &self.generation, generation).await?;
            return Ok(Some(Captured {
                cookie_header: cookie.0.clone(),
                page_context: None,
            }));
        }
        #[cfg(target_os = "linux")]
        let page_context = {
            let url = window
                .url()
                .map_err(|_| "Could not verify the YouTube sign-in page")?;
            if youtube_confirm_requires_music_return(&url)? {
                self.return_to_music().await?;
                return Ok(None);
            }
            Some(
                native_youtube_page_context(&window, &self.generation, generation)
                    .await?
                    .0,
            )
        };
        #[cfg(not(target_os = "linux"))]
        let page_context = None;
        let cookie = native_youtube_cookie(window).await?;
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err("YouTube account confirmation was cancelled".into());
        }
        Ok(Some(Captured {
            cookie_header: cookie.0.clone(),
            page_context,
        }))
    }

    pub(crate) fn pairing_code(&self, base_url: &str) -> Result<YoutubeHandoffPairingCode, String> {
        let (pairing, code) = new_handoff_pairing(base_url)?;
        *self
            .pairing
            .lock()
            .map_err(|_| "YouTube session pairing is unavailable")? = Some(pairing);
        Ok(code)
    }

    /// The extension's session, if it carries the code made here.
    pub(crate) fn accept_handoff(
        &self,
        pairing_code: &str,
        value: Value,
    ) -> Result<Captured, String> {
        handed_over(&self.pairing, pairing_code, value)
    }
}

/// The code is checked and used up before the session is looked at.
fn handed_over(
    pairing: &Mutex<Option<YoutubeHandoffPairing>>,
    pairing_code: &str,
    value: Value,
) -> Result<Captured, String> {
    take_handoff_pairing(pairing, pairing_code)?;
    let session: YoutubeSession = serde_json::from_value(value)
        .map_err(|_| "YouTube session handoff is malformed".to_owned())?;
    valid_youtube_session(&session)?;
    let page_context = session.page_context_captured.then(|| {
        serde_json::json!({
            "visitorData": session.visitor_data,
            "dataSyncId": session.data_sync_id,
            "authUser": session.auth_user,
        })
        .to_string()
    });
    Ok(Captured {
        cookie_header: session.cookie_header.clone(),
        page_context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Captured {
        Captured {
            cookie_header: "fake".into(),
            page_context: None,
        }
    }

    fn channel(id: &str) -> Channel {
        Channel {
            id: id.into(),
            name: "Example".into(),
        }
    }

    #[test]
    fn a_session_is_handed_over_only_after_the_shown_channel_is_confirmed() {
        let check = ChannelCheck::default();
        assert!(check.confirmed(&channel("a")).is_err());
        check.show(session(), channel("a"));
        assert_eq!(check.waiting().unwrap().1, channel("a"));
        assert_eq!(
            check.confirmed(&channel("a")).unwrap().cookie_header,
            "fake"
        );
    }

    #[test]
    fn giving_up_or_another_channel_hands_nothing_over() {
        let check = ChannelCheck::default();
        check.show(session(), channel("a"));
        check.clear();
        assert!(check.confirmed(&channel("a")).is_err());
        check.show(session(), channel("a"));
        assert!(check.confirmed(&channel("b")).is_err());
        assert!(check.waiting().is_none());
    }

    /// The window sends nothing to the player unless this answers with a session.
    #[test]
    fn a_wrong_expired_or_used_code_hands_nothing_over() {
        let value = serde_json::json!({
            "origin": "https://music.youtube.com",
            "cookieHeader": "__Secure-1PAPISID=fake-value-123456",
            "accountId": "UC12345678901234567890",
            "displayName": "Fixture",
            "clientName": "WEB_REMIX",
            "clientVersion": "1.0",
            "apiKey": "",
            "visitorData": "",
            "authUser": "0",
            "hl": "en",
            "gl": "US",
        });
        let (made, code) = new_handoff_pairing("http://127.0.0.1:4100/").unwrap();
        let pairing = Mutex::new(Some(made.clone()));
        let wrong = format!("4100-{}", "0".repeat(32));
        assert!(handed_over(&pairing, &wrong, value.clone()).is_err());
        assert!(handed_over(&pairing, &code.code, value.clone()).is_ok());
        assert!(handed_over(&pairing, &code.code, value.clone()).is_err());
        let expired = Mutex::new(Some(YoutubeHandoffPairing {
            expires_at: Instant::now(),
            ..made
        }));
        assert!(handed_over(&expired, &code.code, value).is_err());
        assert!(expired.lock().unwrap().is_none());
    }
}
