//! Narrow seams for app-owned managers that have not moved into a crate yet:
//! the managed provider (Spotify/YouTube) session, the auto-tagger and the
//! browser companion. The app implements them on its own types; a headless
//! host leaves them out and the tools answer with their "unavailable" errors.
//! Errors stay plain strings, exactly as the managers report them.
use crate::BoxFuture;
use serde_json::Value;

/// Managed provider session. Statuses are already in the qualification shape
/// the tools return (no raw account ids).
pub trait ProviderSessionHost: Send + Sync {
    fn status(&self) -> Value;
    /// Keep a login captured outside this host's own sign-in window (a browser extension, a
    /// signed-in browser's cookie header). It is verified with the provider before it is kept.
    /// `page_context` is YouTube's Music page context text, when the capture had one.
    fn import_session<'a>(
        &'a self,
        _provider: &'a str,
        _cookie_header: &'a str,
        _page_context: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("This host cannot take an imported sign-in".to_string()) })
    }
    fn start_login(&self, provider: &str) -> Result<Value, String>;
    fn confirm_account<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    fn start_background(&self) -> Result<Value, String>;
    fn stop(&self) -> Result<Value, String>;
    /// Forget the kept sign-in for `provider`.
    fn sign_out<'a>(&'a self, _provider: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("This host cannot sign out of a provider".to_string()) })
    }
    fn return_youtube_login_to_music(&self) -> BoxFuture<'_, Result<Value, String>>;
    fn preview_verification_playlist_intent(&self, provider: &str) -> Result<Value, String>;
    fn apply_verification_playlist_intent<'a>(
        &'a self,
        provider: &'a str,
        intent_id: &'a str,
        review_token: &'a str,
        contract_hash: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>>;
    fn create_verification_playlist<'a>(
        &'a self,
        provider: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>>;
}

/// Auto-tagger. Jobs and assets are returned serialised.
pub trait AutoTagHost: Send + Sync {
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn records(&self) -> Result<Vec<Value>, String>;
    /// Queue a just-downloaded managed asset; false when it is not eligible
    /// or tagging is paused.
    fn queue_new_download(&self, asset_id: &str) -> Result<bool, String>;
    fn retry(&self, asset_id: &str) -> Result<bool, String>;
    /// `{enabled, shazamFallback, fpcalcAvailable, songrecAvailable,
    /// acoustidConfigured}`.
    fn settings(&self) -> Result<Value, String>;
    /// Save the two user toggles; returns the settings as `settings` does.
    fn save_settings(&self, enabled: bool, shazam_fallback: bool) -> Result<Value, String>;
    /// `{assetId, changed, fields, identityStatus}`.
    fn repair_download_source_tags<'a>(
        &'a self,
        asset_id: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>>;
    /// Apply the chosen fields of a two-excerpt recognition review; the
    /// reviewed asset, serialised (callers strip file paths).
    fn apply_recognition_review<'a>(
        &'a self,
        asset_id: &'a str,
        field_keys: &'a [String],
    ) -> BoxFuture<'a, Result<Value, String>>;
    fn review(&self, asset_id: &str, provider_id: &str) -> Result<Value, String>;
    /// The reviewed asset, serialised as the manager returns it (callers strip
    /// file paths).
    fn apply_review<'a>(
        &'a self,
        asset_id: &'a str,
        field_keys: &'a [String],
    ) -> BoxFuture<'a, Result<Value, String>>;
}

/// Browser companion bridge.
pub trait BrowserHost: Send + Sync {
    fn request_import(&self, url: &str) -> Result<String, String>;
    fn status(&self) -> Value;
}

/// Managed YouTube support (yt-dlp updater). The app implements this over its
/// process-wide manager; channel names are validated by the caller.
pub trait YouTubeSupportHost: Send + Sync {
    fn status(&self) -> BoxFuture<'_, Result<Value, String>>;
    /// `channel` is `recommended`, `stable` or `nightly`.
    fn check_update<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    fn update<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    /// Like `update`, reporting download progress (each step as JSON) while it runs.
    /// Hosts without progress ignore the callback.
    fn update_with_progress<'a>(
        &'a self,
        channel: &'a str,
        _progress: &'a (dyn Fn(Value) + Send + Sync),
    ) -> BoxFuture<'a, Result<Value, String>> {
        self.update(channel)
    }
    /// `{from, to}` of a rollback after its checks, without changing anything.
    fn rollback_plan(&self) -> Result<Value, String>;
    /// Switch back to the previously installed (or bundled) yt-dlp.
    fn rollback(&self) -> BoxFuture<'_, Result<Value, String>>;
    /// Why YouTube might not work (optionally for one URL).
    fn diagnose<'a>(&'a self, url: Option<&'a str>) -> BoxFuture<'a, Result<Value, String>>;
    /// Turn automatic updates on or off; returns the status afterwards.
    fn set_auto_update(&self, enabled: bool) -> BoxFuture<'_, Result<Value, String>>;
}

