//! The sign-in subset every platform shares: sign in through the platform's login surface,
//! verify who the session belongs to, keep it, and export or import it for device sync.
//! Platform code supplies the three traits in `traits` plus a `Verifier`; nothing here knows
//! about a keyring, a WebView or a socket. See `docs/specs/provider-sessions.md`.
use crate::traits::{
    CancelToken, CredentialKey, CredentialStore, LoginError, LoginSurface, Provider,
    SessionStateStore, StoreError,
};
use crate::validate::{
    valid_spotify_cookie_header, valid_youtube_channel_id, valid_youtube_session, ConfirmedAccount,
    PersistedSession, SecretBytes, SecretString, YoutubeSession,
};
use std::sync::{Arc, Mutex};

/// Asks the provider who a credential belongs to. Spotify: the cookie header (exchanged for a
/// web-player token, then the profile id). YouTube: the session JSON (one authorised account
/// call returning the channel id). The result carries an account id, never a printed credential.
#[async_trait::async_trait]
pub trait Verifier: Send + Sync {
    async fn verify(
        &self,
        provider: Provider,
        credential: &SecretString,
    ) -> Result<Verified, VerifyError>;
}

/// The account a credential belongs to and, for YouTube, the credential with the client context
/// the provider's page supplied (that is what is kept).
pub struct Verified {
    pub account_id: String,
    pub credential: Option<SecretString>,
}

impl Verified {
    /// The identity both desktop and daemon report: `accountId`, `displayName` and, for YouTube,
    /// the client context the page supplied. Never the cookie header.
    pub fn identity_json(&self) -> serde_json::Value {
        let Some(session) = &self.credential else {
            return serde_json::json!({"accountId": self.account_id, "displayName": self.account_id});
        };
        let full: serde_json::Value = serde_json::from_str(&session.0).unwrap_or_default();
        let mut out = serde_json::Map::new();
        for key in [
            "accountId",
            "displayName",
            "clientName",
            "clientVersion",
            "apiKey",
            "visitorData",
            "dataSyncId",
            "authUser",
            "hl",
            "gl",
        ] {
            if let Some(value) = full.get(key) {
                out.insert(key.to_owned(), value.clone());
            }
        }
        serde_json::Value::Object(out)
    }

    pub fn account(account_id: impl Into<String>) -> Self {
        Self {
            account_id: account_id.into(),
            credential: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    /// The provider refused the session (expired, revoked, anonymous).
    Rejected,
    /// Could not reach the provider; the session may still be good.
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeeperError {
    NoLoginSurface,
    Login(LoginError),
    /// The credential is not shaped like a session for this provider.
    Malformed,
    /// The provider did not accept the session; nothing was stored or changed.
    Rejected,
    Unavailable(String),
    /// The platform withdrew the sign-in (cancelled or superseded) before it was stored.
    Cancelled,
    Store(StoreError),
}

impl std::fmt::Display for KeeperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeeperError::NoLoginSurface => {
                f.write_str("Signing in is not available on this device")
            }
            KeeperError::Login(error) => write!(f, "Sign-in did not finish: {error:?}"),
            KeeperError::Malformed => f.write_str("The session is not in a usable form"),
            KeeperError::Rejected => f.write_str("The provider did not accept this session"),
            KeeperError::Unavailable(reason) => write!(f, "Could not check the session: {reason}"),
            KeeperError::Cancelled => f.write_str("The sign-in was cancelled"),
            KeeperError::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for KeeperError {}

impl From<StoreError> for KeeperError {
    fn from(error: StoreError) -> Self {
        KeeperError::Store(error)
    }
}

impl From<VerifyError> for KeeperError {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::Rejected => KeeperError::Rejected,
            VerifyError::Unavailable(reason) => KeeperError::Unavailable(reason),
        }
    }
}

pub struct SessionKeeper {
    credentials: Arc<dyn CredentialStore>,
    state: Arc<dyn SessionStateStore>,
    surface: Option<Arc<dyn LoginSurface>>,
    verifier: Arc<dyn Verifier>,
    /// One writer of the persisted state at a time.
    write: Mutex<()>,
}

/// What a kept session reports: the account only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptAccount {
    pub provider: Provider,
    pub account_id: String,
}

