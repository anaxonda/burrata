//! The provider operations the app asks a signed-in session for (playlist library, playlist
//! reads, reviewed edits, search, verification playlist), dispatched to the Rust clients. One
//! entry point for the desktop, the headless server and Android; there is no Node worker behind
//! it. `None` means this build does not implement the operation (the caller decides what to do).
use crate::http::Http;
use crate::spotify_read::{ReadError, SpotifyReader};
use crate::spotify_verify::SpotifyVerifier;
use crate::traits::Provider;
use crate::validate::YoutubeSession;
use crate::youtube_playlists::YoutubeClient;
use serde_json::Value;

pub struct ProviderOps {
    spotify: SpotifyVerifier,
}

impl Default for ProviderOps {
    fn default() -> Self {
        Self {
            spotify: SpotifyVerifier::default(),
        }
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn only_keys(args: &Value, allowed: &[&str]) -> bool {
    args.as_object()
        .is_some_and(|m| m.keys().all(|k| allowed.contains(&k.as_str())))
}

fn invalid(message: &str) -> ReadError {
    ReadError {
        code: "UNSUPPORTED",
        message: message.to_owned(),
    }
}

impl ProviderOps {
    /// Whether this build implements the operation for the provider (and these arguments).
    pub fn supports(provider: Provider, operation: &str, args: &Value) -> bool {
        match (provider, operation) {
            (Provider::Spotify, "listPlaylists") => {
                only_keys(args, &["limit", "cursor"])
                    && !str_arg(args, "cursor").is_some_and(|c| c.starts_with("sp-profile-"))
            }
            (Provider::Spotify, "getPlaylist") => {
                only_keys(args, &["playlistId", "limit", "cursor"])
            }
            (Provider::Spotify, "applySyncPreview" | "verifyVerificationPlaylist") => true,
            (Provider::Youtube, "listPlaylists") => only_keys(args, &["cursor"]),
            (Provider::Youtube, "getPlaylist") => only_keys(args, &["playlistId", "cursor"]),
            (Provider::Youtube, "applyPlaylistEdits") => true,
            (Provider::Youtube, "search") => {
                only_keys(args, &["query", "kind", "limit"])
                    && matches!(str_arg(args, "kind"), None | Some("track"))
            }
            _ => false,
        }
    }

    /// Run a supported operation. `credential` is the Spotify cookie header, or the YouTube
    /// session JSON. It is used only to build requests to the provider's own hosts.
    pub async fn run(
        &self,
        http: &dyn Http,
        provider: Provider,
        operation: &str,
        args: &Value,
        credential: &str,
        now_ms: u64,
    ) -> Result<Value, ReadError> {
        match provider {
            Provider::Spotify => {
                let reader = SpotifyReader {
                    verifier: &self.spotify,
                    http,
                    cookie_header: credential,
                    now_ms,
                };
                match operation {
                    "listPlaylists" => {
                        reader
                            .list_playlists(
                                args.get("limit").and_then(Value::as_u64),
                                str_arg(args, "cursor"),
                            )
                            .await
                    }
                    "getPlaylist" => {
                        reader
                            .get_playlist(
                                str_arg(args, "playlistId").unwrap_or(""),
                                args.get("limit").and_then(Value::as_u64),
                                str_arg(args, "cursor"),
                            )
                            .await
                    }
                    "applySyncPreview" => reader.apply_reviewed_plan(args).await,
                    "verifyVerificationPlaylist" => {
                        if !only_keys(args, &["accountId", "playlistId", "verificationIntentId"]) {
                            return Err(ReadError { code: "ACCOUNT_CHANGED", message: "Verification requires the confirmed account and exact created playlist ID.".into() });
                        }
                        reader
                            .verify_verification_playlist(
                                str_arg(args, "accountId").unwrap_or(""),
                                str_arg(args, "playlistId").unwrap_or(""),
                                str_arg(args, "verificationIntentId"),
                            )
                            .await
                    }
                    _ => Err(invalid("This Spotify operation is not available.")),
                }
            }
            Provider::Youtube => {
                let session: YoutubeSession = serde_json::from_str(credential)
                    .map_err(|_| invalid("YouTube session credential is invalid."))?;
                let client = YoutubeClient {
                    http,
                    session: &session,
                    now_ms,
                };
                match operation {
                    "listPlaylists" => client.list_playlists(str_arg(args, "cursor")).await,
                    "getPlaylist" => {
                        client
                            .get_playlist(
                                str_arg(args, "playlistId").unwrap_or(""),
                                str_arg(args, "cursor"),
                            )
                            .await
                    }
                    "search" => {
                        client
                            .search_tracks(
                                str_arg(args, "query").unwrap_or(""),
                                args.get("limit").and_then(Value::as_u64),
                            )
                            .await
                    }
                    "applyPlaylistEdits" => {
                        let account = session.account_id.as_str();
                        let preview = args.get("syncPreview").and_then(Value::as_object);
                        let preview_ok = args.get("previewApproved") == Some(&Value::Bool(true))
                            && preview.is_some_and(|p| {
                                p.len() == 5
                                    && p.get("previewId").and_then(Value::as_str).is_some_and(|s| {
                                        (8..=128).contains(&s.len())
                                            && s.bytes()
                                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                                    })
                                    && p.get("accountId").and_then(Value::as_str) == Some(account)
                                    && p.get("baselineRevision")
                                        .and_then(Value::as_str)
                                        .is_some_and(|s| s.len() <= 256)
                                    && p.get("remoteRevision")
                                        .and_then(Value::as_str)
                                        .is_some_and(|s| s.len() <= 256)
                                    && p.get("remoteHash").and_then(Value::as_str).is_some_and(
                                        |s| {
                                            s.len() == 64
                                                && s.bytes().all(|b| b.is_ascii_hexdigit())
                                        },
                                    )
                            });
                        if args.get("previewApproved") != Some(&Value::Bool(true)) {
                            return Err(invalid(
                                "Playlist changes require an approved sync preview.",
                            ));
                        }
                        if !preview_ok {
                            return Err(ReadError { code: "CONFLICT", message: "YouTube edits require the current stored sync preview for this account.".into() });
                        }
                        let expected = args
                            .get("expectedEntries")
                            .and_then(Value::as_array)
                            .ok_or_else(|| invalid("The reviewed playlist snapshot is invalid."))?;
                        let actions = args
                            .get("actions")
                            .and_then(Value::as_array)
                            .ok_or_else(|| invalid("The reviewed playlist snapshot is invalid."))?;
                        client
                            .apply_playlist_edits(
                                str_arg(args, "playlistId").unwrap_or(""),
                                expected,
                                actions,
                            )
                            .await
                    }
                    _ => Err(invalid("This YouTube operation is not available.")),
                }
            }
        }
    }

    /// Create the private, empty qualification playlist for the confirmed account. The caller
    /// owns the creation receipt: an error here means the outcome may be unknown.
    pub async fn create_verification_playlist(
        &self,
        http: &dyn Http,
        provider: Provider,
        credential: &str,
        account_id: &str,
        intent: Option<&str>,
        now_ms: u64,
    ) -> Result<Value, ReadError> {
        match provider {
            Provider::Spotify => {
                SpotifyReader {
                    verifier: &self.spotify,
                    http,
                    cookie_header: credential,
                    now_ms,
                }
                .create_verification_playlist(account_id, intent)
                .await
            }
            Provider::Youtube => {
                let session: YoutubeSession = serde_json::from_str(credential)
                    .map_err(|_| invalid("YouTube session credential is invalid."))?;
                YoutubeClient {
                    http,
                    session: &session,
                    now_ms,
                }
                .create_verification_playlist(account_id, intent)
                .await
            }
        }
    }
}
