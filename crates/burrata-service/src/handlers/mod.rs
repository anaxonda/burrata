//! Tool handlers moved out of the app's `AutomationService::execute`, one
//! module per group. Each group owns a list of names and a `call` that holds
//! the original match arms verbatim (same JSON, errors and ordering).
use crate::{BoxFuture, CommandError, ServiceCtx};
use burrata_core::models::Track;
use burrata_store::storage::{CollectionEntry, Store};
use serde_json::Value;

mod album_fallback;
mod analysis;
mod artist_places;
mod artist_places_local;
mod artists;
mod backups;
mod beat_correction;
pub use beat_correction::detect_again;
mod bookmarks;
pub mod catalog_enrichment;
mod composed_works;
mod connections;
mod destructive;
mod device_sync;
mod diagnostics;
mod dictionaries;
mod discovery;
mod downloads;
mod enrichment;
mod extras;
mod guest_library;
mod history;
mod imports;
mod live_concerts;
mod regional_song_chart;

pub use burrata_store::storage::GUEST_CATALOG;
tokio::task_local! {
    /// Set for a listening guest: its library lists come from [`guest_library`] alone.
    pub static GUEST_SCOPE: burrata_store::storage::GuestScope;
}
tokio::task_local! {
    /// A restricted caller's playlist IDs, applied before listing or pagination.
    pub static VISIBLE_PLAYLIST_IDS: Vec<String>;
}

tokio::task_local! {
    /// Ordinary playlists permitted to an explicitly scoped guest.
    pub static VISIBLE_SHARED_PLAYLIST_IDS: Vec<String>;
}

tokio::task_local! {
    /// What this guest may be told about the rows of playlists that hold
    /// entries added by guests, by playlist id.
    pub static GUEST_PLAYLIST_ROWS: std::collections::HashMap<String, GuestPlaylistRows>;
}

/// What a guest may be shown of one playlist.
#[derive(Clone)]
pub enum GuestPlaylistRows {
    All(Vec<Track>),
    /// In source order with hidden entries left out, hydrated only as needed.
    SourceOrder(Vec<GuestRow>),
}

#[derive(Clone)]
pub enum GuestRow {
    /// Shown as the host stores it.
    Stored(CollectionEntry),
    /// Decided already: an entry a guest added.
    Shown(Box<Track>),
}

/// Reads the stored rows, keeping the order.
fn hydrate_guest_rows(
    rows: impl IntoIterator<Item = GuestRow>,
    hydrate: impl FnOnce(&[CollectionEntry]) -> Result<Vec<Track>, String>,
) -> Result<Vec<Track>, String> {
    let rows: Vec<GuestRow> = rows.into_iter().collect();
    let stored: Vec<CollectionEntry> = rows
        .iter()
        .filter_map(|row| match row {
            GuestRow::Stored(entry) => Some(entry.clone()),
            GuestRow::Shown(_) => None,
        })
        .collect();
    let mut hydrated = hydrate(&stored)?.into_iter().peekable();
    Ok(rows
        .into_iter()
        .filter_map(|row| match row {
            // A listing removed since the rows were read has no track.
            GuestRow::Stored(entry) => hydrated.next_if(|track| track.id == entry.track_id),
            GuestRow::Shown(track) => Some(*track),
        })
        .collect())
}

/// The rows to show for this playlist when they differ from the stored ones.
fn guest_rows(id: &str) -> Option<GuestPlaylistRows> {
    GUEST_PLAYLIST_ROWS
        .try_with(|rows| rows.get(id).cloned())
        .ok()
        .flatten()
}

/// Every row of a guest's view.
fn all_guest_rows(store: &Store, rows: GuestPlaylistRows) -> Result<Vec<Track>, String> {
    match rows {
        GuestPlaylistRows::All(rows) => Ok(rows),
        GuestPlaylistRows::SourceOrder(rows) => {
            hydrate_guest_rows(rows, |entries| store.collection_entry_tracks(entries))
        }
    }
}

fn playlist_rows(store: &Store, id: &str) -> Result<Vec<Track>, String> {
    match guest_rows(id) {
        Some(rows) => all_guest_rows(store, rows),
        None => store.list_tracks("collection", Some(id)),
    }
}