impl SessionKeeper {
    pub fn new(
        credentials: Arc<dyn CredentialStore>,
        state: Arc<dyn SessionStateStore>,
        surface: Option<Arc<dyn LoginSurface>>,
        verifier: Arc<dyn Verifier>,
    ) -> Self {
        Self {
            credentials,
            state,
            surface,
            verifier,
            write: Mutex::new(()),
        }
    }

    /// Sign in through the platform surface, verify, and keep.
    pub async fn sign_in(
        &self,
        provider: Provider,
        cancel: CancelToken,
    ) -> Result<KeptAccount, KeeperError> {
        let surface = self.surface.as_ref().ok_or(KeeperError::NoLoginSurface)?;
        if !surface.available(provider) {
            return Err(KeeperError::NoLoginSurface);
        }
        let captured = surface
            .sign_in(provider, cancel)
            .await
            .map_err(KeeperError::Login);
        surface.close(provider).await;
        self.keep_captured(provider, captured?).await
    }

    /// A login captured by something other than a window (a browser extension, the headless
    /// import tool): shape-checked, verified and kept exactly like a signed-in window's.
    pub async fn keep_captured(
        &self,
        provider: Provider,
        captured: crate::traits::CapturedLogin,
    ) -> Result<KeptAccount, KeeperError> {
        if captured.provider != provider {
            return Err(KeeperError::Malformed);
        }
        let credential = match provider {
            Provider::Spotify => {
                if !valid_spotify_cookie_header(&captured.cookie_header.0) {
                    return Err(KeeperError::Malformed);
                }
                SecretString(captured.cookie_header.0.clone())
            }
            Provider::Youtube => youtube_credential(&captured)?,
        };
        self.verify_and_keep(provider, credential).await
    }

    /// Check a credential with the provider and keep it only if it is accepted. On any failure
    /// the existing session is left exactly as it was.
    pub async fn verify_and_keep(
        &self,
        provider: Provider,
        credential: SecretString,
    ) -> Result<KeptAccount, KeeperError> {
        self.verify_and_keep_guarded(provider, credential, &|| true)
            .await
    }

