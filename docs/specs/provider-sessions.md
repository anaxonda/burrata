# Provider sessions in one shared Rust crate

Status (2026-12): implemented. The Node workers (`scripts/provider-session-worker.mjs`,
`scripts/youtube-session-worker.mjs`), the staged worker snapshot code and the Node-only
Spotify token refresh are deleted. Every provider operation runs in the shared Rust crate
(`burrata-provider-session`: `provider_ops.rs` dispatches to `spotify_read.rs`,
`spotify_catalog.rs`, `spotify_profile.rs` and `youtube_playlists.rs`) behind the same `Http`
trait, with recorded-answer tests; the desktop, the headless daemon and Android all use it
(`HttpVerifier`, and `KeeperTransport` for the daemon). The verification playlist is created
once per account behind a `create_new` marker file and read back. Still to do: the desktop
moving onto `SessionKeeper` (one credential store, additive keyring migration). The inventory
and plan below are kept as the design record; "workers" in them means the deleted Node scripts.
The four `inspect_*` response-shape probes were retired with the workers.

(Original status: design for review.)

Goal: one implementation of the managed provider sessions (Spotify and YouTube Music)
that the desktop app, the headless daemon and the Android app all use. Today the
operations run in Node worker scripts started by `src-tauri/src/managed_provider_session.rs`
(about 6,000 lines), and only the desktop can reach them. The daemon cannot do remote
playlist work, and Android would need a second copy. After this work each operation
exists once, in Rust, behind the existing `ProviderTransport` seam.

## Inventory of what exists

| Piece | Where | What it does |
|---|---|---|
| Session controller | `src-tauri/src/managed_provider_session.rs` | login window, cookie capture, account confirmation, persisted session state, keyring storage, job scheduling, cancellation, worker process management, status reporting |
| Spotify worker | `scripts/provider-session-worker.mjs` (462 lines) | one request per process; validates the cookie header; runs the shared extension scripts in a `vm`; fetches the access token (server time, TOTP, `open.spotify.com/api/token`); runs the operations below; bounds input, output and deadline; refuses output that could contain a token |
| Spotify operations | `extension/provider-operations.js` and `extension/spotify-auth.js` (about 410 lines, also used by the browser companion) | the GraphQL (Pathfinder) and Web API calls themselves |
| YouTube worker | `scripts/youtube-session-worker.mjs` (239 lines) | one request per process; SAPISID hash authorisation; InnerTube browse, playlist reads and edits; fixed client name and version for the playlist feed |
| Transport seam | `crates/burrata-providers/src/provider_transport.rs` | `ProviderTransport::provider_operation(_cancellable)`; already consumed by `RemotePlaylistService` |
| Daemon today | `crates/burrata-daemon/src/lib.rs` | registers no remote playlist service (a TODO names this work) |

### Operations (the worker contract, all must be preserved)

Spotify reads: `status`, `search`, `listPlaylists` (own library and, with `ownerId`, a profile, with cursor tokens that start `sp-profile`), `getPlaylist`, `getTrack`, `getTrackCredits`, `getArtist`, `getArtistAlbums`, `getArtistTracks`, `getAlbum`, `getAlbumTracks`, `verifyVerificationPlaylist`.

Spotify writes: `createVerificationPlaylist` and `applySyncPreview` (which applies reviewed `addTracks`, `removeTracks` and `moveTracks` plans through `addToPlaylist`, `removeFromPlaylist` and `moveItemsInPlaylist`).

Internal: `internalAuthRefresh`, which returns a short-lived access token that the controller caches in memory (`CachedSpotifyAuth`), never on disk and never in a result.

YouTube: library and playlist reads, account and channel identity, account selection, playlist creation, reviewed playlist edits (each against a fresh exact snapshot), and the verification playlist. The YouTube read path is meant to reuse the direct InnerTube client that already exists in `burrata-providers`; the session adds only the authorised, signed-in calls.

Error contract to keep byte for byte: the code and message table in the worker (`SIGN_IN_REQUIRED`, `VERIFICATION_REQUIRED`, `RATE_LIMITED`, `API_DENIED`, `TRACK_NOT_FOUND`, `PROVIDER_CHANGED`, `CURSOR_RESET_REQUIRED`, `REQUEST_TIMEOUT`, `OUTCOME_UNKNOWN`, and the creation variant), the fixed diagnostic phases, the `retryAfterSeconds` bounds, and the rule that after any mutation was dispatched a failure is reported as an unknown outcome and must not be retried automatically.

Safety rules that carry over unchanged: input at most 1 MiB, response at most 2 MiB, output at most 2 MiB, a 20 second deadline per operation, an allow-list of hosts, paths and methods for every outbound request, secrets wiped on drop, and nothing credential-shaped in any result or log.