/// A page of a guest's playlist. An unfiltered page in source order hydrates
/// only its own rows; anything else is worked out over the whole view.
#[allow(clippy::too_many_arguments)]
fn guest_listing_page(
    rows: GuestPlaylistRows,
    hydrate: impl FnOnce(&[CollectionEntry]) -> Result<Vec<Track>, String>,
    query: Option<&str>,
    sort_field: Option<&str>,
    direction: Option<&str>,
    min_duration: Option<u32>,
    max_duration: Option<u32>,
    release: Option<burrata_core::release_date::ReleaseWindow>,
    provider: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Track>, usize), String> {
    // Exactly the requests [`guest_page`] would neither filter nor reorder.
    let source_order = query.is_none_or(|q| q.trim().is_empty())
        && !matches!(
            sort_field,
            Some("title" | "artist" | "album" | "releaseDate" | "duration")
        )
        && direction != Some("desc")
        && min_duration.is_none()
        && max_duration.is_none()
        && release.is_none()
        && provider.is_none_or(|p| p == "all");
    let rows = match rows {
        GuestPlaylistRows::SourceOrder(rows) if source_order => {
            let total = rows.len();
            let window = rows.into_iter().skip(offset).take(limit);
            return Ok((hydrate_guest_rows(window, hydrate)?, total));
        }
        GuestPlaylistRows::SourceOrder(rows) => hydrate_guest_rows(rows, hydrate)?,
        GuestPlaylistRows::All(rows) => rows,
    };
    Ok(guest_page(
        rows,
        query,
        sort_field,
        direction,
        min_duration,
        max_duration,
        release,
        provider,
        offset,
        limit,
    ))
}

/// Filter, sort and page a guest's rows using only what the rows show, so
/// nothing stored about them (files, edits, analysis) can be probed.
#[allow(clippy::too_many_arguments)]
fn guest_page(
    mut rows: Vec<Track>,
    query: Option<&str>,
    sort_field: Option<&str>,
    direction: Option<&str>,
    min_duration: Option<u32>,
    max_duration: Option<u32>,
    release: Option<burrata_core::release_date::ReleaseWindow>,
    provider: Option<&str>,
    offset: usize,
    limit: usize,
) -> (Vec<Track>, usize) {
    let query = query.map(|q| q.trim().to_lowercase()).unwrap_or_default();
    let text = |t: &Track| {
        format!(
            "{}\n{}\n{}",
            t.title,
            t.artist,
            t.album.as_deref().unwrap_or_default()
        )
        .to_lowercase()
    };
    rows.retain(|t| {
        let seconds = t.duration_seconds.unwrap_or_default();
        (query.is_empty() || text(t).contains(&query))
            && min_duration.is_none_or(|min| seconds >= f64::from(min))
            && max_duration.is_none_or(|max| seconds <= f64::from(max))
            && release.is_none_or(|window| window.matches(t.release_date.as_deref()))
            && provider.is_none_or(|p| p == "all" || t.provider == p)
    });
    match sort_field {
        Some("title") => rows.sort_by_cached_key(|t| t.title.to_lowercase()),
        Some("artist") => rows.sort_by_cached_key(|t| t.artist.to_lowercase()),
        Some("album") => rows.sort_by_cached_key(|t| t.album.as_deref().map(str::to_lowercase)),
        Some("releaseDate") => rows.sort_by_cached_key(|t| t.release_date.clone()),
        Some("duration") => rows.sort_by(|a, b| {
            a.duration_seconds
                .partial_cmp(&b.duration_seconds)
                .unwrap_or(std::cmp::Ordering::Equal)
        }),
        _ => {}
    }
    if direction == Some("desc") {
        rows.reverse();
    }
    let total = rows.len();
    (rows.into_iter().skip(offset).take(limit).collect(), total)
}

fn visible_playlist(id: &str) -> bool {
    VISIBLE_SHARED_PLAYLIST_IDS
        .try_with(|ids| ids.iter().any(|visible| visible == id))
        .or_else(|_| VISIBLE_PLAYLIST_IDS.try_with(|ids| ids.iter().any(|visible| visible == id)))
        .unwrap_or(true)
}

/// A guest learns only about playlists shared with it: no other playlist's section or renamed
/// title, and no section that holds none of the shared ones.
fn retain_visible_sections(layout: &mut burrata_providers::sidebar_layout::SidebarLayout) {
    if VISIBLE_SHARED_PLAYLIST_IDS.try_with(|_| ()).is_err()
        && VISIBLE_PLAYLIST_IDS.try_with(|_| ()).is_err()
    {
        return;
    }
    layout.assignments.retain(|id, _| visible_playlist(id));
    layout.names.retain(|id, _| visible_playlist(id));
    layout
        .sections
        .retain(|section| layout.assignments.values().any(|id| *id == section.id));
    layout.show_account_playlists = Default::default();
}