    /// Like `verify_and_keep`, but `still_current` is asked after the provider has answered and
    /// before anything is written; if it says no (the platform's sign-in generation moved on, the
    /// user cancelled) nothing is stored and `Cancelled` is returned.
    pub async fn verify_and_keep_guarded(
        &self,
        provider: Provider,
        credential: SecretString,
        still_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<KeptAccount, KeeperError> {
        check_shape(provider, &credential)?;
        let verified = self.verifier.verify(provider, &credential).await?;
        if !still_current() {
            return Err(KeeperError::Cancelled);
        }
        let account_id = verified.account_id;
        let credential = verified.credential.unwrap_or(credential);
        if !account_id_valid(provider, &account_id) {
            return Err(KeeperError::Rejected);
        }
        let credential = with_verified_account(provider, credential, &account_id)?;
        self.keep(provider, &credential, &account_id).await?;
        Ok(KeptAccount {
            provider,
            account_id,
        })
    }

    /// The sealed credential and its account for sending to another of the owner's devices, or
    /// `None` when there is no session for this provider.
    pub async fn export_for_sync(
        &self,
        provider: Provider,
    ) -> Result<Option<(SecretString, String)>, KeeperError> {
        let Some(state) = self.state.load()? else {
            return Ok(None);
        };
        let Some(account) = state.accounts.get(provider.as_str()) else {
            return Ok(None);
        };
        let key = key_for(provider, &state, &account.account_id)?;
        let Some(bytes) = self.credentials.load(&key).await? else {
            return Ok(None);
        };
        let text = String::from_utf8(bytes.0.clone()).map_err(|_| StoreError::Corrupt)?;
        Ok(Some((SecretString(text), account.account_id.clone())))
    }

    /// A session received from another device. It is verified before it is kept; if the
    /// provider rejects it the existing session is untouched and the caller asks the owner
    /// to sign in on this device.
    pub async fn import_from_sync(
        &self,
        provider: Provider,
        credential: SecretString,
    ) -> Result<KeptAccount, KeeperError> {
        self.verify_and_keep(provider, credential).await
    }

    /// The confirmed account for a provider, if one is kept.
    pub fn account(&self, provider: Provider) -> Result<Option<String>, KeeperError> {
        Ok(self.state.load()?.and_then(|state| {
            state
                .accounts
                .get(provider.as_str())
                .map(|a| a.account_id.clone())
        }))
    }

    /// Changes whenever any provider session is kept again or signed out: work started under an
    /// older value must not be applied after it.
    /// Whether YouTube refused the kept session, until the next sign-in.
    pub fn youtube_reconnect_required(&self) -> bool {
        self.state
            .load()
            .ok()
            .flatten()
            .is_some_and(|state| state.youtube_reconnect_required)
    }

    /// Note that YouTube refused the session of `revision`. A request that was made before a
    /// newer sign-in says nothing about that one.
    pub fn require_youtube_reconnect(&self, revision: u64) -> Result<(), KeeperError> {
        let _guard = self.write.lock().map_err(|_| StoreError::Corrupt)?;
        if self.revision() != revision {
            return Ok(());
        }
        if let Some(mut state) = self.state.load()? {
            if state.accounts.contains_key("youtube") && !state.youtube_reconnect_required {
                state.youtube_reconnect_required = true;
                self.state.save(&state)?;
            }
        }
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.state.load().ok().flatten().map_or(0, |state| {
            state.accounts.values().map(|a| a.revision).sum::<u64>()
                + state.accounts.len() as u64 * 1_000_000
        })
    }

    /// Forget the session for a provider (the credential and the confirmed account).
    pub async fn sign_out(&self, provider: Provider) -> Result<(), KeeperError> {
        let Some(mut state) = self.state.load()? else {
            return Ok(());
        };
        if let Some(account) = state.accounts.get(provider.as_str()) {
            let key = key_for(provider, &state, &account.account_id)?;
            self.credentials.delete(&key).await?;
        }
        let _guard = self.write.lock().map_err(|_| StoreError::Corrupt)?;
        state.accounts.remove(provider.as_str());
        self.state.save(&state)?;
        Ok(())
    }

    async fn keep(
        &self,
        provider: Provider,
        credential: &SecretString,
        account_id: &str,
    ) -> Result<(), KeeperError> {
        let mut state = match self.state.load()? {
            Some(state) => state,
            None => PersistedSession {
                session_id: new_session_id(),
                accounts: Default::default(),
                background_opt_in: false,
                native_transport_opt_in: false,
                native_stopped: false,
                youtube_reconnect_required: false,
            },
        };
        let previous = state.accounts.get(provider.as_str()).cloned();
        let key = key_for(provider, &state, account_id)?;
        self.credentials
            .save(&key, SecretBytes(credential.0.clone().into_bytes()))
            .await?;
        let _guard = self.write.lock().map_err(|_| StoreError::Corrupt)?;
        let revision = previous.as_ref().map_or(1, |p| p.revision + 1);
        state.accounts.insert(
            provider.as_str().to_owned(),
            ConfirmedAccount {
                account_id: account_id.to_owned(),
                revision,
            },
        );
        if provider == Provider::Youtube {
            state.youtube_reconnect_required = false;
        }
        self.state.save(&state)?;
        drop(_guard);
        // A different Spotify account leaves the earlier account's credential behind: remove it.
        if let (Provider::Spotify, Some(old)) = (provider, previous) {
            if old.account_id != account_id {
                if let Ok(old_key) = CredentialKey::spotify(&old.account_id) {
                    let _ = self.credentials.delete(&old_key).await;
                }
            }
        }
        Ok(())
    }
}

fn key_for(
    provider: Provider,
    state: &PersistedSession,
    account_id: &str,
) -> Result<CredentialKey, StoreError> {
    match provider {
        Provider::Spotify => CredentialKey::spotify(account_id),
        Provider::Youtube => CredentialKey::youtube(&state.session_id),
    }
}

fn account_id_valid(provider: Provider, id: &str) -> bool {
    match provider {
        Provider::Spotify => {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        }
        Provider::Youtube => valid_youtube_channel_id(id),
    }
}

fn check_shape(provider: Provider, credential: &SecretString) -> Result<(), KeeperError> {
    match provider {
        Provider::Spotify => valid_spotify_cookie_header(&credential.0)
            .then_some(())
            .ok_or(KeeperError::Malformed),
        Provider::Youtube => {
            let session: YoutubeSession =
                serde_json::from_str(&credential.0).map_err(|_| KeeperError::Malformed)?;
            valid_youtube_session(&session).map_err(|_| KeeperError::Malformed)
        }
    }
}

/// A YouTube login becomes the session JSON the verifier and the sync format use: the
/// captured cookies plus the page context, with the identity left pending until verified.
pub fn youtube_credential(
    captured: &crate::traits::CapturedLogin,
) -> Result<SecretString, KeeperError> {
    let context = match &captured.page_context {
        Some(raw) => Some(
            crate::validate::parse_youtube_page_context(raw).map_err(|_| KeeperError::Malformed)?,
        ),
        None => None,
    };
    let session = YoutubeSession {
        origin: "https://music.youtube.com".into(),
        cookie_header: captured.cookie_header.0.clone(),
        account_id: "@pending".into(),
        display_name: "YouTube account".into(),
        client_name: "WEB".into(),
        client_version: "0.0".into(),
        api_key: String::new(),
        visitor_data: context
            .as_ref()
            .map(|c| c.visitor_data.clone())
            .unwrap_or_default(),
        data_sync_id: context.as_ref().and_then(|c| c.data_sync_id.clone()),
        auth_user: context
            .as_ref()
            .map(|c| c.auth_user.clone())
            .unwrap_or_else(|| "0".into()),
        page_context_captured: context.is_some(),
        hl: "en".into(),
        gl: "US".into(),
    };
    Ok(SecretString(
        serde_json::to_string(&session).map_err(|_| KeeperError::Malformed)?,
    ))
}

/// A YouTube session is stored with the channel the provider confirmed, not the pending marker.
fn with_verified_account(
    provider: Provider,
    credential: SecretString,
    account_id: &str,
) -> Result<SecretString, KeeperError> {
    if provider != Provider::Youtube {
        return Ok(credential);
    }
    let mut session: YoutubeSession =
        serde_json::from_str(&credential.0).map_err(|_| KeeperError::Malformed)?;
    session.account_id = account_id.to_owned();
    valid_youtube_session(&session).map_err(|_| KeeperError::Malformed)?;
    serde_json::to_string(&session)
        .map(SecretString)
        .map_err(|_| KeeperError::Malformed)
}

fn new_session_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stack = &nanos as *const u128 as usize;
    format!(
        "{:016x}-{:08x}",
        nanos as u64,
        (stack as u32) ^ std::process::id()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::CapturedLogin;
    use std::collections::HashMap;

    const SPOTIFY_COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";
    const CHANNEL: &str = "UCabcdefghijklmnopqrstuv";

    #[derive(Default)]
    struct MemCreds(Mutex<HashMap<String, Vec<u8>>>);

    #[async_trait::async_trait]
    impl CredentialStore for MemCreds {
        async fn load(&self, key: &CredentialKey) -> Result<Option<SecretBytes>, StoreError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .get(key.as_str())
                .cloned()
                .map(SecretBytes))
        }
        async fn save(&self, key: &CredentialKey, value: SecretBytes) -> Result<(), StoreError> {
            self.0
                .lock()
                .unwrap()
                .insert(key.as_str().into(), value.0.clone());
            Ok(())
        }
        async fn delete(&self, key: &CredentialKey) -> Result<(), StoreError> {
            self.0.lock().unwrap().remove(key.as_str());
            Ok(())
        }
        fn kind(&self) -> &'static str {
            "memory"
        }
    }

    #[derive(Default)]
    struct MemState(Mutex<Option<PersistedSession>>);

    impl SessionStateStore for MemState {
        fn load(&self) -> Result<Option<PersistedSession>, StoreError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, state: &PersistedSession) -> Result<(), StoreError> {
            *self.0.lock().unwrap() = Some(state.clone());
            Ok(())
        }
    }

    /// Accepts when the credential text contains the marker, and answers with `account`.
    struct FakeVerifier {
        account: String,
        outcome: Mutex<Result<(), VerifyError>>,
    }

    #[async_trait::async_trait]
    impl Verifier for FakeVerifier {
        async fn verify(&self, _: Provider, _: &SecretString) -> Result<Verified, VerifyError> {
            self.outcome
                .lock()
                .unwrap()
                .clone()
                .map(|_| Verified::account(self.account.clone()))
        }
    }

    struct FakeSurface(Mutex<Option<Result<CapturedLogin, LoginError>>>);

    #[async_trait::async_trait]
    impl LoginSurface for FakeSurface {
        fn available(&self, _: Provider) -> bool {
            true
        }
        async fn sign_in(&self, _: Provider, _: CancelToken) -> Result<CapturedLogin, LoginError> {
            self.0.lock().unwrap().take().unwrap()
        }
        async fn close(&self, _: Provider) {}
    }

    fn rig(
        account: &str,
        outcome: Result<(), VerifyError>,
        surface: Option<Result<CapturedLogin, LoginError>>,
    ) -> (
        SessionKeeper,
        Arc<MemCreds>,
        Arc<MemState>,
        Arc<FakeVerifier>,
    ) {
        let creds = Arc::new(MemCreds::default());
        let state = Arc::new(MemState::default());
        let verifier = Arc::new(FakeVerifier {
            account: account.into(),
            outcome: Mutex::new(outcome),
        });
        let surface: Option<Arc<dyn LoginSurface>> =
            surface.map(|s| Arc::new(FakeSurface(Mutex::new(Some(s)))) as Arc<dyn LoginSurface>);
        (
            SessionKeeper::new(creds.clone(), state.clone(), surface, verifier.clone()),
            creds,
            state,
            verifier,
        )
    }

    fn block<F: std::future::Future>(future: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        let mut future = std::pin::pin!(future);
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
        }
    }

    fn spotify_login() -> CapturedLogin {
        CapturedLogin {
            provider: Provider::Spotify,
            cookie_header: SecretString(SPOTIFY_COOKIE.into()),
            page_context: None,
        }
    }

    #[test]
    fn a_verified_spotify_sign_in_is_kept_under_the_account_name() {
        let (keeper, creds, state, _) = rig("31abc", Ok(()), Some(Ok(spotify_login())));
        let kept = block(keeper.sign_in(Provider::Spotify, CancelToken::default())).unwrap();
        assert_eq!(kept.account_id, "31abc");
        assert!(creds.0.lock().unwrap().contains_key("spotify:31abc"));
        let saved = state.load().unwrap().unwrap();
        assert_eq!(saved.accounts["spotify"].account_id, "31abc");
        assert_eq!(saved.accounts["spotify"].revision, 1);
        assert!(!serde_json::to_string(&saved).unwrap().contains("sp_dc"));
    }

    #[test]
    fn a_refused_youtube_session_asks_for_a_new_sign_in_until_there_is_one() {
        let (keeper, _, state, _) = rig("31abc", Ok(()), None);
        block(keeper.verify_and_keep(Provider::Spotify, SecretString(SPOTIFY_COOKIE.into())))
            .unwrap();
        // Without a YouTube account there is nothing to reconnect.
        keeper.require_youtube_reconnect(keeper.revision()).unwrap();
        assert!(!keeper.youtube_reconnect_required());
        let mut saved = state.load().unwrap().unwrap();
        let account = saved.accounts["spotify"].clone();
        saved.accounts.insert("youtube".into(), account);
        state.save(&saved).unwrap();
        keeper
            .require_youtube_reconnect(keeper.revision() + 1)
            .unwrap();
        assert!(!keeper.youtube_reconnect_required(), "a stale request");
        keeper.require_youtube_reconnect(keeper.revision()).unwrap();
        assert!(keeper.youtube_reconnect_required());
    }

    #[test]
    fn a_rejected_session_stores_nothing_and_leaves_the_existing_one() {
        let (keeper, creds, state, verifier) = rig("31abc", Ok(()), None);
        block(keeper.verify_and_keep(Provider::Spotify, SecretString(SPOTIFY_COOKIE.into())))
            .unwrap();
        let before = creds.0.lock().unwrap().clone();
        *verifier.outcome.lock().unwrap() = Err(VerifyError::Rejected);
        let other = SecretString("sp_dc=AQDzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".into());
        let result = block(keeper.import_from_sync(Provider::Spotify, other));
        assert_eq!(result.unwrap_err(), KeeperError::Rejected);
        assert_eq!(*creds.0.lock().unwrap(), before);
        assert_eq!(
            state.load().unwrap().unwrap().accounts["spotify"].revision,
            1
        );
    }

    #[test]
    fn an_unreachable_provider_is_not_a_rejection_and_changes_nothing() {
        let (keeper, creds, state, _) = rig(
            "31abc",
            Err(VerifyError::Unavailable("offline".into())),
            None,
        );
        let result =
            block(keeper.verify_and_keep(Provider::Spotify, SecretString(SPOTIFY_COOKIE.into())));
        assert!(matches!(result, Err(KeeperError::Unavailable(_))));
        assert!(creds.0.lock().unwrap().is_empty() && state.load().unwrap().is_none());
    }

    #[test]
    fn a_malformed_credential_is_refused_before_any_network_call() {
        let (keeper, creds, _, verifier) = rig("31abc", Err(VerifyError::Rejected), None);
        let result = block(keeper.import_from_sync(Provider::Spotify, SecretString("nope".into())));
        assert_eq!(result.unwrap_err(), KeeperError::Malformed);
        let result = block(keeper.import_from_sync(Provider::Youtube, SecretString("{}".into())));
        assert_eq!(result.unwrap_err(), KeeperError::Malformed);
        assert!(creds.0.lock().unwrap().is_empty());
        drop(verifier);
    }

    #[test]
    fn export_then_import_moves_a_session_between_two_keepers() {
        let (a, _, _, _) = rig("31abc", Ok(()), Some(Ok(spotify_login())));
        block(a.sign_in(Provider::Spotify, CancelToken::default())).unwrap();
        let (secret, account) = block(a.export_for_sync(Provider::Spotify))
            .unwrap()
            .unwrap();
        assert_eq!(account, "31abc");
        let (b, creds_b, state_b, _) = rig("31abc", Ok(()), None);
        block(b.import_from_sync(Provider::Spotify, secret)).unwrap();
        assert!(creds_b.0.lock().unwrap().contains_key("spotify:31abc"));
        assert_eq!(
            state_b.load().unwrap().unwrap().accounts["spotify"].account_id,
            "31abc"
        );
        assert!(block(b.export_for_sync(Provider::Youtube))
            .unwrap()
            .is_none());
    }

    #[test]
    fn keeping_again_bumps_the_revision_and_a_new_spotify_account_drops_the_old_credential() {
        let (keeper, creds, state, verifier) = rig("31abc", Ok(()), None);
        let cookie = || SecretString(SPOTIFY_COOKIE.into());
        block(keeper.verify_and_keep(Provider::Spotify, cookie())).unwrap();
        block(keeper.verify_and_keep(Provider::Spotify, cookie())).unwrap();
        assert_eq!(
            state.load().unwrap().unwrap().accounts["spotify"].revision,
            2
        );
        let verifier2 = FakeVerifier {
            account: "99zzz".into(),
            outcome: Mutex::new(Ok(())),
        };
        drop(verifier);
        let keeper2 = SessionKeeper::new(creds.clone(), state.clone(), None, Arc::new(verifier2));
        block(keeper2.verify_and_keep(Provider::Spotify, cookie())).unwrap();
        let keys: Vec<_> = creds.0.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys, vec!["spotify:99zzz".to_string()]);
    }

    #[test]
    fn a_cancelled_or_blocked_login_is_reported_and_stores_nothing() {
        let (keeper, creds, state, _) = rig("31abc", Ok(()), Some(Err(LoginError::Cancelled)));
        let result = block(keeper.sign_in(Provider::Spotify, CancelToken::default()));
        assert_eq!(
            result.unwrap_err(),
            KeeperError::Login(LoginError::Cancelled)
        );
        assert!(creds.0.lock().unwrap().is_empty() && state.load().unwrap().is_none());
        let (no_surface, ..) = rig("31abc", Ok(()), None);
        assert_eq!(
            block(no_surface.sign_in(Provider::Spotify, CancelToken::default())).unwrap_err(),
            KeeperError::NoLoginSurface
        );
    }

    #[test]
    fn sign_out_forgets_the_credential_and_the_account() {
        let (keeper, creds, state, _) = rig("31abc", Ok(()), None);
        block(keeper.verify_and_keep(Provider::Spotify, SecretString(SPOTIFY_COOKIE.into())))
            .unwrap();
        block(keeper.sign_out(Provider::Spotify)).unwrap();
        assert!(creds.0.lock().unwrap().is_empty());
        assert!(state.load().unwrap().unwrap().accounts.is_empty());
        assert_eq!(keeper.account(Provider::Spotify).unwrap(), None);
    }

    #[test]
    fn a_youtube_login_is_stored_with_the_verified_channel() {
        let cookie =
            "SAPISID=abcdefghijklmnop; __Secure-3PAPISID=abcdefghijklmnop; SID=abcdefghijklmnop";
        let login = CapturedLogin {
            provider: Provider::Youtube,
            cookie_header: SecretString(cookie.into()),
            page_context: Some(
                r#"{"visitorData":"CgtabcDEF","dataSyncId":null,"authUser":"0","loggedIn":true}"#
                    .into(),
            ),
        };
        let (keeper, creds, state, _) = rig(CHANNEL, Ok(()), Some(Ok(login)));
        let kept = block(keeper.sign_in(Provider::Youtube, CancelToken::default())).unwrap();
        assert_eq!(kept.account_id, CHANNEL);
        let saved = state.load().unwrap().unwrap();
        let key = format!("youtube:{}", saved.session_id);
        let stored = creds.0.lock().unwrap().get(&key).cloned().unwrap();
        let session: YoutubeSession = serde_json::from_slice(&stored).unwrap();
        assert_eq!(session.account_id, CHANNEL);
        let (secret, account) = block(keeper.export_for_sync(Provider::Youtube))
            .unwrap()
            .unwrap();
        assert_eq!(account, CHANNEL);
        assert!(secret.0.contains(CHANNEL));
    }

    #[test]
    fn errors_never_print_the_credential() {
        for error in [
            KeeperError::Malformed,
            KeeperError::Rejected,
            KeeperError::Unavailable("offline".into()),
            KeeperError::Login(LoginError::Failed("closed".into())),
        ] {
            let text = error.to_string();
            assert!(!text.contains("sp_dc") && !text.contains("SAPISID"));
        }
    }
}
