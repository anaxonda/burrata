//! Sign-in in the thin window: the app's own login windows and capture steps. What they get is
//! handed to the player, which verifies and stores it; nothing is kept here.
//! A child of `managed_provider_session`, so that both use one copy of those steps.
use super::*;

/// A captured sign-in on its way to the player's `import_provider_session`.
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
}

impl SignIn {
    pub(crate) fn new(app: AppHandle, data_dir: PathBuf) -> Self {
        Self {
            app,
            data_dir,
            generation: AtomicU64::new(0),
            pairing: Mutex::new(None),
            spotify: Mutex::new(None),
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
            }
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

    /// What the open window holds, once the owner says they have signed in. `None` when it only
    /// went back to YouTube Music and must be confirmed again.
    pub(crate) async fn capture(&self, provider: &str) -> Result<Option<Captured>, String> {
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
        take_handoff_pairing(&self.pairing, pairing_code)?;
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
}