/// `sortField: "lastPlayed"` for a playlist listing: by the newest play of any of its songs,
/// never-played last in both directions; the incoming name order breaks ties.
fn sort_playlists<T>(
    store: &burrata_store::storage::Store,
    arguments: &serde_json::Value,
    playlists: &mut [T],
    id: impl Fn(&T) -> &String,
) -> Result<(), CommandError> {
    match arguments["sortField"].as_str() {
        None => return Ok(()),
        Some("lastPlayed") => {}
        Some(_) => return Err(CommandError::invalid_argument("Unsupported sortField")),
    }
    let ascending = arguments["direction"].as_str() == Some("asc");
    let played = store
        .collection_last_played()
        .map_err(CommandError::failed)?;
    playlists.sort_by(|a, b| match (played.get(id(a)), played.get(id(b))) {
        (Some(a), Some(b)) if ascending => a.total_cmp(b),
        (Some(a), Some(b)) => b.total_cmp(a),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    Ok(())
}

fn require_shared_playlist(id: &str) -> Result<(), CommandError> {
    if matches!(
        VISIBLE_SHARED_PLAYLIST_IDS.try_with(|ids| ids.iter().any(|visible| visible == id)),
        Ok(false)
    ) {
        return Err(CommandError::new(
            crate::ErrorCode::NotFound,
            "Playlist was not found",
        ));
    }
    Ok(())
}

mod companion;
mod library;
mod library_edit;
mod library_files;
mod library_maintenance;
pub(crate) mod lidarr;
mod local_files;
mod lyrics;
mod misc;
mod navigation;
mod notes;
mod organize;
mod restored;
mod window;
pub use organize::recover_interrupted as recover_interrupted_organize;
mod period_popularity;
mod playback;
mod playlists;
mod portable;
mod provider_host;
mod radio;
mod remote;
mod server_downloads;
mod server_library;
pub use server_downloads::linked_metadata;
pub use server_library::track_cover;
pub(crate) mod output_delay;
mod settings;
mod slskd_admin;
mod speakers;
pub use speakers::take_as_they_are as take_speakers_as_they_are;
mod ui;
pub(crate) mod ui_gaps;
mod watches;
mod webui;
mod youtube_support;

pub(crate) fn device_sync_categories(v: &Value) -> Result<Vec<String>, CommandError> {
    let mut out = Vec::new();
    for item in v
        .as_array()
        .ok_or_else(|| CommandError::invalid_argument("categories must be a list"))?
    {
        match item.as_str() {
            Some(c) if burrata_store::storage::device_sync::ALL_CATEGORIES.contains(&c) => {
                if !out.iter().any(|x: &String| x == c) {
                    out.push(c.to_owned());
                }
            }
            _ => {
                return Err(CommandError::invalid_argument(
                    "categories may only be library, history, settings, connections and sources",
                ))
            }
        }
    }
    if out.is_empty() {
        return Err(CommandError::invalid_argument(
            "choose at least one category",
        ));
    }
    Ok(out)
}

type Call =
    for<'a> fn(&'a ServiceCtx, &'a str, Value) -> BoxFuture<'a, Result<Value, CommandError>>;

const GROUPS: &[(&[&str], Call)] = &[
    (library::NAMES, library::call),
    (history::NAMES, history::call),
    (artist_places::NAMES, artist_places::call),
    (artists::NAMES, artists::call),
    (album_fallback::NAMES, album_fallback::call),
    (downloads::NAMES, downloads::call),
    (discovery::NAMES, discovery::call),
    (live_concerts::NAMES, live_concerts::call),
    (regional_song_chart::NAMES, regional_song_chart::call),
    (period_popularity::NAMES, period_popularity::call),
    (composed_works::NAMES, composed_works::call),
    (playlists::NAMES, playlists::call),
    (radio::NAMES, radio::call),
    (settings::NAMES, settings::call),
    (playback::NAMES, playback::call),
    (remote::NAMES, remote::call),
    (provider_host::NAMES, provider_host::call),
    (diagnostics::NAMES, diagnostics::call),
    (enrichment::NAMES, enrichment::call),
    (catalog_enrichment::NAMES, catalog_enrichment::call),
    (imports::NAMES, imports::call),
    (misc::NAMES, misc::call),
    (notes::NAMES, notes::call),
    (bookmarks::NAMES, bookmarks::call),
    (library_edit::NAMES, library_edit::call),
    (library_files::NAMES, library_files::call),
    (youtube_support::NAMES, youtube_support::call),
    (backups::NAMES, backups::call),
    (library_maintenance::NAMES, library_maintenance::call),
    (lyrics::NAMES, lyrics::call),
    (dictionaries::NAMES, dictionaries::call),
    (analysis::NAMES, analysis::call),
    (portable::NAMES, portable::call),
    (destructive::NAMES, destructive::call),
    (extras::NAMES, extras::call),
    (watches::NAMES, watches::call),
    (server_downloads::NAMES, server_downloads::call),
    (server_library::NAMES, server_library::call),
    (slskd_admin::NAMES, slskd_admin::call),
    (organize::NAMES, organize::call),
    (connections::NAMES, connections::call),
    (lidarr::NAMES, lidarr::call),
    (ui::NAMES, ui::call),
    (ui_gaps::NAMES, ui_gaps::call),
    (output_delay::NAMES, output_delay::call),
    (beat_correction::NAMES, beat_correction::call),
    (navigation::NAMES, navigation::call),
    (webui::NAMES, webui::call),
    (speakers::NAMES, speakers::call),
    (device_sync::NAMES, device_sync::call),
    (local_files::NAMES, local_files::call),
    (restored::NAMES, restored::call),
    (companion::NAMES, companion::call),
    (window::NAMES, window::call),
];

pub use companion::CompanionHost;
pub use local_files::LocalFilesHost;
pub use restored::RestoredHost;
pub use window::{WindowBridgeHost, PAGE_TOOLS};

/// Tools of the desktop window alone: never listed for, or run for, assistants, paired devices
/// or guests.
pub fn window_only(name: &str) -> bool {
    [
        local_files::NAMES,
        restored::NAMES,
        companion::NAMES,
        window::NAMES,
    ]
    .iter()
    .any(|names| names.contains(&name))
}

/// Whether `name` has been migrated to a service handler.
pub fn handles(name: &str) -> bool {
    GROUPS.iter().any(|(names, _)| names.contains(&name))
}

/// Every migrated tool name, in group order.
pub fn migrated_names() -> impl Iterator<Item = &'static str> {
    GROUPS.iter().flat_map(|(names, _)| names.iter().copied())
}

/// Handlers read and write SQLite and the filesystem inline. Running one on an async worker blocks that
/// worker for as long as the query takes, and a runtime with two workers (an Android daemon) then stops
/// accepting connections during a big library page or search. So the whole handler runs on a blocking-pool
/// thread, driving its own awaits there with `Handle::block_on`; the workers stay free for I/O. Network
/// and timer waits inside the handler are still driven by the runtime.
#[doc(hidden)] // Public so a host's test can see what survives the move to another thread.
pub async fn run_off_workers(
    call: Call,
    ctx: &ServiceCtx,
    name: &str,
    arguments: Value,
) -> Result<Value, CommandError> {
    // A guest's library lists never reach the host's own handlers.
    if let Some(scope) = guest_library::scope().filter(|_| guest_library::serves(name, &arguments))
    {
        let (ctx, name) = (ctx.clone(), name.to_owned());
        return tokio::task::spawn_blocking(move || {
            guest_library::run(&ctx, scope, &name, &arguments)
        })
        .await
        .map_err(|_| CommandError::failed("The shared library could not be loaded"))?;
    }
    // A held sync wait must end when the request is dropped. A started
    // blocking task would retain its timer and peer slot until the deadline.
    // This operation hands just its store reads to the blocking pool.
    if name == "device_sync_peer" && arguments["op"] == "wait" {
        return call(ctx, name, arguments).await;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return call(ctx, name, arguments).await;
    };
    let (ctx, name) = (ctx.clone(), name.to_owned());
    // Task-locals do not follow a task onto another thread: carry over who is calling.
    let marks = CallerMarks::capture();
    // Result cleaning below the handler asks for the scope, not the context.
    let scope = ctx.caller;
    tokio::task::spawn_blocking(move || {
        handle.block_on(marks.scope(Box::pin(scope.run(call(&ctx, &name, arguments)))))
    })
    .await
    .map_err(|error| CommandError::failed(format!("The tool stopped unexpectedly: {error}")))?
}

type Wrapped = (&'static TaskContext, Box<dyn std::any::Any + Send>);

/// Everything that says who is calling. Task-locals stay behind when work moves to another task
/// or thread, so capture these before the first such move and [`scope`](Self::scope) the work.
pub struct CallerMarks {
    /// What results may show: the window's own calls keep the file fields.
    scope: crate::tracks::CallerScope,
    principal: Option<crate::dispatch::Principal>,
    device: Option<crate::device_sync::Caller>,
    library: Option<burrata_store::storage::GuestScope>,
    /// Preserve even an empty allowlist. Missing scope means unrestricted visibility.
    visible: Option<Vec<String>>,
    shared: Option<Vec<String>>,
    playlist_rows: Option<std::collections::HashMap<String, GuestPlaylistRows>>,
    guest_catalog: bool,
    guest: Option<burrata_store::storage::GuestSearchScope>,
    non_owner: bool,
    /// The host's own, added with [`register_task_context`] (the daemon's calling device).
    host: Vec<Wrapped>,
}

impl CallerMarks {
    pub fn capture() -> Self {
        Self {
            scope: crate::tracks::CallerScope::current(),
            principal: crate::dispatch::CALLER.try_with(Clone::clone).ok(),
            device: crate::device_sync::CALLER.try_with(Clone::clone).ok(),
            library: GUEST_SCOPE.try_with(|scope| *scope).ok(),
            visible: VISIBLE_PLAYLIST_IDS.try_with(Clone::clone).ok(),
            shared: VISIBLE_SHARED_PLAYLIST_IDS.try_with(Clone::clone).ok(),
            playlist_rows: GUEST_PLAYLIST_ROWS.try_with(Clone::clone).ok(),
            guest_catalog: GUEST_CATALOG.try_with(|_| ()).is_ok(),
            guest: burrata_store::storage::guest_search_scope(),
            non_owner: burrata_store::storage::NOT_OWNER.try_with(|_| ()).is_ok(),
            host: task_contexts()
                .iter()
                .filter_map(|c| (c.capture)().map(|v| (*c, v)))
                .collect(),
        }
    }

    pub fn scope<'a>(
        self,
        mut work: BoxFuture<'a, Result<Value, CommandError>>,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        let scope = self.scope;
        work = Box::pin(scope.run(work));
        if let Some(principal) = self.principal {
            work = Box::pin(crate::dispatch::CALLER.scope(principal, work));
        }
        if self.guest_catalog {
            work = Box::pin(GUEST_CATALOG.scope((), work));
        }
        if let Some(guest) = self.guest {
            work = Box::pin(burrata_store::storage::GUEST_CALLER.scope(guest, work));
        }
        if self.non_owner {
            work = Box::pin(burrata_store::storage::NOT_OWNER.scope((), work));
        }
        if let Some(library) = self.library {
            work = Box::pin(GUEST_SCOPE.scope(library, work));
        }
        if let Some(ids) = self.visible {
            work = Box::pin(VISIBLE_PLAYLIST_IDS.scope(ids, work));
        }
        if let Some(ids) = self.shared {
            work = Box::pin(VISIBLE_SHARED_PLAYLIST_IDS.scope(ids, work));
        }
        if let Some(rows) = self.playlist_rows {
            work = Box::pin(GUEST_PLAYLIST_ROWS.scope(rows, work));
        }
        for (context, value) in self.host {
            work = (context.wrap)(value, work);
        }
        match self.device {
            Some(device) => Box::pin(crate::device_sync::CALLER.scope(device, work)),
            None => work,
        }
    }
}

/// A host's task-local that a handler may read (the daemon's calling device). `capture` reads it on the calling
/// task; `wrap` re-enters it around the handler future on the blocking thread.
pub struct TaskContext {
    pub capture: fn() -> Option<Box<dyn std::any::Any + Send>>,
    pub wrap: for<'a> fn(
        Box<dyn std::any::Any + Send>,
        BoxFuture<'a, Result<Value, CommandError>>,
    ) -> BoxFuture<'a, Result<Value, CommandError>>,
}