## Proposed crates and traits

New crate `burrata-provider-session` (depends on `burrata-core` and `burrata-providers`; no Tauri, no Node). It exposes one type, `ProviderSessions`, that implements `ProviderTransport` and owns all provider logic. Platform code supplies only three things.

```rust
/// Where credentials live. Desktop: OS keyring. Android: Keystore-backed storage.
/// Daemon: the keyring when available, else an encrypted file under the data directory.
#[async_trait]
pub trait CredentialStore: Send + Sync {
    async fn load(&self, key: &CredentialKey) -> Result<Option<SecretBytes>, StoreError>;
    async fn save(&self, key: &CredentialKey, value: SecretBytes) -> Result<(), StoreError>;
    async fn delete(&self, key: &CredentialKey) -> Result<(), StoreError>;
    fn kind(&self) -> &'static str; // "os-keyring", "android-keystore", "encrypted-file"
}

/// The sign-in window. Desktop: a Tauri webview. Android: a WebView. Daemon: none.
#[async_trait]
pub trait LoginSurface: Send + Sync {
    fn available(&self, provider: Provider) -> bool;
    /// Opens the provider's sign-in page and resolves with the captured cookies once the
    /// user is signed in, or an error if the window is closed, cancelled or times out.
    async fn sign_in(&self, provider: Provider, cancel: CancelToken) -> Result<CapturedLogin, LoginError>;
    async fn close(&self, provider: Provider);
}

/// Persisted non-secret session state (confirmed accounts, revisions, opt-ins).
pub trait SessionStateStore: Send + Sync {
    fn load(&self) -> Result<PersistedSession, StoreError>;
    fn save(&self, state: &PersistedSession) -> Result<(), StoreError>;
}
```

`CapturedLogin` carries the cookie header (Spotify `sp_dc`, `sp_key`; YouTube the allow-listed SAPISID family) and, for YouTube, the page context the controller validates today. All validation (`valid_youtube_cookie_header`, `valid_spotify_cookie_header`, URL checks) moves into the crate, so the three platforms cannot diverge.

HTTP goes through the existing provider HTTP client in `burrata-providers`, so the same host allow-list, proxy, TLS and redaction rules apply on every platform. No platform trait is needed for the network.

The crate ports, in order: cookie validation; Spotify token acquisition (server time, TOTP from the pinned registry secret, token endpoint, in-memory cache); the Spotify read operations; the Spotify reviewed write operations; the YouTube authorised calls. The GraphQL hashes and the hash-registry refresh move with the Spotify operations. The browser companion keeps using the shared extension scripts, so for now `provider-operations.js` stays in the repository, and a fixture test compares the Rust result shapes with the script's recorded results to stop the two drifting.

## Migration of existing stored sessions (no forced re-login)

The stored data does not change shape:

- The keyring entries keep their service name and usernames (the Spotify account entry, and `youtube:<sessionId>` for YouTube), so a session saved by the Node-backed controller loads in the Rust-backed one.
- The persisted JSON (`PersistedSession`: session id, confirmed accounts with revisions, background and native opt-ins, the YouTube reconnect flag) is read as it is; unknown fields are ignored and new fields get defaults.
- Account revisions are preserved, so the remote playlist cache and bindings stay valid.
- The first launch with the new crate verifies the stored credential with a read-only `status` call, as today. Only if that fails does the existing "reconnect required" flow appear.
- The Node workers stay in the build behind a feature until the Rust behaviour matches in the recorded-fixture suite; then the controller stops starting them, and `scripts/provider-session-worker.mjs`, `scripts/youtube-session-worker.mjs` and the staged worker snapshot code are deleted in a separate commit that can be reverted alone.

## Platform shape

- Desktop: `TauriLoginSurface` (the current webview code, trimmed to capture and return cookies), `KeyringCredentialStore` (the current keyring code). `ManagedProviderSession` shrinks to the status commands, events and glue.
- Daemon: no `LoginSurface`; sign-in happens on a device that has one. Credentials arrive through a manage-tier tool that stores a captured login (a paired desktop can hand its session over, as the YouTube handoff pairing already does). The daemon registers `ProviderSessions` as its `ProviderTransport`, which removes the TODO in `crates/burrata-daemon/src/lib.rs`.
- Android: `AndroidLoginSurface` (a WebView with the same URL rules) and a Keystore-backed `CredentialStore`. The traits above are the contract to agree with the Android agent before implementation; they are deliberately narrow so the JNI or FFI boundary carries only cookie strings and cancel flags.

## Agreed with the Android agent