/// Automatic playlist enrichment (app-owned worker and sources). Both calls
/// are blocking; callers run them on the blocking pool.
pub trait PlaylistEnrichmentHost: Send + Sync {
    fn status(&self, store: &burrata_store::storage::Store) -> Value;
    fn set_enabled(
        &self,
        store: &burrata_store::storage::Store,
        enabled: bool,
    ) -> Result<Value, String>;
}

/// Reviewable collection imports (preview, apply, retry, enrich). The app owns
/// the snapshot types and adapters (browser bridge, playlist sync/hierarchy).
pub trait CollectionImportHost: Send + Sync {
    /// Read a collection page (or, with `album_urls`, a Bandcamp Discover
    /// capture) and store a reviewable preview.
    fn preview_url<'a>(
        &'a self,
        store: &'a burrata_store::storage::Store,
        connections: &'a burrata_providers::connections::ConnectionManager,
        url: &'a str,
        album_urls: Option<Vec<String>>,
    ) -> BoxFuture<'a, Result<Value, String>>;
    /// Parses the raw snapshot; a malformed snapshot is an invalid argument.
    fn preview_snapshot(
        &self,
        store: &burrata_store::storage::Store,
        raw: Value,
    ) -> Result<Value, crate::CommandError>;
    fn apply(
        &self,
        store: &burrata_store::storage::Store,
        preview_id: &str,
    ) -> Result<Value, String>;
    /// Applies a preview and appends its reviewed tracks to a chosen playlist,
    /// optionally under a folder and section.
    fn apply_with_destination(
        &self,
        store: &burrata_store::storage::Store,
        preview_id: &str,
        destination_collection_id: Option<&str>,
        duplicate_policy: Option<&str>,
        folder_path: Option<&str>,
        section_name: Option<&str>,
    ) -> Result<Value, String>;
    fn retry<'a>(
        &'a self,
        store: &'a burrata_store::storage::Store,
        import_id: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>>;
    fn enrich<'a>(
        &'a self,
        store: &'a burrata_store::storage::Store,
        track_id: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>>;
}

/// Artist link preview (needs the app's discovery and remote-playlist state).
pub trait ArtistLinkHost: Send + Sync {
    fn preview_artist_links<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
}

/// Mixxx playlist export (the app's playlist sync owns the file layout).
pub trait PlaylistExportHost: Send + Sync {
    /// `{path, exported, missing, total}`.
    fn export_mixxx_playlist(
        &self,
        store: &burrata_store::storage::Store,
        settings: &burrata_core::models::Settings,
        playlist_id: &str,
    ) -> Result<Value, String>;
}

/// Maps a playlist to the one that may be edited: synced or protected
/// playlists are edited through a personal copy (the app's playlist sync owns
/// that rule).
pub trait PlaylistEditHost: Send + Sync {
    /// The personal copy edits already go through, without creating one.
    fn existing_editable_collection(
        &self,
        store: &burrata_store::storage::Store,
        playlist_id: &str,
    ) -> Result<Option<String>, String>;
    fn ensure_editable_collection(
        &self,
        store: &burrata_store::storage::Store,
        playlist_id: &str,
    ) -> Result<String, String>;
}

/// Loaded-release / loaded-playlist download requests: the app registers the
/// operation, hands the request to the webview and reports its receipt.
pub trait ReleaseDownloadHost: Send + Sync {
    fn linked_download(
        &self,
        _tool: &'static str,
        _args: Value,
    ) -> BoxFuture<'_, Result<Value, crate::CommandError>> {
        Box::pin(async { Err(crate::CommandError::failed("No download server linked")) })
    }
    fn start_release_download(&self, arguments: &Value) -> Result<Value, crate::CommandError>;
    fn start_local_playlist_download(
        &self,
        arguments: &Value,
    ) -> Result<Value, crate::CommandError>;
    /// Status of an operation by `operationId` (both download kinds).
    fn download_status(&self, arguments: &Value) -> Result<Value, crate::CommandError>;
}

/// Tools that act on the live webview UI or its pending requests. A headless
/// host leaves this out and the tools answer UNSUPPORTED. Arguments are the
/// raw tool arguments; the app validates them exactly as before.
pub trait UiBridge: Send + Sync {
    fn capture_main_ui<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn inspect_playback_layout(&self) -> BoxFuture<'_, Result<Value, crate::CommandError>>;
    fn resize_app_window<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn interact_queue_ui<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn set_player_panel<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn search_ui<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    /// `kind` is inspect, inspect_cards, open_card, set_continue or play.
    fn search_control<'a>(
        &'a self,
        kind: &'a str,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn navigate_ui<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn identify_playing_track<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
    fn cancel_playing_track_identification<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, crate::CommandError>>;
}