static TASK_CONTEXTS: std::sync::Mutex<Vec<&'static TaskContext>> =
    std::sync::Mutex::new(Vec::new());

/// Register a task-local to carry into handlers (once, at start-up).
pub fn register_task_context(context: &'static TaskContext) {
    if let Ok(mut all) = TASK_CONTEXTS.lock() {
        if !all.iter().any(|c| std::ptr::eq(*c, context)) {
            all.push(context);
        }
    }
}

fn task_contexts() -> Vec<&'static TaskContext> {
    TASK_CONTEXTS
        .lock()
        .map(|all| all.clone())
        .unwrap_or_default()
}

/// Run a migrated tool. Callers check [`handles`] first.
/// "limit 500 is above the maximum 200" becomes "list_x: limit 500 is above the maximum 200", so a
/// toast or a log line says which tool refused which value.
fn name_the_tool_over_a_maximum(name: &str, mut error: CommandError) -> CommandError {
    if error.code == crate::ErrorCode::InvalidArgument
        && error.message.contains(crate::args::ABOVE_MAXIMUM)
        && !error.message.starts_with(name)
    {
        error.message = format!("{name}: {}", error.message);
    }
    error
}

/// Drops top-level arguments sent as JSON null, so every handler reads null
/// like a missing key (the contract in `null_arguments.rs`). A tool keeps its
/// nulls only where null means something: the edit tools clear a field with
/// it, and a schema property that lists the `null` type allows it.
fn without_null_arguments(name: &str, schema: Option<&Value>, mut arguments: Value) -> Value {
    // The explicit worldwide mode accepts exactly two keys, even if an extra key is null.
    if library_edit::NAMES.contains(&name)
        || (name == "search_radio_stations" && arguments.get("browse").is_some())
    {
        return arguments;
    }
    if let Some(map) = arguments.as_object_mut() {
        map.retain(|key, value| {
            if !value.is_null() {
                return true;
            }
            let kind = schema
                .and_then(|s| s.get("properties"))
                .and_then(|p| p.get(key))
                .and_then(|p| p.get("type"));
            match kind {
                Some(Value::String(t)) => t == "null",
                Some(Value::Array(types)) => types.iter().any(|t| t == "null"),
                _ => false,
            }
        });
    }
    arguments
}