- Bridge: plain JNI with string and JSON arguments, no UniFFI (the same style as `SafLibraryBridge` in `android-shell/src/storage.rs`). `sign_in` is a start call that returns a request id; Kotlin finishes it through one native callback `onLoginResult(requestId, json)` with `{cookieHeader, pageContext?, error?}`; `cancel(requestId)` cancels. The Rust side implements the traits over `tokio::sync::oneshot`. The Android agent writes the Android implementations in `android-shell`.
- Credentials: Android Keystore AES-GCM key wrapping app-private files, one file per `CredentialKey` (the key name is hashed into the file name); `kind()` is `"android-keystore"`. Key names stay `spotify:<accountId>` and `youtube:<sessionId>`.
- Session state: an atomically written JSON file in the app data directory.
- Cookie origins the surface must read and merge (de-duplicated by name): Spotify `https://accounts.spotify.com`, `https://open.spotify.com`, `https://www.spotify.com`; YouTube `https://accounts.google.com`, `https://www.youtube.com`, `https://music.youtube.com`. The desktop reads the same set from its webview (`YOUTUBE_LOGIN_ORIGINS` plus the Spotify capture page). `CookieManager.getCookie` returns HttpOnly cookies but only for the exact URL it is given.
- YouTube page context: Kotlin runs this expression on the `https://music.youtube.com` page (top frame only) with `evaluateJavascript` and returns the JSON string (at most 2,048 bytes), which the crate parses and validates:

  ```js
  (()=>{
    if (location.origin !== 'https://music.youtube.com' || window.top !== window) return null;
    const c = window.yt && window.yt.config_;
    if (!c || typeof c !== 'object') return null;
    return JSON.stringify({
      visitorData: typeof c.VISITOR_DATA === 'string' ? c.VISITOR_DATA : null,
      dataSyncId: typeof c.DATASYNC_ID === 'string' ? c.DATASYNC_ID : null,
      authUser: typeof c.SESSION_INDEX === 'string' || Number.isInteger(c.SESSION_INDEX) ? String(c.SESSION_INDEX) : null,
      loggedIn: typeof c.LOGGED_IN === 'boolean' ? c.LOGGED_IN : null
    });
  })()
  ```

- Navigation allow-list: Spotify may load only `accounts.spotify.com` (login) and `open.spotify.com` (capture, or `about:blank`); YouTube only the Google accounts pages and `music.youtube.com` (login return). The crate exports these rules; Kotlin enforces them in `shouldOverrideUrlLoading`, and the crate re-validates every URL and cookie it receives.
- The WebView cookie jar is app-wide: the surface clears it before each sign-in and again after capture.
- Risk: Google blocks sign-in in embedded WebViews (`disallowed_useragent`, keyed on the `; wv` user-agent marker). Android YouTube sign-in is best effort; the direct InnerTube route works without sign-in. Custom Tabs are not an option because they expose no cookies. Spotify's web login should work in a WebView.

## Testing

- Recorded fixtures: captured, scrubbed provider responses (no cookies, tokens, account ids or emails) for every operation, replayed through a fake HTTP layer. These are the CI tests; no CI test calls a live service.
- Contract tests: the error table, the bounds, the mutation-dispatched rule (a dropped connection after a write reports an unknown outcome and is never retried) and the output redaction check.
- Parity tests: for each operation, the Rust result equals the worker's result on the same fixture, until the worker is deleted.
- Migration test: a profile directory and keyring stub written in the current format load, report the same accounts and revisions, and make no write.
- Live checks, only on the user's desktop, only read-only (`status`, a first page of `listPlaylists`), never printing tokens or cookies.

## Batches

1. Crate skeleton, traits, cookie and URL validation, error table, redaction; migration test.
2. Spotify token flow and read operations against fixtures.
3. YouTube authorised reads on the existing InnerTube client.
4. Reviewed writes for both providers, with the unknown-outcome rule.
5. Desktop switches over (login surface, keyring, status); workers stay behind the flag.
6. Daemon registration and the session handoff tool.
7. Android surface (with the Android agent).
8. Remove the Node workers and staged snapshot code.

## Open questions

- Whether `extension/provider-operations.js` should also be generated from, or checked against, the Rust operation table to keep the browser companion honest.
- Whether the daemon needs its own encrypted-file store from batch 1 or can wait for batch 6.
- Whether Android YouTube sign-in works on the real phone (the Android agent will verify and report).

## Sign-in subset for Android and headless (staged, ahead of the full operation set)

Goal (release gate: Android full parity): Android and the headless server can sign in to Spotify and
YouTube, verify the session, keep it, send it to another of the owner's devices and receive one
(see `docs/specs/device-sync.md`, connections). The full operation set (batches 2 to 4) stays as
planned; this subset needs only identity checks.

