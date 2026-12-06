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
    fn start_login(&self, provider: &str) -> Result<Value, String>;
    fn confirm_account<'a>(&'a self, provider: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    fn start_background(&self) -> Result<Value, String>;
    fn stop(&self) -> Result<Value, String>;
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
    fn records(&self) -> Result<Vec<Value>, String>;
    fn retry(&self, asset_id: &str) -> Result<bool, String>;
    /// `{assetId, changed, fields, identityStatus}`.
    fn repair_download_source_tags<'a>(
        &'a self,
        asset_id: &'a str,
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