pub async fn call(ctx: &ServiceCtx, name: &str, arguments: Value) -> Result<Value, CommandError> {
    // Every host goes through here, the app's own automation server too.
    if window_only(name) && !ctx.caller.shows_host_paths() {
        return Err(CommandError::new(
            crate::ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        ));
    }
    crate::share_sync::ensure_started(&ctx.store);
    let spec = crate::catalog::registry().lookup(name);
    let arguments = without_null_arguments(name, spec.map(|s| &s.input_schema), arguments);
    let secrets = spec
        .map(|spec| crate::secrets::secret_values(&spec.input_schema, &arguments))
        .unwrap_or_default();
    match GROUPS.iter().find(|(names, _)| names.contains(&name)) {
        Some((_, call)) => run_off_workers(*call, ctx, name, arguments)
            .await
            .map_err(|error| crate::secrets::scrub_error(error, &secrets))
            .map_err(|error| name_the_tool_over_a_maximum(name, error)),
        None => Err(CommandError::new(
            crate::ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        )),
    }
}

/// Tools still implemented by the app's `AutomationService::execute`. The test
/// below keeps it equal to registry minus migrated. What is left is the core
/// of the automation service itself, which needs its internal state rather than
/// a service seam:
/// - `get_automation_audit`: reads the service's own audit ring (the same one
///   `Registry::dispatch` writes through `AuditGuard`).
/// - `wait_for`: observes the service's playback update channel, download jobs
///   and analysis state and holds the call open until a condition holds.
/// - `get_capabilities`: describes the service's own scope, user permissions,
///   frontend readiness and discovery state.
/// - `get_app_status`: summarises app/frontend readiness, playback and active
///   work from the same internals.
/// - `get_network_share`, `set_network_share`, `create_share_invite`: the
///   desktop's embedded server (Share on network); host-owned state.
/// They move with the HTTP/dispatch glue (S4/S6), not into a host trait.
pub const APP_SIDE_NAMES: &[&str] = &[
    "get_automation_audit",
    "wait_for",
    "get_capabilities",
    "get_app_status",
    "get_network_share",
    "set_network_share",
    "create_share_invite",
    "list_paired_devices",
    "revoke_paired_device",
    "set_device_sync_access",
    "update_paired_device",
    "get_guest_access",
    "get_my_permissions",
    "set_guest_access",
    "give_guest_lasting_access",
    "request_device_sync_access",
    "rename_this_device",
    // Desktop-only: the saved library and download servers (keyring tokens).
    "get_server_link_status",
    "link_server",
    "get_server_visibility",
    "set_server_visibility",
    "unlink_server",
    // Bound to the serving daemon’s signed playback plan.
    "get_stream_beats",
    // Party mode (item 73c): state lives in the embedded/daemon server.
    "party_start",
    "party_end",
    "get_party",
    "set_party_settings",
    "party_block_guest",
    "party_remove_queue_item",
    "party_add_to_queue",
    "party_vote_skip",
    "party_set_paused",
    "party_control",
    "party_rename_self",
    "get_party_state",
];

