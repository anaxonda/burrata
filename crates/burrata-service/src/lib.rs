//! Command registry shared by every Burrata surface (HTTP automation, MCP,
//! CLI, later Tauri and a headless daemon).
//!
//! S0 provides the vocabulary ([`CommandSpec`], [`Scope`], [`Effects`],
//! [`CommandError`]) and the [`Registry`]. S1 fills it with the metadata of
//! the existing automation tools ([`catalog`]). S2 adds [`Registry::dispatch`]
//! (lookup, scope, validation, audit, dry-run, idempotency; timeout_ms is advisory metadata); the
//! handlers themselves still live in the app's `AutomationService::execute`
//! and are reached through the [`Handler`] trait.

pub mod analysis_jobs;
pub mod android_youtube_host;
pub mod app_status;
pub mod app_update;
pub mod args;
pub mod artist_support;
pub mod auth;
mod autotag_host;
pub mod backups;
pub mod catalog;
pub mod catalog_http;
pub mod collection_imports;
pub mod connectors;
mod ctx;
pub mod device_sync;
pub mod discovery;
mod dispatch;
pub mod download_ops;
pub mod download_pick;
mod effects;
pub mod envelope;
mod error;
pub mod events;
pub mod events_http;
pub mod folder_index;
mod frontend;
pub mod handlers;
mod hosts;
pub mod keeper_host;
pub mod keeper_transport;
pub mod legacy_chapters;
pub mod library_refresh;
pub mod local_credential;
pub mod local_files;
pub mod local_import;
pub mod lyrics_file;
pub mod media_server;
pub mod notes;
pub mod ownership;
pub mod page_requests;
pub mod play_view;
pub mod playback_report;
pub mod playlist_enrichment;
pub mod policy;
pub mod radio_song;
mod registry;
pub mod saf_library;
pub mod secrets;
pub mod server_link;
pub mod session_http;
pub mod share_sync;
pub mod shared;
mod spec;
pub mod startup_recovery;
pub mod storage_export;
pub mod support;
pub mod tracks;
pub mod ui_gaps;
pub mod wait;
pub mod youtube_host;

pub use ctx::ServiceCtx;
pub use dispatch::{
    canonical, AuditGuard, BoxFuture, CallCtx, Handler, IdempotencyCache, Principal, Request,
    IDEMPOTENCY_KEY_MAX, IDEMPOTENCY_MAX_ENTRIES, IDEMPOTENCY_TTL,
};
pub use effects::{Effect, Effects};
pub use error::{CommandError, ErrorCode};
pub use events::{
    BusEvent, BusMessage, EventBus, NameFilter, Subscription, REPLAY_RING, SUBSCRIBER_BUFFER,
};
pub use frontend::{PauseAfterTarget, PlaybackFrontend, SpeakerInfo};
pub use hosts::{
    ArtistLinkHost, AutoTagHost, BrowserHost, CollectionImportHost, LibraryBackfillHost,
    LocalPlaybackGuard, MixxxExport, PlaylistEdit, PlaylistEditHost, PlaylistEnrichmentHost,
    PlaylistExportHost, ProviderSessionHost, ReleaseDownloadHost, ServerLibraryHost,
    SourceSliceHost, StoreSortBackfill, UiBridge, YouTubeSupportHost,
};
pub use registry::{Registry, RegistryError};
pub use spec::{CommandSpec, Scope, Surfaces, DEFAULT_TIMEOUT_MS, UI_CONTROL_PREFIX};
pub mod album_fallback;
pub mod album_navigation;
pub mod catalog_artist_navigation;
