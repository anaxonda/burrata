//! The provider operations the app asks a signed-in session for (playlist library, playlist
//! reads, reviewed edits, search, catalog reads, verification playlist), dispatched to the Rust
//! clients. One entry point for the desktop, the headless server and Android; there is no Node
//! worker behind it.
use crate::http::Http;
use crate::spotify_read::{ReadError, SpotifyReader};
use crate::spotify_verify::SpotifyVerifier;
use crate::traits::Provider;
use crate::validate::YoutubeSession;
use crate::youtube_playlists::YoutubeClient;
use serde_json::Value;

#[derive(Default)]
pub struct ProviderOps {
    spotify: SpotifyVerifier,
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

fn strings(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

impl ProviderOps {
    /// Whether the Rust clients implement this operation for the provider (with these arguments).
    pub fn supports(provider: Provider, operation: &str, args: &Value) -> bool {
        match (provider, operation) {
            (Provider::Spotify, "listPlaylists") => {
                only_keys(args, &["ownerId", "limit", "cursor"])
            }
            (Provider::Spotify, "getPlaylist") => {
                only_keys(args, &["playlistId", "limit", "cursor"])
            }
            (Provider::Spotify, "search") => only_keys(args, &["query", "kind", "limit", "cursor"]),
            (Provider::Spotify, "getTrack") => only_keys(args, &["trackId"]),
            (Provider::Spotify, "getTrackCredits") => true,
            (Provider::Spotify, "getArtist") => only_keys(args, &["artistId"]),
            (Provider::Spotify, "getArtistAlbums" | "getArtistTracks") => {
                only_keys(args, &["artistId", "limit", "cursor"])
            }
            (Provider::Spotify, "getAlbum") => only_keys(args, &["albumId"]),
            (Provider::Spotify, "getAlbumTracks") => {
                only_keys(args, &["albumId", "limit", "cursor"])
            }
            (Provider::Spotify, "addTracks") => only_keys(args, &["playlistId", "trackUris"]),
            (Provider::Spotify, "removeTracks") => only_keys(args, &["playlistId", "entryIds"]),
            (Provider::Spotify, "moveTracks") => {
                only_keys(args, &["playlistId", "entryIds", "beforeEntryId"])
            }
            (Provider::Spotify, "applySyncPreview" | "verifyVerificationPlaylist") => true,
            (Provider::Youtube, "listPlaylists") => only_keys(args, &["ownerId", "cursor"]),
            // The shared callers send a page `limit`; YouTube's continuation tokens fix the page
            // size, so it is accepted and ignored.
            (Provider::Youtube, "getPlaylist") => {
                only_keys(args, &["playlistId", "limit", "cursor"])
            }
            (Provider::Youtube, "applyPlaylistEdits") => true,
            (Provider::Youtube, "search") => only_keys(args, &["query", "kind", "limit", "cursor"]),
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
                self.run_spotify(http, operation, args, credential, now_ms)
                    .await
            }
            Provider::Youtube => Self::run_youtube(http, operation, args, credential, now_ms).await,
        }
    }

    async fn run_spotify(
        &self,
        http: &dyn Http,
        operation: &str,
        args: &Value,
        credential: &str,
        now_ms: u64,
    ) -> Result<Value, ReadError> {
        let reader = SpotifyReader {
            verifier: &self.spotify,
            http,
            cookie_header: credential,
            now_ms,
        };
        let limit_f = args.get("limit").and_then(Value::as_f64);
        let cursor = str_arg(args, "cursor");
        match operation {
            "listPlaylists" => match str_arg(args, "ownerId") {
                Some(owner) => reader.list_owner_playlists(owner, limit_f, cursor).await,
                None if cursor.is_some_and(|c| c.starts_with("sp-profile-")) => Err(ReadError {
                    code: "CURSOR_RESET_REQUIRED",
                    message: "This Spotify profile cursor requires its original owner. Refresh the profile to continue.".into(),
                }),
                None => reader.list_playlists(args.get("limit").and_then(Value::as_u64), cursor).await,
            },
            "getPlaylist" => reader.get_playlist(str_arg(args, "playlistId").unwrap_or(""), args.get("limit").and_then(Value::as_u64), cursor).await,
            "search" => reader.search(str_arg(args, "query").unwrap_or(""), str_arg(args, "kind"), limit_f, cursor).await,
            "getTrack" => reader.get_track(str_arg(args, "trackId").unwrap_or("")).await,
            "getTrackCredits" => reader.get_track_credits(args).await,
            "getArtist" => reader.get_artist(str_arg(args, "artistId").unwrap_or("")).await,
            "getArtistAlbums" => reader.get_artist_albums(str_arg(args, "artistId").unwrap_or(""), limit_f, cursor).await,
            "getArtistTracks" => reader.get_artist_tracks(str_arg(args, "artistId").unwrap_or(""), cursor).await,
            "getAlbum" => reader.get_album(str_arg(args, "albumId").unwrap_or("")).await,
            "getAlbumTracks" => reader.get_album_tracks(str_arg(args, "albumId").unwrap_or(""), limit_f, cursor).await,
            "addTracks" => reader.add_tracks(str_arg(args, "playlistId").unwrap_or(""), &strings(args, "trackUris")).await,
            "removeTracks" => reader.remove_tracks(str_arg(args, "playlistId").unwrap_or(""), &strings(args, "entryIds")).await,
            "moveTracks" => reader.move_tracks(str_arg(args, "playlistId").unwrap_or(""), &strings(args, "entryIds"), str_arg(args, "beforeEntryId")).await,
            "applySyncPreview" => reader.apply_reviewed_plan(args).await,
            "verifyVerificationPlaylist" => {
                if !only_keys(args, &["accountId", "playlistId", "verificationIntentId"]) {
                    return Err(ReadError { code: "ACCOUNT_CHANGED", message: "Verification requires the confirmed account and exact created playlist ID.".into() });
                }
                reader.verify_verification_playlist(str_arg(args, "accountId").unwrap_or(""), str_arg(args, "playlistId").unwrap_or(""), str_arg(args, "verificationIntentId")).await
            }
            _ => Err(invalid("This Spotify operation is not available.")),
        }
    }

    async fn run_youtube(
        http: &dyn Http,
        operation: &str,
        args: &Value,
        credential: &str,
        now_ms: u64,
    ) -> Result<Value, ReadError> {
        let session: YoutubeSession = serde_json::from_str(credential)
            .map_err(|_| invalid("YouTube session credential is invalid."))?;
        let client = YoutubeClient {
            http,
            session: &session,
            now_ms,
        };
        let cursor = str_arg(args, "cursor");
        match operation {
            "listPlaylists" => match str_arg(args, "ownerId") {
                Some(owner) => client.list_channel_playlists(owner, cursor).await,
                None => client.list_playlists(cursor).await,
            },
            "getPlaylist" => {
                client
                    .get_playlist(str_arg(args, "playlistId").unwrap_or(""), cursor)
                    .await
            }
            "search" => {
                client
                    .search(
                        str_arg(args, "query").unwrap_or(""),
                        str_arg(args, "kind"),
                        args.get("limit").and_then(Value::as_u64),
                        cursor,
                    )
                    .await
            }
            "applyPlaylistEdits" => {
                if args.get("previewApproved") != Some(&Value::Bool(true)) {
                    return Err(invalid(
                        "Playlist changes require an approved sync preview.",
                    ));
                }
                let account = session.account_id.as_str();
                let preview_ok = args
                    .get("syncPreview")
                    .and_then(Value::as_object)
                    .is_some_and(|p| {
                        p.len() == 5
                            && p.get("previewId").and_then(Value::as_str).is_some_and(|s| {
                                (8..=128).contains(&s.len())
                                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                            })
                            && p.get("accountId").and_then(Value::as_str) == Some(account)
                            && p.get("baselineRevision")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.len() <= 256)
                            && p.get("remoteRevision")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.len() <= 256)
                            && p.get("remoteHash")
                                .and_then(Value::as_str)
                                .is_some_and(|s| {
                                    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                                })
                    });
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Opening (30) and importing (100) a playlist send the same arguments for both providers.
    #[test]
    fn playlists_open_with_the_callers_page_limit() {
        for provider in [Provider::Spotify, Provider::Youtube] {
            for limit in [30, 100] {
                let mut args = serde_json::json!({"playlistId": "PL1234567890", "limit": limit});
                assert!(ProviderOps::supports(provider, "getPlaylist", &args));
                args["cursor"] = "next".into();
                assert!(ProviderOps::supports(provider, "getPlaylist", &args));
                args["other"] = true.into();
                assert!(!ProviderOps::supports(provider, "getPlaylist", &args));
            }
        }
    }

    /// Every operation the shared remote-playlist code sends, with its arguments. The app's own
    /// sign-in session answered these; a player without the app must answer each itself.
    /// `status` and `connect` are answered before this table.
    #[test]
    fn what_the_shared_playlist_code_asks_for_is_answered_here() {
        use Provider::{Spotify, Youtube};
        let page = ["limit", "cursor"];
        let asked: &[(Provider, &str, &[&str])] = &[
            (Spotify, "listPlaylists", &["ownerId", "limit", "cursor"]),
            (Spotify, "getPlaylist", &["playlistId", "limit", "cursor"]),
            (Spotify, "search", &["query", "kind", "limit", "cursor"]),
            (Spotify, "getTrack", &["trackId"]),
            (Spotify, "getTrackCredits", &["trackId"]),
            (Spotify, "getArtist", &["artistId"]),
            (Spotify, "getArtistAlbums", &["artistId", page[0], page[1]]),
            (Spotify, "getArtistTracks", &["artistId", page[0], page[1]]),
            (Spotify, "getAlbum", &["albumId"]),
            (Spotify, "getAlbumTracks", &["albumId", page[0], page[1]]),
            (Spotify, "addTracks", &["playlistId", "trackUris"]),
            (Spotify, "removeTracks", &["playlistId", "entryIds"]),
            (
                Spotify,
                "moveTracks",
                &["playlistId", "entryIds", "beforeEntryId"],
            ),
            (Spotify, "applySyncPreview", &["previewApproved"]),
            (Youtube, "listPlaylists", &["ownerId", "cursor"]),
            (Youtube, "getPlaylist", &["playlistId", "limit", "cursor"]),
            (Youtube, "search", &["query", "kind", "limit", "cursor"]),
            (Youtube, "applyPlaylistEdits", &["previewApproved"]),
        ];
        for (provider, operation, names) in asked {
            let args = names
                .iter()
                .map(|name| ((*name).to_owned(), Value::Null))
                .collect();
            assert!(
                ProviderOps::supports(*provider, operation, &Value::Object(args)),
                "{operation}"
            );
        }
    }
}