#[cfg(test)]
mod tests {
    /// Work moves to other tasks, threads and timers; who asked goes along to each.
    #[tokio::test(flavor = "multi_thread")]
    async fn caller_marks_follow_work_wherever_it_moves() {
        use burrata_store::storage::{GuestSearchScope, GUEST_CALLER, NOT_OWNER};
        fn seen() -> Value {
            serde_json::json!([
                crate::dispatch::may_spend(),
                burrata_store::storage::is_non_owner_call(),
                burrata_store::storage::is_guest_call(),
                super::VISIBLE_PLAYLIST_IDS.try_with(Clone::clone).ok(),
            ])
        }
        let read = || Box::pin(async { Ok(seen()) });
        let asked = super::VISIBLE_PLAYLIST_IDS.scope(
            vec![],
            NOT_OWNER.scope(
                (),
                GUEST_CALLER.scope(
                    GuestSearchScope::default(),
                    crate::dispatch::CALLER.scope(crate::dispatch::Principal::ReadOnly, async {
                        (seen(), [(); 4].map(|_| super::CallerMarks::capture()))
                    }),
                ),
            ),
        );
        let (here, [task, blocking, thread, timer]) = asked.await;
        assert_eq!(here, serde_json::json!([false, true, true, []]));
        let spawned = tokio::spawn(task.scope(read())).await.unwrap().unwrap();
        let handle = tokio::runtime::Handle::current();
        let pooled = handle.clone();
        let blocked = tokio::task::spawn_blocking(move || pooled.block_on(blocking.scope(read())))
            .await
            .unwrap()
            .unwrap();
        let threaded = std::thread::spawn(move || handle.block_on(thread.scope(read())));
        let later = tokio::spawn(timer.scope(Box::pin(async {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            Ok(seen())
        })));
        for moved in [
            spawned,
            blocked,
            threaded.join().unwrap().unwrap(),
            later.await.unwrap().unwrap(),
        ] {
            assert_eq!(moved, here);
        }
    }

    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn a_guest_page_hydrates_only_its_rows_and_matches_the_whole_view() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let tracks: Vec<Track> = (0..23)
            .map(|n| Track {
                id: format!("youtube:{n}"),
                provider: "youtube".into(),
                provider_id: n.to_string(),
                title: format!("Song {:02}", 40 - n),
                artist: "A".into(),
                ..Default::default()
            })
            .collect();
        for ordered in [false, true] {
            let id = store
                .create_collection(if ordered { "Ordered" } else { "Set" })
                .unwrap()
                .id;
            store.add_to_collection(&id, &tracks).unwrap();
            if ordered {
                // The same song twice, apart.
                let mut again = tracks.clone();
                again.push(tracks[2].clone());
                store.replace_playlist_entries(&id, &again).unwrap();
            }
            let entries = store.collection_entries(&id).unwrap();
            let stored = store.list_tracks("collection", Some(&id)).unwrap();
            assert_eq!(stored.len(), if ordered { 24 } else { 23 });
            assert_eq!(store.collection_entry_tracks(&entries).unwrap(), stored);

            // Row 3 is hidden from the guest and row 5 shows a public result.
            let mut public = stored[5].clone();
            public.title = "Public result".into();
            public.release_date = Some("1985".into());
            let mut whole = stored.clone();
            whole[5] = public.clone();
            whole.remove(3);
            let lazy: Vec<GuestRow> = entries
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 3)
                .map(|(index, entry)| match index {
                    5 => GuestRow::Shown(Box::new(public.clone())),
                    _ => GuestRow::Stored(entry.clone()),
                })
                .collect();