/// Checks that tie a tool call to the desktop app's own live playback: the webview
/// player's generation, seek serial and detection claims, and local file paths the
/// app (not a network client) names. Only the app's in-process context carries one;
/// every remote caller leaves it out and gets the strict behaviour.
pub trait LocalPlaybackGuard: Send + Sync {
    /// The playback snapshot the lyrics tools match against, with saved metadata merged in.
    fn lyrics_snapshot(&self) -> Value;
    /// Accept or refuse the visible track the app names (its local path and detection claim).
    fn authorize_lyrics(
        &self,
        snapshot: &Value,
        visible: Option<burrata_providers::lyrics::LyricsRequestInput>,
    ) -> Result<Option<burrata_providers::lyrics::LyricsRequestInput>, String>;
    /// The tracked playback state of the app's webview player (source generation, session, track).
    fn playback_tracking_snapshot(&self) -> Value;
    /// The detection key of what the app plays now, if it is still `track_id` at this source
    /// generation and seek serial (the webview player and the engine map to the same key).
    fn playing_detection_key(
        &self,
        track_id: &str,
        generation: u64,
        seek_serial: u64,
    ) -> Result<burrata_providers::playing_track_detections::DetectionResourceKey, String>;
    /// The track a streamed-media cache lookup is for: the strict sanitized one, or (for the
    /// active YouTube handoff) the one the app's playback resolver holds.
    fn stream_media_track(
        &self,
        context: &burrata_engine::analysis_stream_selection::StreamMediaTrackContext,
        duration_seconds: f64,
        provider: &str,
        source_id: &str,
    ) -> Result<burrata_core::models::Track, String>;
    /// The candidate the app's player resolved for `generation`, when the analysis is of that source.
    fn stream_media_candidate(
        &self,
        generation: u64,
        context: &burrata_engine::analysis_stream_selection::StreamMediaTrackContext,
        duration_seconds: f64,
        provider: &str,
        source_id: &str,
    ) -> Result<Option<burrata_core::models::Candidate>, String>;
}

/// The connected Subsonic/Navidrome and Jellyfin servers (catalog cache, sign-in, streaming
/// leases). The app owns the sessions; headless hosts without one leave it out and the tools
/// answer "unavailable". `provider` is `subsonic` (Navidrome is a Subsonic server) or `jellyfin`.
pub trait ServerLibraryHost: Send + Sync {
    /// One page of the cached server catalog (`{tracks,total,snapshotId}`), optionally scoped to
    /// the artist or album of a track (`{"kind":"artist"|"album","trackId":..}`).
    fn browse(
        &self,
        provider: &str,
        query: &str,
        offset: usize,
        limit: usize,
        scope: Option<Value>,
    ) -> Result<Value, String>;
    /// Re-read the server catalog; answers the connection status.
    fn refresh<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    /// The connection status (a saved sign-in is reused when needed).
    fn status<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    /// Sign in to a server; the password is used once and kept only in the credential store.
    fn connect<'a>(
        &'a self,
        provider: &'a str,
        endpoint: &'a str,
        username: &'a str,
        password: String,
    ) -> BoxFuture<'a, Result<Value, String>>;
    /// Sign in to a Jellyfin server with the API key this server already holds, browsing as `user`
    /// (the first administrator when none is named). The key is passed in once and kept only in
    /// the credential store.
    fn connect_with_key<'a>(
        &'a self,
        _provider: &'a str,
        _endpoint: &'a str,
        _user: Option<&'a str>,
        _api_key: String,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("Using the server's API key is unavailable on this host".to_owned()) })
    }
    /// Forget the connection and its cached catalog.
    fn disconnect<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    /// Show the server's tracks in the library, and allow tag-matched fallback playback.
    fn preferences<'a>(
        &'a self,
        provider: &'a str,
        visible: bool,
        allow_fallback: bool,
    ) -> BoxFuture<'a, Result<Value, String>>;
    /// Point saved tracks and playlist entries whose server item ID is gone at the same
    /// recording's new ID (MusicBrainz id, then artist, title, duration); reports counts of
    /// what could not be matched. `dry_run` changes nothing.
    fn remap_saved<'a>(
        &'a self,
        _provider: &'a str,
        _dry_run: bool,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("Remapping saved tracks is unavailable on this host".to_owned()) })
    }
    /// The cover of a server track as a data URL, if the server has one.
    fn track_artwork<'a>(
        &'a self,
        provider: &'a str,
        track_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
}

/// Background library work the app runs itself (the sort-availability backfill); headless hosts
/// leave it out and the listing tools simply do not request it.
pub trait LibraryBackfillHost: Send + Sync {
    /// Ask for the sort-availability backfill to (re)run soon.
    fn request_sort_availability(&self);
}

/// Reads a short slice of a track's resolved source for the shared track detection.
///
/// Browser, phone and headless clients have no native playback tap, so the host decodes
/// the slice itself with the same resolver, destination policy and ffmpeg limits it uses to
/// stream the track. Hosts that play through the native engine leave it out.
pub trait SourceSliceHost: Send + Sync {
    /// Write `seconds` of audio starting `start` seconds into the track (or its chapter) as a
    /// WAV at `output`. Returns the chapter's start in the source (0 for a whole track).
    fn capture_slice<'a>(
        &'a self,
        track_id: &'a str,
        start: f64,
        seconds: f64,
        output: &'a std::path::Path,
    ) -> BoxFuture<'a, Result<f64, String>>;
}