One type, `SessionKeeper` in `burrata-provider-session`, built from the three platform traits
(`CredentialStore`, `SessionStateStore`, `LoginSurface`) plus an HTTP client:

- `sign_in(provider)`: `LoginSurface::sign_in`, then `verify`, then keep. Desktop keeps its own controller until batch 5.
- `verify(provider, credential) -> AccountId`: Spotify: exchange the cookie header for a web-player access token and read the profile id (the same two calls `spotify-auth.js` makes). YouTube: one SAPISIDHASH-authorised InnerTube account call returning the channel id. Hosts, paths and bounds come from the existing allow-lists; no result carries a cookie or token.
- `keep(provider, credential, account)`: `CredentialStore::save` under `spotify:<accountId>` / `youtube:<sessionId>` (key names unchanged), then the persisted session state (accounts, revisions) through `SessionStateStore`.
- `export_for_sync(provider)` and `import_from_sync(provider, credential)`: the second runs `verify` and keeps only on success; a rejected session leaves the existing one untouched and the receiver shows "Sign in to <Provider> on this device". The `SignInHost` implementation for Android and the daemon is a thin adapter over these two.

Staged branches (each green in CI and mergeable on its own):

1. Keeper core in the crate: traits wired, `verify` for both providers against recorded fixtures, `keep`, `export_for_sync`/`import_from_sync`, redaction and bounds tests. No platform code.
2. Headless: encrypted-file `CredentialStore` (kind `encrypted-file`, or the keyring when present), the daemon's `SignInHost` over the keeper, a manage-tier tool that stores a captured login. Daemon test: two in-process daemons sync a fixture session end to end; a rejected session is refused.
3. Android shell host: `AndroidLoginSurface` (WebView with the navigation allow-list, cookie merge across the agreed origins, jar cleared before and after), Keystore-wrapped `CredentialStore`, the JNI callback `onLoginResult`, and the Android `SignInHost`. CI APK job is the build check; the phone check (including whether Google allows WebView sign-in) is scheduled by the coordinator.
4. UI: the same Connections rows on Android (sign in, reconnect, "Sign in again" when a sync receive is rejected).

Risks: Google may refuse sign-in in an embedded WebView (best effort, as agreed); providers may rotate or revoke cookies when a session appears on a second device or address, in which case `verify` fails and the receiver asks the owner to sign in there.

### Verification (decided; implemented in `burrata-provider-session`)

One Rust `Verifier` (`HttpVerifier`) serves the desktop, the headless server and Android. No Node worker is involved in verification on any platform. It runs over an `Http` trait (`http.rs`); the shared implementation is `burrata_service::session_http::ReqwestHttp` (no redirects, no cookie jar, 2 MiB body cap, per-request timeout). Tests inject recorded answers; CI makes no live calls.

- Spotify (`spotify_verify.rs`): server time, a TOTP from the current secret, the web-player token for the cookie header (an anonymous token is a refusal), then the `profileAttributes` query for the profile id.
  - The TOTP secret list is data, not code. It is read from the community registry gist `TOTP_REGISTRY_URL` (the same list the extension's `spotify-auth.js` uses), the newest valid version is used, and it is cached for 24 hours in memory; a stale copy is used if the registry cannot be reached. To change the source, change `TOTP_REGISTRY_URL` in `spotify_verify.rs`.
  - The query hash comes from `HASH_REGISTRY_URL` (current and previous), with the pinned `PINNED_PROFILE_ATTRIBUTES_HASH` as the last fallback; a `412`/`PersistedQueryNotFound` moves on to the next hash.
  - The cookie goes only to `open.spotify.com`; the bearer token only to `api-partner.spotify.com`.
- YouTube (`youtube_verify.rs`): reads the Music page's `ytcfg` client context, asks the account switcher (falling back to the active-account menu), and resolves the selected channel's handle to its `UC...` id with `navigation/resolve_url` (one redirect, to a channel page on a YouTube host only). Every request carries the SAPISIDHASH authorisation. The returned session carries the client context the page supplied, and is what is kept.
- A refused session (401/403, anonymous token, wrong account, no single selected account) is `Rejected`; a provider that cannot be reached, rate limits or changed shape is `Unavailable`. Neither changes the kept session.

Headless: `burrata-daemon` builds the keeper from the connector credential store and the JSON session state, serves the existing provider-session status tools through `KeeperProviderSession`, and adds the manage-tier tool `import_provider_session {provider, cookieHeader, pageContext?}` to keep a login captured in a signed-in browser. Device sync moves Spotify and YouTube through `SessionSignIns` (the keeper's `export_for_sync` / `import_from_sync`).