            let release =
                burrata_core::release_date::ReleaseWindow::parse(Some("1985"), Some("1985"))
                    .unwrap();
            let (filtered, total) = guest_listing_page(
                GuestPlaylistRows::SourceOrder(lazy.clone()),
                |entries| store.collection_entry_tracks(entries),
                None,
                None,
                None,
                None,
                None,
                release,
                None,
                0,
                1,
            )
            .unwrap();
            assert_eq!(total, 1);
            assert_eq!(filtered[0].title, "Public result");

            type Request<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>);
            let requests: [(Request, bool); 7] = [
                ((None, None, None), true),
                ((Some("  "), Some("sourceOrder"), Some("asc")), true),
                ((None, Some("myPlays"), None), true),
                ((None, None, Some("desc")), false),
                ((None, Some("title"), None), false),
                ((Some("song 3"), None, None), false),
                ((Some("public"), None, None), false),
            ];
            for ((query, sort, direction), own_rows_only) in requests {
                for offset in (0..=whole.len() + 4).step_by(4) {
                    let hydrated = std::cell::Cell::new(0);
                    let page = |rows| {
                        guest_listing_page(
                            rows,
                            |wanted| {
                                hydrated.set(hydrated.get() + wanted.len());
                                store.collection_entry_tracks(wanted)
                            },
                            query,
                            sort,
                            direction,
                            None,
                            None,
                            None,
                            None,
                            offset,
                            4,
                        )
                        .unwrap()
                    };
                    let expected = page(GuestPlaylistRows::All(whole.clone()));
                    assert_eq!(hydrated.get(), 0);
                    let actual = page(GuestPlaylistRows::SourceOrder(lazy.clone()));
                    assert_eq!(actual, expected, "{ordered} {query:?} {sort:?} {offset}");
                    if own_rows_only {
                        assert!(hydrated.get() <= 4, "{}", hydrated.get());
                    }
                }
            }
        }
    }

    #[test]
    fn migrated_and_app_side_names_partition_the_registry() {
        let registry: BTreeSet<&str> = crate::catalog::registry()
            .list()
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        let migrated: Vec<&str> = migrated_names().collect();
        let migrated_set: BTreeSet<&str> = migrated.iter().copied().collect();
        let app_side: BTreeSet<&str> = APP_SIDE_NAMES.iter().copied().collect();
        assert_eq!(
            migrated.len(),
            migrated_set.len(),
            "duplicate migrated name"
        );
        assert_eq!(
            APP_SIDE_NAMES.len(),
            app_side.len(),
            "duplicate app-side name"
        );
        assert!(
            migrated_set.is_disjoint(&app_side),
            "name is both migrated and app-side"
        );
        let union: BTreeSet<&str> = migrated_set.union(&app_side).copied().collect();
        assert_eq!(union, registry);
    }
}

/// Contract: the cap a handler enforces with `usize_arg` for `limit` or `pageSize` is the `maximum`
/// written for that property in commands.json (the schema a client reads and the web transport
/// validates). A handler that stops earlier than its schema turns a valid page size into a toast.
#[cfg(test)]
mod page_cap_contract {
    use std::collections::BTreeMap;

    fn source_files() -> Vec<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![root.join("notes.rs"), root.join("artist_support.rs")];
        for entry in std::fs::read_dir(root.join("handlers")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
        files
    }

    #[test]
    fn handler_caps_equal_the_schema_maximum() {
        let constant = regex::Regex::new(r"const (\w+): usize = ([\d_]+);").unwrap();
        let call = regex::Regex::new(
            r#"usize_arg\(\s*&?\w+\s*,\s*"(limit|pageSize|offset)"\s*,\s*([\w:]+?)\s*\)"#,
        )
        .unwrap();
        let arm =
            regex::Regex::new(r#""([a-z0-9_]+)"((?:\s*\|\s*"[a-z0-9_]+")*)\s*(?:if [^=]*)?=>"#)
                .unwrap();
        let name = regex::Regex::new(r#""([a-z0-9_]+)""#).unwrap();
        let mut constants: BTreeMap<String, usize> = BTreeMap::new();
        constants.insert("MAX_PAGE".into(), crate::args::MAX_PAGE);
        let texts: Vec<(String, String)> = source_files()
            .into_iter()
            .map(|path| {
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    std::fs::read_to_string(path).unwrap(),
                )
            })
            .collect();
        for (_, text) in &texts {
            for found in constant.captures_iter(text) {
                if &found[1] != "MAX_PAGE" {
                    constants.insert(
                        found[1].to_owned(),
                        found[2].replace('_', "").parse().unwrap(),
                    );
                }
            }
        }
        let registry = crate::catalog::registry();
        let mut checked = 0;
        let mut wrong = Vec::new();
        for (file, text) in &texts {
            for found in call.captures_iter(text) {
                let key = &found[1];
                let cap = match found[2].replace('_', "").parse::<usize>() {
                    Ok(number) => number,
                    Err(_) => match constants.get(&found[2]) {
                        Some(number) => *number,
                        None => continue,
                    },
                };
                let start = found.get(0).unwrap().start();
                let Some(last) = arm.find_iter(&text[..start]).last() else {
                    continue;
                };
                for tool in name.captures_iter(last.as_str()) {
                    let Some(spec) = registry.lookup(&tool[1]) else {
                        continue;
                    };
                    let maximum = spec.input_schema["properties"][key]["maximum"].as_u64();
                    if let Some(maximum) = maximum {
                        checked += 1;
                        if maximum as usize != cap {
                            wrong.push(format!(
                                "{file}: {} {key}: the handler stops at {cap}, commands.json says {maximum}",
                                &tool[1]
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            checked >= 10,
            "the scan found only {checked} capped page sizes"
        );
        assert_eq!(wrong, Vec::<String>::new());
    }
}
