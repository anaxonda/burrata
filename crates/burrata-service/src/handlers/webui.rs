//! Tools that give the web UI its core subset in the UI's own argument and
//! result shapes (step U1b). Each one runs the same logic as the app's Tauri
//! command of the same name; local file paths, private URLs and similar
//! host-only fields are removed from every result, as for the other tools.
use crate::{
    artist_support::artist_credentials,
    notes::resolve_queue_sources,
    tracks::{strip_file_fields, strip_file_fields_for, strip_native_playback_fields, track_for},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::Track;
use burrata_providers::artists::{ArtistCredentials, ArtistRef};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_tracks",
    "get_tracks",
    "ui_list_tracks_page",
    "get_track_details",
    "list_assets",
    "list_assets_by_ids",
    "get_asset_by_id",
    "count_assets",
    "list_genres",
    "list_favorite_track_ids",
    "get_library_entity",
    "list_library_entity_tracks",
    "list_library_albums_for_track",
    "get_track_library_summary",
    "list_track_info_files",
    "notes_markers",
    "ui_list_library_entities",
    "list_track_files_for_recordings",
    "list_collections",
    "get_playlist_artwork",
    "get_playlist_hierarchy",
    "get_sidebar_layout",
    "get_settings",
    "get_loudness_settings",
    "set_loudness_settings",
    "get_connections",
    "get_playback_snapshot",
    "get_live_playback_estimates",
    "get_artist_releases",
    "get_artist_top_tracks",
    "get_artist_artwork",
    "search_albums",
    "list_search_sources",
    "search_source",
    "poll_search_source",
    "set_favorite",
    "create_collection",
    "rename_collection",
    "delete_collection",
    "delete_playlist",
    "remove_from_collection",
    "save_sidebar_layout",
    "playback_command",
    "session_save",
    "session_get",
    "play_on_device",
    // Web player parity (item 74): kept in a separate block to merge cleanly.
    "notes_album_summaries",
    "get_library_track_membership",
    "append_playlist_entries",
    "add_to_collection",
];

// Sessions are stored as a small index (everything but the queues) plus one
// record per device's queue, so a position save or an offer check never touches
// other queues. `clientSessions.v1` (one array holding it all) is what older
// versions wrote: it is read until the first save and left as it is.
const SESSIONS_V1_KEY: &str = "clientSessions.v1";
const SESSIONS_KEY: &str = "clientSessions.v2";
const QUEUE_KEY_PREFIX: &str = "clientSessionQueue.v2.";
const MAX_SESSIONS: usize = 20;
const MAX_SESSION_BYTES: usize = 512 * 1024;
const MAX_SESSION_QUEUE: usize = 1000;

/// Save one device's browser-player session (queue, position, settings).
/// Sessions are keyed by the device id the client chose and kept newest-first,
/// at most [`MAX_SESSIONS`]; `session_get` hands the latest to another device.
async fn session_save(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let text = |name: &str, max: usize| -> Result<String, CommandError> {
        a.get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && value.chars().count() <= max
                    && !value.chars().any(char::is_control)
            })
            .map(str::to_owned)
            .ok_or_else(|| {
                CommandError::invalid_argument(format!(
                    "{name} must be 1-{max} printable characters"
                ))
            })
    };
    let device_id = text("deviceId", 80)?;
    let device_name = a
        .get("deviceName")
        .and_then(Value::as_str)
        .map(|name| {
            name.chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect::<String>()
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Browser".into());
    let mut session = a
        .get("session")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| CommandError::invalid_argument("session must be an object"))?;
    // A small pagehide request can outlive navigation even for large queues.
    // Only withdraw this tab's offer, never a newer one from the same profile.
    if let Some(id) = session.get("withdrawOfferId").and_then(Value::as_str) {
        let _guard = ctx.mutations.lock().await;
        let mut sessions = load_index(ctx)?;
        if withdraw_offer(&mut sessions, &device_id, id) {
            save_index(ctx, sessions, Vec::new())?;
        }
        return Ok(json!({"deviceId": device_id}));
    }
    // A position save names the queue already stored instead of resending it.
    if session.get("queue").is_none() && session.get("queueRef").is_some_and(Value::is_string) {
        strip_file_fields(&mut session);
        return update_session(ctx, &device_id, &device_name, session).await;
    }
    let queue_len = session
        .get("queue")
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or_else(|| CommandError::invalid_argument("session.queue must be an array"))?;
    if queue_len > MAX_SESSION_QUEUE {
        return Err(CommandError::invalid_argument("session queue is too long"));
    }
    strip_file_fields(&mut session);
    if session.to_string().len() > MAX_SESSION_BYTES {
        return Err(CommandError::invalid_argument("session is too large"));
    }
    let named = session.get("queueRef").is_some_and(Value::is_string)
        && !session["queue"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| temporary_row(ctx, row)));
    let mut saved = put_session(ctx, &device_id, &device_name, session).await?;
    if named && saved["stale"] != true {
        saved["positionUpdates"] = json!(true);
    }
    Ok(saved)
}

/// Whether a client's queue row is a station that may not be kept: a directory station the owner
/// has not saved, whatever the row says about itself, or one marked as only being played.
fn temporary_row(ctx: &ServiceCtx, track: &Value) -> bool {
    if burrata_store::storage::is_temporary_station(&track["provenance"]) {
        return true;
    }
    let id = track["id"].as_str().unwrap_or_default();
    let listing = format!(
        "{}:{}",
        track["provider"].as_str().unwrap_or_default(),
        track["providerId"].as_str().unwrap_or_default()
    );
    // A list that cannot be read keeps nothing.
    [id, &listing]
        .iter()
        .any(|id| ctx.store.is_unsaved_station(id).unwrap_or(true))
}

/// A temporary station is never stored, whatever the client sent, and rows stored before this
/// are not handed out. The index and position follow the rows that stay.
fn drop_temporary_stations(session: &mut Value, temporary: impl Fn(&Value) -> bool) {
    let index = session["index"].as_u64().unwrap_or(0) as usize;
    let Some(queue) = session["queue"].as_array_mut() else {
        return;
    };
    let drop: Vec<bool> = queue.iter().map(temporary).collect();
    if !drop.contains(&true) {
        return;
    }
    let current = drop.get(index) == Some(&true);
    let before = drop.iter().take(index).filter(|drop| !**drop).count();
    let mut dropped = drop.iter();
    queue.retain(|_| dropped.next() != Some(&true));
    let index = before.min(queue.len().saturating_sub(1));
    session["index"] = index.into();
    if current {
        session["position"] = 0.into();
    }
}

/// Apply a save without a queue to the stored session holding the queue it
/// names. `needQueue` asks the client to send the whole session instead.
async fn update_session(
    ctx: &ServiceCtx,
    device_id: &str,
    device_name: &str,
    update: Value,
) -> Result<Value, CommandError> {
    let _guard = ctx.mutations.lock().await;
    let mut sessions = load_index(ctx)?;
    let mut update = update;
    if let Some(stored) = newer_revision(&sessions, device_id, &mut update) {
        return Ok(json!({"deviceId": device_id, "stale": true, "revision": stored}));
    }
    let Some(at) = sessions.iter().position(|entry| {
        entry["deviceId"] == device_id && entry["session"]["queueRef"] == update["queueRef"]
    }) else {
        return Ok(json!({"deviceId": device_id, "needQueue": true}));
    };
    // The save carries everything but the queue: a field it leaves out is gone, as in a full save.
    sessions.remove(at);
    let session = update;
    if session.to_string().len() > MAX_SESSION_BYTES {
        return Err(CommandError::invalid_argument("session is too large"));
    }
    let updated_at = now_millis();
    let revision = session["revision"].clone();
    sessions.insert(
        0,
        json!({"deviceId": device_id, "deviceName": device_name, "updatedAt": updated_at, "session": session}),
    );
    save_index(ctx, sessions, Vec::new())?;
    Ok(json!({"deviceId": device_id, "updatedAt": updated_at, "revision": revision}))
}

/// A browser numbers its saves (`revision`), so one that arrives after a newer
/// one (delayed, or sent as the page closed) is told apart: the stored number
/// for it, so a browser that lost count can go on above that. A save without a
/// number is taken as before and keeps the stored one.
fn newer_revision(sessions: &[Value], device_id: &str, session: &mut Value) -> Option<u64> {
    let stored = sessions
        .iter()
        .find(|entry| entry["deviceId"] == device_id)
        .and_then(|entry| entry["session"]["revision"].as_u64())?;
    match session["revision"].as_u64() {
        Some(revision) => (revision < stored).then_some(stored),
        None => {
            session["revision"] = json!(stored);
            None
        }
    }
}

/// Store `session` as the newest entry of `device_id`, unless it is older than
/// the one stored (`stale`). `revision` in the answer is the number stored now.
pub(super) async fn put_session(
    ctx: &ServiceCtx,
    device_id: &str,
    device_name: &str,
    mut session: Value,
) -> Result<Value, CommandError> {
    let sent = session["queue"].as_array().map(Vec::len);
    drop_temporary_stations(&mut session, |track| temporary_row(ctx, track));
    // The client's positions count rows that are not stored: it sends the whole queue next time.
    if session["queue"].as_array().map(Vec::len) != sent {
        if let Some(object) = session.as_object_mut() {
            object.remove("queueRef");
        }
    }
    let _guard = ctx.mutations.lock().await;
    let mut sessions = load_index(ctx)?;
    if let Some(stored) = newer_revision(&sessions, device_id, &mut session) {
        return Ok(json!({"deviceId": device_id, "stale": true, "revision": stored}));
    }
    sessions.retain(|entry| entry.get("deviceId").and_then(Value::as_str) != Some(device_id));
    let updated_at = now_millis();
    let revision = session["revision"].clone();
    sessions.insert(
        0,
        json!({"deviceId": device_id, "deviceName": device_name, "updatedAt": updated_at, "session": session}),
    );
    let dropped = sessions
        .split_off(sessions.len().min(MAX_SESSIONS))
        .iter()
        .filter_map(|entry| entry["deviceId"].as_str().map(queue_key))
        .collect();
    save_index(ctx, sessions, dropped)?;
    Ok(json!({"deviceId": device_id, "updatedAt": updated_at, "revision": revision}))
}

fn now_millis() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn queue_key(device_id: &str) -> String {
    format!("{QUEUE_KEY_PREFIX}{device_id}")
}

fn session_array(value: Option<Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(entries)) => entries,
        _ => Vec::new(),
    }
}

/// Every saved session, newest first. Entries written by this version have no
/// queue; entries still in the old format carry theirs.
fn load_index(ctx: &ServiceCtx) -> Result<Vec<Value>, CommandError> {
    let read = |key| ctx.store.get_json_preference(key).map_err(failed);
    Ok(session_array(match read(SESSIONS_KEY)? {
        Some(index) => Some(index),
        None => read(SESSIONS_V1_KEY)?,
    }))
}

/// Move queues carried inside `entries` into their own records.
fn split_queues(entries: &mut [Value]) -> Vec<(String, Value)> {
    entries
        .iter_mut()
        .filter_map(|entry| {
            let key = queue_key(entry["deviceId"].as_str()?);
            let queue = entry.get_mut("session")?.as_object_mut()?.remove("queue")?;
            Some((key, queue))
        })
        .collect()
}

fn save_index(
    ctx: &ServiceCtx,
    mut entries: Vec<Value>,
    removed: Vec<String>,
) -> Result<(), CommandError> {
    let mut set = split_queues(&mut entries);
    set.push((SESSIONS_KEY.into(), Value::Array(entries)));
    ctx.store
        .change_json_preferences(&set, &removed)
        .map_err(failed)
}

/// The first session matching `wanted`, with its queue. Only that queue is read.
pub(super) fn find_session(
    ctx: &ServiceCtx,
    wanted: impl Fn(&Value) -> bool,
) -> Result<Option<Value>, CommandError> {
    let (index, queue) = ctx
        .store
        .get_linked_json_preference(SESSIONS_KEY, |index| {
            let found = index.as_array()?.iter().find(|entry| wanted(*entry))?;
            found["deviceId"].as_str().map(queue_key)
        })
        .map_err(failed)?;
    let entries = match index {
        Some(index) => session_array(Some(index)),
        None => load_index(ctx)?,
    };
    Ok(entries
        .into_iter()
        .find(|entry| wanted(entry))
        .map(|mut entry| {
            if let Some(session) = entry["session"].as_object_mut() {
                session
                    .entry("queue")
                    .or_insert_with(|| queue.unwrap_or_else(|| json!([])));
            }
            drop_temporary_stations(&mut entry["session"], |track| temporary_row(ctx, track));
            entry
        }))
}

fn withdraw_offer(entries: &mut [Value], device: &str, offer: &str) -> bool {
    for entry in entries {
        if entry["deviceId"] == device && entry["session"]["offerId"] == offer {
            entry["session"]["offerClosed"] = json!(true);
            return true;
        }
    }
    false
}

fn live_offer(entry: &Value, excluded: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> bool {
    let Some(id) = entry["deviceId"].as_str() else {
        return false;
    };
    // An offer aimed at one device (`play_on_device`) is visible to that device only.
    if let Some(target) = entry["session"]["targetDeviceId"].as_str() {
        if excluded != Some(target) {
            return false;
        }
    }
    if id.is_empty() || Some(id) == excluded || entry["session"]["offerClosed"] == true {
        return false;
    }
    entry["updatedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|updated| {
            let age = now - updated.to_utc();
            (chrono::Duration::zero()..chrono::Duration::minutes(5)).contains(&age)
        })
}

/// Direct resume is durable. Only cross-device offers expire.
fn session_get(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let wanted = a.get("deviceId").and_then(Value::as_str);
    let excluded = a.get("excludeDeviceId").and_then(Value::as_str);
    let now = chrono::Utc::now();
    let found = find_session(ctx, |entry| match wanted {
        Some(id) => entry["deviceId"] == id,
        None => live_offer(entry, excluded, now),
    })?;
    Ok(found.map_or(Value::Null, |mut entry| {
        strip_file_fields(&mut entry);
        entry
    }))
}

/// `play_on_device`: offer a queue to one chosen paired device. The device's open Burrata page
/// sees it as "continue here" (the same offer other devices already see, but aimed at it alone).
async fn play_on_device(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let target = a
        .get("deviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| {
            !id.is_empty() && id.chars().count() <= 80 && !id.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            CommandError::invalid_argument("deviceId must be 1-80 printable characters")
        })?
        .to_owned();
    let ids: Vec<String> = a
        .get("trackIds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .filter(|ids: &Vec<String>| !ids.is_empty() && ids.len() <= MAX_SESSION_QUEUE)
        .ok_or_else(|| CommandError::invalid_argument("trackIds must list 1-1000 tracks"))?;
    let tracks = ctx.store.get_tracks(&ids).map_err(failed)?;
    if tracks.is_empty() {
        return Err(CommandError::invalid_argument(
            "none of those tracks are in the library",
        ));
    }
    let index = a
        .get("index")
        .and_then(Value::as_u64)
        .map_or(0, |i| (i as usize).min(tracks.len() - 1));
    let mut session = json!({
        "queue": tracks, "index": index, "position": 0, "repeat": "off", "shuffle": false,
        "volume": 0.8, "offerId": uuid::Uuid::new_v4().to_string(), "targetDeviceId": target,
    });
    strip_file_fields(&mut session);
    let offer = put_session(
        ctx,
        &format!("offer-for:{target}"),
        "Your computer",
        session,
    )
    .await?;
    Ok(
        json!({"offeredTo": target, "tracks": tracks_len(&ids, index), "updatedAt": offer["updatedAt"]}),
    )
}

fn tracks_len(ids: &[String], index: usize) -> Value {
    json!({"requested": ids.len(), "startsAt": index})
}

fn parse<T: DeserializeOwned>(a: &Value) -> Result<T, CommandError> {
    serde_json::from_value(a.clone()).map_err(|e| CommandError::invalid_argument(e.to_string()))
}

fn to_json<T: serde::Serialize>(value: T) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|e| CommandError::failed(e.to_string()))
}

/// Serialise and drop host-local fields (paths, local URLs).
fn safe_json<T: serde::Serialize>(ctx: &ServiceCtx, value: T) -> Result<Value, CommandError> {
    let mut value = to_json(value)?;
    strip_file_fields_for(ctx.caller, &mut value);
    Ok(value)
}

/// A discovery page keeps every field the result rows carry (a Soulseek row's `directory` and
/// `source.filename` name files on the remote peer, not on this machine); only the host paths on
/// each row's embedded `track` are removed.
pub(crate) fn discovery_page_json(
    caller: crate::tracks::CallerScope,
    page: burrata_providers::discovery::DiscoveryPage,
) -> Result<Value, CommandError> {
    let mut value = to_json(page)?;
    if let Some(rows) = value.get_mut("results").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(track) = row.get_mut("track") {
                strip_file_fields_for(caller, track);
            }
        }
    }
    Ok(value)
}

fn tracks_json(ctx: &ServiceCtx, tracks: Vec<Track>) -> Value {
    Value::Array(
        tracks
            .into_iter()
            .map(|t| track_for(ctx.caller, t))
            .collect(),
    )
}

fn view_name(view: &str) -> &str {
    if view == "collections" {
        "collection"
    } else {
        view
    }
}

fn failed(error: impl ToString) -> CommandError {
    CommandError::failed(error.to_string())
}

async fn catalog_credentials(
    ctx: &ServiceCtx,
    provider: &str,
) -> Result<ArtistCredentials, CommandError> {
    if matches!(
        provider,
        burrata_providers::youtube_music::catalog::PROVIDER
            | burrata_providers::bandcamp_artist_catalog::PROVIDER
    ) {
        return Ok(ArtistCredentials::default());
    }
    artist_credentials(ctx.connections.clone())
        .await
        .map_err(failed)
}

fn native(ctx: &ServiceCtx) -> Result<&burrata_engine::playback::PlaybackService, CommandError> {
    ctx.playback
        .as_deref()
        .filter(|playback| playback.native_enabled())
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::Unsupported,
                "Native playback is unavailable on this host",
            )
        })
}

/// The UI's artist reference. Unlike the artist tools this does not limit the
/// provider (Spotify artwork is asked for with a Spotify reference).
fn artist_field(a: &Value) -> Result<ArtistRef, CommandError> {
    let artist: ArtistRef = parse(a.get("artist").unwrap_or(&Value::Null))?;
    if artist.provider.is_empty() || artist.id.is_empty() || artist.id.len() > 128 {
        return Err(CommandError::invalid_argument(
            "artist must contain a provider and ID",
        ));
    }
    Ok(artist)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewArgs {
    view: String,
    collection_id: Option<String>,
    /// With `limit` (or `offset`) the same ordered list is cut to one page.
    limit: Option<usize>,
    offset: Option<usize>,
}

fn default_view() -> String {
    "library".into()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PageArgs {
    release_from: Option<String>,
    release_to: Option<String>,
    #[serde(default = "default_view")]
    view: String,
    collection_id: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    query: Option<String>,
    sort_field: Option<String>,
    direction: Option<String>,
    min_duration_seconds: Option<u32>,
    max_duration_seconds: Option<u32>,
    availability: Option<String>,
    provider: Option<String>,
    added_from: Option<String>,
    has_note: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntityTracksArgs {
    release_from: Option<String>,
    release_to: Option<String>,
    id: String,
    family_listing_id: Option<String>,
    query: Option<String>,
    sort: Option<String>,
    descending: Option<bool>,
    availability: Option<String>,
    min_duration: Option<f64>,
    max_duration: Option<f64>,
    saved_only: Option<bool>,
    limit: usize,
    offset: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntitiesArgs {
    kind: String,
    artist_id: Option<String>,
    artist_grouping: Option<String>,
    query: Option<String>,
    source: Option<String>,
    added_from: Option<String>,
    year: Option<String>,
    countries: Option<Vec<String>>,
    sort: Option<String>,
    descending: Option<bool>,
    limit: usize,
    offset: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchSourceArgs {
    query: String,
    source_ids: Vec<String>,
    kinds: Vec<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    isrc: Option<String>,
    search_id: Option<String>,
    request_id: Option<String>,
    exact_video_url: Option<bool>,
    uploaded: Option<String>,
}

fn discovery(ctx: &ServiceCtx) -> std::sync::Arc<burrata_providers::discovery::DiscoveryService> {
    ctx.discovery.clone().unwrap_or_else(|| {
        let service = burrata_providers::discovery::DiscoveryService::new(
            ctx.artists.clone(),
            ctx.acquisition.clone(),
            ctx.store.clone(),
            ctx.connections.clone(),
        );
        if let Some(remote) = ctx.remote_playlists.clone() {
            service.set_remote_service(remote);
        }
        std::sync::Arc::new(service)
    })
}

/// Ask the host about granted-folder files. Call with no database lock held.
fn refresh_granted_presence(paths: &[String]) {
    for path in paths {
        let gone = !burrata_core::local_source::is_file(std::path::Path::new(path));
        burrata_core::local_source::set_saf_missing(path, gone);
    }
}

fn track_info_file(mut asset: Value) -> Value {
    let presence = asset
        .get("path")
        .and_then(Value::as_str)
        .map(|path| {
            // A granted-folder file has no filesystem path: use the host check's last outcome, never `metadata`.
            if burrata_core::local_source::is_saf(std::path::Path::new(path)) {
                return if burrata_core::local_source::is_file_without_host(std::path::Path::new(
                    path,
                )) {
                    "present"
                } else {
                    "missing"
                };
            }
            match std::fs::metadata(path) {
                Ok(metadata) if metadata.is_file() => "present",
                Ok(_) => "missing",
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
                Err(_) => "unverified",
            }
        })
        .unwrap_or("unverified");
    asset["presence"] = json!(presence);
    asset
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_tracks" => {
                let args: ViewArgs = parse(&a)?;
                let tracks = ctx
                    .store
                    .list_tracks(view_name(&args.view), args.collection_id.as_deref())
                    .map_err(failed)?;
                let tracks = if args.limit.is_some() || args.offset.is_some() {
                    let limit = args.limit.unwrap_or(1000).clamp(1, 1000);
                    tracks
                        .into_iter()
                        .skip(args.offset.unwrap_or(0))
                        .take(limit)
                        .collect()
                } else {
                    tracks
                };
                Ok(tracks_json(ctx, tracks))
            }
            "get_tracks" => {
                let ids = crate::args::string_array(&a, "ids", 1000)?;
                Ok(tracks_json(
                    ctx,
                    ctx.store.get_tracks(&ids).map_err(failed)?,
                ))
            }
            "ui_list_tracks_page" => {
                let args: PageArgs = parse(&a)?;
                let release = burrata_core::release_date::ReleaseWindow::parse(
                    args.release_from.as_deref(),
                    args.release_to.as_deref(),
                )
                .map_err(CommandError::invalid_argument)?;
                if view_name(&args.view) == "collection" {
                    super::require_shared_playlist(
                        args.collection_id.as_deref().unwrap_or_default(),
                    )?;
                }
                let limit = args.limit.unwrap_or(100).clamp(1, 1000);
                let guest_rows = (view_name(&args.view) == "collection")
                    .then(|| args.collection_id.as_deref().and_then(super::guest_rows))
                    .flatten();
                if let Some(rows) = guest_rows {
                    let (tracks, total) = super::guest_listing_page(
                        rows,
                        |entries| ctx.store.collection_entry_tracks(entries),
                        args.query.as_deref(),
                        args.sort_field.as_deref(),
                        args.direction.as_deref(),
                        args.min_duration_seconds,
                        args.max_duration_seconds,
                        release,
                        args.provider.as_deref(),
                        args.offset.unwrap_or(0),
                        limit,
                    )
                    .map_err(failed)?;
                    return Ok(json!({
                        "tracks": tracks_json(ctx, tracks), "total": total, "offset": args.offset.unwrap_or(0),
                        "limit": limit, "sortAvailability": null,
                        "sortAvailabilityPending": false, "sortPending": false
                    }));
                }
                let (tracks, total, availability, sort_pending) = ctx
                    .store
                    .track_page_rows_filtered(
                        view_name(&args.view),
                        args.collection_id.as_deref(),
                        limit,
                        args.offset.unwrap_or(0),
                        args.query.as_deref(),
                        args.sort_field.as_deref(),
                        args.direction.as_deref(),
                        args.min_duration_seconds,
                        args.max_duration_seconds,
                        args.availability.as_deref(),
                        args.provider.as_deref(),
                        args.added_from.as_deref(),
                        args.has_note.unwrap_or(false),
                        true,
                        args.offset.unwrap_or(0) == 0 && view_name(&args.view) != "works",
                        true,
                        release,
                    )
                    .map_err(failed)?;
                let pending = matches!(
                    &availability,
                    Some(burrata_store::storage::SortAvailabilityState::Pending)
                );
                let sort_availability = match availability {
                    Some(burrata_store::storage::SortAvailabilityState::Ready(fields)) => {
                        Some(fields)
                    }
                    _ => None,
                };
                if sort_pending || (pending && args.offset.unwrap_or(0) == 0) {
                    if let Some(backfill) = ctx.library_backfill.as_ref() {
                        backfill.request_sort_availability();
                    }
                }
                let mut sort_availability = to_json(sort_availability)?;
                strip_file_fields_for(ctx.caller, &mut sort_availability);
                let tracks: Vec<_> = tracks
                    .into_iter()
                    .filter_map(|row| {
                        let mut track = track_for(ctx.caller, row.track?);
                        if let Some(id) = row.playlist_entry_id {
                            track["playlistEntryId"] = json!(id);
                        }
                        Some(track)
                    })
                    .collect();
                Ok(json!({
                    "tracks": tracks, "total": total, "offset": args.offset.unwrap_or(0),
                    "limit": limit, "sortAvailability": sort_availability,
                    "sortAvailabilityPending": pending, "sortPending": sort_pending
                }))
            }
            "get_track_details" => {
                let track: Track = parse(a.get("track").unwrap_or(&Value::Null))?;
                if track
                    .provenance
                    .get("browserImport")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    return Ok(track_for(
                        ctx.caller,
                        ctx.store.cache_track(&track).map_err(failed)?,
                    ));
                }
                if let Some(mut cached) = ctx.store.get_track(&track.id).map_err(failed)? {
                    if cached
                        .provenance
                        .get("detailsFetchedAt")
                        .and_then(Value::as_str)
                        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                        .is_some_and(|date| {
                            chrono::Utc::now().signed_duration_since(date).num_days() < 7
                        })
                    {
                        cached.rank = track.rank;
                        return Ok(track_for(ctx.caller, cached));
                    }
                }
                let mut details = burrata_providers::providers::provider(&track.provider)
                    .map_err(failed)?
                    .get_track_details(&track)
                    .await
                    .map_err(failed)?;
                if !details.provenance.is_object() {
                    details.provenance = json!({});
                }
                details.provenance["detailsFetchedAt"] = json!(chrono::Utc::now().to_rfc3339());
                Ok(track_for(
                    ctx.caller,
                    ctx.store.cache_track(&details).map_err(failed)?,
                ))
            }
            "list_assets" => safe_json(ctx, ctx.store.list_assets().map_err(failed)?),
            "list_assets_by_ids" => {
                let ids = crate::args::string_array(&a, "assetIds", 1000)?;
                safe_json(ctx, ctx.store.list_assets_by_ids(&ids).map_err(failed)?)
            }
            "get_asset_by_id" => {
                let id = crate::args::str_arg(&a, "assetId", 300)?;
                safe_json(ctx, ctx.store.get_asset_by_id(&id).map_err(failed)?)
            }
            "count_assets" => to_json(ctx.store.count_assets().map_err(failed)?),
            "list_genres" => {
                let id = crate::args::str_arg(&a, "providerId", 80)?;
                to_json(
                    burrata_providers::providers::provider(&id)
                        .map_err(failed)?
                        .list_genres(),
                )
            }
            "list_favorite_track_ids" => {
                if a["radioObservations"] == true {
                    to_json(ctx.store.favorite_radio_observations().map_err(failed)?)
                } else {
                    to_json(ctx.store.list_favorite_track_ids().map_err(failed)?)
                }
            }
            "get_library_entity" => {
                let id = crate::args::str_arg(&a, "id", 300)?;
                let derived = a.get("includeDerived").and_then(Value::as_bool) == Some(true);
                let entity = if derived {
                    ctx.store.library_entity_status(&id)
                } else {
                    ctx.store.library_saved_entity_status(&id)
                }
                .map_err(failed)?;
                safe_json(ctx, entity)
            }
            "list_library_entity_tracks" => {
                let args: EntityTracksArgs = parse(&a)?;
                let release = burrata_core::release_date::ReleaseWindow::parse(
                    args.release_from.as_deref(),
                    args.release_to.as_deref(),
                )
                .map_err(CommandError::invalid_argument)?;
                let limit = args.limit.clamp(1, 1000);
                let page = if let Some(listing_id) = args.family_listing_id.as_deref() {
                    ctx.store.list_library_album_family_tracks(
                        listing_id,
                        args.query.as_deref().unwrap_or(""),
                        args.sort.as_deref().unwrap_or("sourceOrder"),
                        args.descending.unwrap_or(false),
                        args.availability.as_deref().unwrap_or("all"),
                        args.min_duration,
                        args.max_duration,
                        limit,
                        args.offset,
                        release,
                    )
                } else {
                    ctx.store.list_library_entity_tracks_with_scope(
                        &args.id,
                        args.query.as_deref().unwrap_or(""),
                        args.sort.as_deref().unwrap_or("sourceOrder"),
                        args.descending.unwrap_or(false),
                        args.availability.as_deref().unwrap_or("all"),
                        args.min_duration,
                        args.max_duration,
                        limit,
                        args.offset,
                        args.saved_only == Some(true),
                        release,
                    )
                }
                .map_err(failed)?;
                safe_json(ctx, page)
            }
            "list_library_albums_for_track" => {
                let id = crate::args::str_arg(&a, "listingId", 300)?;
                safe_json(
                    ctx,
                    ctx.store
                        .list_library_albums_for_track(&id)
                        .map_err(failed)?,
                )
            }
            "get_track_library_summary" => {
                let id = crate::args::str_arg(&a, "trackId", 300)?;
                let artist = crate::args::optional_str_arg(&a, "songArtist", 500)?;
                let title = crate::args::optional_str_arg(&a, "songTitle", 500)?;
                to_json(
                    ctx.history
                        .track_library_summary_for_song(
                            &ctx.store,
                            &id,
                            artist.as_deref(),
                            title.as_deref(),
                        )
                        .map_err(failed)?,
                )
            }
            "list_track_info_files" => {
                let id = crate::args::str_arg(&a, "trackId", 300)?;
                let files = ctx.store.list_track_files(&id).map_err(failed)?;
                // A granted-folder file is only known to be gone once the host
                // has been asked; a stale "present" hides Locate and Remove.
                let granted: Vec<String> = files
                    .iter()
                    .filter(|file| {
                        burrata_core::local_source::is_saf(std::path::Path::new(&file.path))
                    })
                    .map(|file| file.path.clone())
                    .collect();
                if !granted.is_empty() {
                    let _ = tokio::task::spawn_blocking(move || {
                        refresh_granted_presence(&granted);
                    })
                    .await;
                }
                let mut files = to_json(files)?;
                if let Some(items) = files.as_array_mut() {
                    for item in items.iter_mut() {
                        *item = track_info_file(item.take());
                    }
                }
                strip_file_fields_for(ctx.caller, &mut files);
                Ok(files)
            }
            "list_track_files_for_recordings" => {
                let ids = crate::args::string_array(&a, "recordingIds", 1000)?;
                safe_json(
                    ctx,
                    ctx.store
                        .list_track_files_for_recordings(&ids)
                        .map_err(failed)?,
                )
            }
            "notes_album_summaries" => {
                let albums = a
                    .get("albums")
                    .and_then(Value::as_array)
                    .ok_or_else(|| CommandError::invalid_argument("albums must be an array"))?;
                Ok(Value::Array(crate::notes::album_note_summaries(
                    &ctx.store, albums,
                )?))
            }
            "get_library_track_membership" => {
                let tracks: Vec<Track> =
                    parse(a.get("tracks").ok_or_else(|| {
                        CommandError::invalid_argument("tracks must be an array")
                    })?)?;
                let store = ctx.store.clone();
                let saved =
                    tokio::task::spawn_blocking(move || store.library_track_membership(&tracks))
                        .await
                        .map_err(|_| CommandError::failed("The operation did not finish"))?
                        .map_err(failed)?;
                Ok(json!(saved))
            }
            "append_playlist_entries" | "add_to_collection" => {
                // The UI's own arguments: `collectionId` and `tracks`. The
                // older `playlistId` and `trackIds` still work.
                let playlist_id = match crate::args::optional_str_arg(&a, "collectionId", 300)? {
                    Some(id) => id,
                    None => crate::args::str_arg(&a, "playlistId", 300)?,
                };
                if name == "append_playlist_entries" && a.get("undoTokens").is_some() {
                    if a.get("tracks").is_some()
                        || a.get("trackIds").is_some()
                        || super::GUEST_CATALOG.try_with(|_| ()).is_ok()
                    {
                        return Err(CommandError::invalid_argument(
                            "Undo is unavailable for this request.",
                        ));
                    }
                    let tokens = crate::args::string_array(&a, "undoTokens", 500)?;
                    let _guard = ctx.mutations.lock().await;
                    let restored =
                        crate::shared::undo_playlist_removal(&ctx.store, &playlist_id, &tokens)
                            .map_err(failed)?;
                    ctx.notify_library();
                    return Ok(json!({"playlistId":playlist_id,"restored":restored}));
                }
                let tracks: Vec<Track> = match a.get("tracks") {
                    Some(value) => parse(value)?,
                    None => {
                        let ids = crate::args::string_array(&a, "trackIds", 500)?;
                        let mut found = Vec::with_capacity(ids.len());
                        for id in &ids {
                            found.push(ctx.store.get_track(id).map_err(failed)?.ok_or_else(
                                || {
                                    CommandError::new(
                                        ErrorCode::NotFound,
                                        format!("Track was not found: {id}"),
                                    )
                                },
                            )?);
                        }
                        found
                    }
                };
                if tracks.is_empty() {
                    return Err(CommandError::invalid_argument("tracks must not be empty"));
                }
                if tracks.len() > 500 {
                    return Err(CommandError::invalid_argument(
                        "At most 500 tracks at a time",
                    ));
                }
                // A synced playlist is edited through its personal copy, in the app and on a server.
                let edit = ctx.playlist_edit.clone();
                let unique = name == "add_to_collection";
                let _guard = ctx.mutations.lock().await;
                let store = ctx.store.clone();
                let appended = tracks.len();
                // The blocking thread has no task-locals: say again that a guest is adding.
                let guest = super::GUEST_CATALOG.try_with(|_| ()).is_ok();
                let target = tokio::task::spawn_blocking(move || {
                    let add = || {
                        crate::shared::edit_collection_entries(
                            &store,
                            edit.as_deref(),
                            &playlist_id,
                            &tracks,
                            unique,
                        )
                    };
                    if guest {
                        super::GUEST_CATALOG.sync_scope((), add)
                    } else {
                        add()
                    }
                })
                .await
                .map_err(|_| CommandError::failed("The operation did not finish"))?
                .map_err(failed)?;
                ctx.notify_library();
                Ok(json!({"playlistId": target, "appended": appended}))
            }
            "notes_markers" => {
                let rows = a
                    .get("rows")
                    .and_then(Value::as_array)
                    .ok_or_else(|| CommandError::invalid_argument("rows must be an array"))?;
                let playlist = crate::args::optional_str_arg(&a, "playlistId", 300)?;
                Ok(Value::Array(crate::notes::markers_for_rows(
                    &ctx.store,
                    rows,
                    playlist.as_deref(),
                )?))
            }
            "ui_list_library_entities" => {
                let args: EntitiesArgs = parse(&a)?;
                safe_json(
                    ctx,
                    ctx.store
                        .list_library_entities_by_source(
                            &args.kind,
                            args.artist_id.as_deref(),
                            args.query.as_deref().unwrap_or(""),
                            args.source.as_deref(),
                            args.year.as_deref(),
                            args.sort.as_deref().unwrap_or("name"),
                            args.descending.unwrap_or(false),
                            args.limit.clamp(1, 1000),
                            args.offset,
                            match args.artist_grouping.as_deref() {
                                Some(value) => parse(&Value::String(value.to_owned()))?,
                                None => Default::default(),
                            },
                            args.added_from.as_deref(),
                            args.countries.as_deref(),
                        )
                        .map_err(failed)?,
                )
            }
            "list_collections" => {
                let mut collections = ctx.store.list_collection_views().map_err(failed)?;
                collections.retain(|view| super::visible_playlist(&view.collection.id));
                super::sort_playlists(&ctx.store, &a, &mut collections, |view| {
                    &view.collection.id
                })?;
                if let Some(id) = ctx.store.guest_removal_playlist() {
                    if let Some(row) = collections.iter_mut().find(|r| r.collection.id == id) {
                        row.can_undo_guest_removal = Some(true);
                    }
                }
                to_json(collections)
            }
            "get_playlist_artwork" => {
                let ids = crate::args::string_array(&a, "collectionIds", 200)?;
                let covers = if super::GUEST_CATALOG.try_with(|_| ()).is_ok() {
                    ctx.store.playlist_artwork_for_guest(&ids)
                } else {
                    ctx.store.playlist_artwork(&ids)
                };
                to_json(covers.map_err(failed)?)
            }
            "get_playlist_hierarchy" => {
                let hierarchy =
                    crate::shared::load_playlist_hierarchy(&ctx.store).map_err(failed)?;
                let ordered_roots = ctx.store.ordered_playlist_roots().map_err(failed)?;
                let mut response = to_json(hierarchy)?;
                response["orderedRootIds"] = json!(ordered_roots);
                Ok(response)
            }
            "get_sidebar_layout" => {
                let mut layout =
                    burrata_providers::sidebar_layout::load(&ctx.store).map_err(failed)?;
                super::retain_visible_sections(&mut layout);
                to_json(layout)
            }
            "get_settings" => {
                let mut settings = safe_json(ctx, ctx.store.settings().map_err(failed)?)?;
                if let Some(object) = settings
                    .as_object_mut()
                    .filter(|_| !ctx.caller.shows_host_paths())
                {
                    for key in ["playlistDirectories", "djXmlTargetMusicRoot"] {
                        object.remove(key);
                    }
                }
                Ok(settings)
            }
            "set_loudness_settings" => {
                let settings: burrata_engine::loudness_manager::LoudnessSettings =
                    parse(a.get("settings").unwrap_or(&Value::Null))?;
                let _guard = ctx.mutations.lock().await;
                to_json(
                    native_or_any(ctx)?
                        .set_loudness_settings(settings)
                        .map_err(failed)?,
                )
            }
            "get_loudness_settings" => {
                to_json(native_or_any(ctx)?.loudness_settings().map_err(failed)?)
            }
            "get_connections" => safe_json(ctx, ctx.connections.status().map_err(failed)?),
            "get_playback_snapshot" => {
                let mut snapshot = native(ctx)?.snapshot();
                if !ctx.caller.shows_host_paths() {
                    strip_native_playback_fields(&mut snapshot);
                }
                Ok(snapshot)
            }
            "get_live_playback_estimates" if a["lyrics"] == true => {
                native(ctx)?.radio_lyrics_shown();
                Ok(Value::Null)
            }
            "get_live_playback_estimates" => to_json(
                native(ctx)?
                    .live_playback_estimates(a["beats"].as_bool().unwrap_or(false))
                    .await
                    .map_err(failed)?,
            ),
            "get_artist_releases" => {
                let artist = artist_field(&a)?;
                let cursor = crate::args::cursor_arg(&a)?;
                let credentials = catalog_credentials(ctx, &artist.provider).await?;
                to_json(
                    ctx.artists
                        .get_artist_releases(&artist, cursor, &credentials)
                        .await
                        .map_err(failed)?,
                )
            }
            "get_artist_top_tracks" => {
                let artist = artist_field(&a)?;
                let cursor = crate::args::cursor_arg(&a)?;
                let mut page = burrata_providers::youtube_music::catalog::artist_top_tracks(
                    &ctx.store, &artist, cursor,
                )
                .await
                .map_err(failed)?;
                let mut items = std::mem::take(&mut page.items);
                // The artist page omits lengths; show the ones the library knows.
                // Not for guests: a filled length would show that the host has the song.
                if super::GUEST_CATALOG.try_with(|_| ()).is_err() {
                    if let Err(error) = ctx.store.fill_missing_durations(&mut items) {
                        page.warnings
                            .push(format!("Track lengths unavailable: {error}"));
                    }
                } else {
                    // A guest may only play public rows the host has kept.
                    ctx.store.cache_missing_tracks(&items).map_err(failed)?;
                }
                let mut value = to_json(&page)?;
                value["items"] = tracks_json(ctx, items);
                Ok(value)
            }
            "get_artist_artwork" => {
                let artist = artist_field(&a)?;
                // Where the person came from (for example the Spotify artist of a
                // playlist track): its image is the first fallback.
                let origin: Option<ArtistRef> = match a.get("origin") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(parse(value)?),
                };
                let name = a
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|name| name.chars().take(200).collect::<String>());
                let credentials = artist_credentials(ctx.connections.clone())
                    .await
                    .map_err(failed)?;
                let artists = ctx.artists.clone();
                let remote = ctx.remote_playlists.clone();
                let own_credentials = credentials.clone();
                // A guest reaches the host's Spotify sign-in only through a request that names
                // Spotify, which the permission check has seen.
                let spotify_closed = super::GUEST_CATALOG.try_with(|_| ()).is_ok()
                    && artist.provider != "spotify"
                    && origin
                        .as_ref()
                        .is_none_or(|origin| origin.provider != "spotify");
                let image_for = move |target: ArtistRef| -> futures_util::future::BoxFuture<
                    'static,
                    Result<Option<String>, String>,
                > {
                    let artists = artists.clone();
                    let remote = remote.clone();
                    let credentials = own_credentials.clone();
                    Box::pin(async move {
                        if target.provider == "spotify" {
                            if spotify_closed {
                                return Err("Spotify is not shared".into());
                            }
                            return match remote {
                                Some(remote) => remote.spotify_artist_artwork(&target.id).await,
                                None => Err("Spotify artwork is unavailable on this host".into()),
                            };
                        }
                        artists.get_artist_artwork(&target, &credentials).await
                    })
                };
                let image = ctx
                    .artists
                    .get_artist_artwork_chained(
                        &artist,
                        origin.as_ref(),
                        name.as_deref(),
                        &credentials,
                        &image_for,
                    )
                    .await
                    .map_err(failed)?;
                let source = image
                    .as_ref()
                    .and_then(|_| ctx.artists.artist_artwork_source(&artist, origin.as_ref()));
                Ok(json!({"imageUrl": image, "source": source}))
            }
            "search_albums" => {
                let query = crate::args::str_arg(&a, "query", 300)?;
                let page = crate::args::usize_arg(&a, "page", 200)?.map(|p| p as u32);
                let candidate_only = a.get("candidateOnly").and_then(Value::as_bool) == Some(true);
                let credentials = artist_credentials(ctx.connections.clone())
                    .await
                    .map_err(failed)?;
                if candidate_only && page.unwrap_or(1) == 1 {
                    to_json(
                        ctx.artists
                            .search_album_candidates(&query, &credentials)
                            .await
                            .map_err(failed)?,
                    )
                } else {
                    to_json(
                        ctx.artists
                            .search_albums(&query, page.unwrap_or(1), &credentials)
                            .await
                            .map_err(failed)?,
                    )
                }
            }
            "list_search_sources" => to_json(
                burrata_providers::discovery::source_registry_with_remote(
                    &ctx.connections,
                    ctx.remote_playlists.as_deref(),
                )
                .await
                .map_err(failed)?,
            ),
            "search_source" => {
                let args: SearchSourceArgs = parse(&a)?;
                let service = discovery(ctx);
                let run = || async {
                    let mut page = burrata_providers::discovery::search_source(
                        &service,
                        args.query,
                        args.source_ids,
                        args.kinds,
                        args.cursor,
                        args.limit,
                        args.isrc,
                        args.search_id,
                        args.exact_video_url.unwrap_or_default(),
                        args.uploaded,
                    )
                    .await?;
                    for result in &mut page.results {
                        // The library's rows are stored already, and a guest's copy of one
                        // is cut down: saving it would fail or overwrite the host's row.
                        if result.source_id == "library" {
                            continue;
                        }
                        if let Some(track) = &result.track {
                            result.track = Some(crate::shared::catalog_result(&ctx.store, track)?);
                        }
                    }
                    Ok(page)
                };
                let page = match ctx.provider_reads.as_ref() {
                    Some(reads) => reads.run(args.request_id, run).await,
                    None => run().await,
                }
                .map_err(failed)?;
                discovery_page_json(ctx.caller, page)
            }
            "poll_search_source" => {
                let search_id = crate::args::str_arg(&a, "searchId", 300)?;
                let source_id = crate::args::str_arg(&a, "sourceId", 80)?;
                discovery_page_json(
                    ctx.caller,
                    burrata_providers::discovery::poll_search_source(
                        &discovery(ctx),
                        &search_id,
                        &source_id,
                    )
                    .await
                    .map_err(failed)?,
                )
            }
            "set_favorite" => {
                let mut track: Track = parse(a.get("track").unwrap_or(&Value::Null))?;
                let value = a
                    .get("value")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("value must be a boolean"))?;
                let observation = crate::radio_song::prepare_broadcast(&mut track);
                // A liked radio song is stored as its catalog recording so it plays on every device.
                if value {
                    if let crate::radio_song::Resolution::Resolved(catalog) =
                        crate::radio_song::resolve(
                            &ctx.store,
                            &ctx.artists,
                            &ctx.acquisition,
                            &ctx.connections,
                            &track,
                        )
                        .await
                    {
                        track = *catalog;
                    }
                }
                let _guard = ctx.mutations.lock().await;
                let store = ctx.store.clone();
                let acquisition = ctx.acquisition.clone();
                tokio::task::spawn_blocking(move || {
                    let _library_write = store.try_library_write()?;
                    burrata_providers::playlist_preferences::set_observed_favorite(
                        &store,
                        &track,
                        value,
                        observation.as_deref(),
                    )?;
                    if value {
                        burrata_providers::source_preparation::schedule(acquisition, vec![track]);
                    }
                    Ok::<(), String>(())
                })
                .await
                .map_err(failed)?
                .map_err(failed)?;
                ctx.notify_library();
                Ok(Value::Null)
            }
            "create_collection" => {
                let name = crate::args::str_arg(&a, "name", 300)?;
                let _guard = ctx.mutations.lock().await;
                let _library_write = ctx.store.try_library_write().map_err(failed)?;
                let collection = ctx.store.create_collection(&name).map_err(failed)?;
                ctx.notify_library();
                to_json(collection)
            }
            "rename_collection" => {
                let id = crate::args::str_arg(&a, "collectionId", 300)?;
                let name = crate::args::str_arg(&a, "name", 300)?;
                let edit = playlist_edit(ctx)?;
                let _guard = ctx.mutations.lock().await;
                let _library_write = ctx.store.try_library_write().map_err(failed)?;
                let target = edit
                    .ensure_editable_collection(&ctx.store, &id)
                    .map_err(failed)?;
                let collection = ctx
                    .store
                    .rename_collection(&target, &name)
                    .map_err(failed)?;
                ctx.notify_library();
                to_json(collection)
            }
            "delete_collection" | "delete_playlist" => {
                let id = crate::args::str_arg(&a, "collectionId", 300)?;
                let _guard = ctx.mutations.lock().await;
                let _library_write = ctx.store.try_library_write().map_err(failed)?;
                let collection = ctx.store.delete_collection(&id).map_err(failed)?;
                ctx.notify_library();
                to_json(collection)
            }
            "remove_from_collection" => {
                let id = crate::args::str_arg(&a, "collectionId", 300)?;
                let track_ids = crate::args::string_array(&a, "trackIds", 5000)?;
                let edit = playlist_edit(ctx)?;
                let _guard = ctx.mutations.lock().await;
                let _library_write = ctx.store.try_library_write().map_err(failed)?;
                let target = if crate::shared::remove_in_place(&ctx.store, &id).map_err(failed)? {
                    id
                } else {
                    edit.ensure_editable_collection(&ctx.store, &id)
                        .map_err(failed)?
                };
                ctx.store
                    .remove_from_collection(&target, &track_ids)
                    .map_err(failed)?;
                burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
                    &ctx.store, &target,
                )
                .map_err(failed)?;
                ctx.notify_library();
                Ok(json!(target))
            }
            "save_sidebar_layout" => {
                let layout = parse(a.get("layout").unwrap_or(&Value::Null))?;
                let _guard = ctx.mutations.lock().await;
                let saved =
                    burrata_providers::sidebar_layout::save(&ctx.store, layout).map_err(failed)?;
                to_json(saved)
            }
            "session_save" => session_save(ctx, &a).await,
            "session_get" => session_get(ctx, &a),
            "play_on_device" => play_on_device(ctx, &a).await,
            "playback_command" => {
                let mut command = a
                    .get("command")
                    .cloned()
                    .filter(Value::is_object)
                    .ok_or_else(|| CommandError::invalid_argument("command must be an object"))?;
                if command["action"] == "play_directory_radio" {
                    let owner = super::radio::directory_owner(ctx).ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::PermissionDenied,
                            "Directory tuning requires the owner.",
                        )
                    })?;
                    let mut result = native(ctx)?
                        .execute_directory_radio(owner, command)
                        .await
                        .map_err(failed)?;
                    strip_native_playback_fields(&mut result);
                    return Ok(result);
                }
                if command["action"] == "resolve_artist_library" {
                    if command["fromView"]["view"] != "artistLibrary" {
                        return Err(CommandError::invalid_argument(
                            "An artist library view is required",
                        ));
                    }
                    let _view_lease = crate::play_view::expand_for_play(ctx, &mut command).await?;
                    let mut result =
                        json!({"tracks": command["tracks"], "index": command["index"]});
                    strip_native_playback_fields(&mut result);
                    return Ok(result);
                }
                let _view_lease = crate::play_view::expand_for_play(ctx, &mut command).await?;
                resolve_queue_sources(&ctx.store, &mut command);
                let result = native(ctx)?.execute(command).await.map_err(failed)?;
                let mut result = result;
                strip_native_playback_fields(&mut result);
                Ok(result)
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

fn native_or_any(
    ctx: &ServiceCtx,
) -> Result<&burrata_engine::playback::PlaybackService, CommandError> {
    ctx.playback.as_deref().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Playback is unavailable on this host",
        )
    })
}

fn playlist_edit(
    ctx: &ServiceCtx,
) -> Result<std::sync::Arc<dyn crate::PlaylistEditHost>, CommandError> {
    ctx.playlist_edit
        .clone()
        .ok_or_else(|| CommandError::failed("Playlist editing is unavailable"))
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    #[test]
    fn handoff_expires_and_excludes_self() {
        let now = chrono::Utc::now();
        let mut entry = json!({"deviceId":"a","updatedAt":now});
        assert!(live_offer(&entry, Some("b"), now));
        assert!(!live_offer(&entry, Some("a"), now));
        assert!(!live_offer(
            &entry,
            None,
            now + chrono::Duration::minutes(5)
        ));
        entry["updatedAt"] = json!("invalid");
        assert!(!live_offer(&entry, None, now));
    }

    #[test]
    fn an_offer_aimed_at_a_device_is_seen_by_that_device_only() {
        let now = chrono::Utc::now();
        let entry =
            json!({"deviceId":"offer-for:b","updatedAt":now,"session":{"targetDeviceId":"b"}});
        assert!(live_offer(&entry, Some("b"), now));
        assert!(!live_offer(&entry, Some("c"), now));
        assert!(!live_offer(&entry, None, now));
    }

    #[test]
    fn handoff_disconnect_only_withdraws_matching_offer_and_keeps_queue() {
        let now = chrono::Utc::now();
        let mut entries = [json!({"deviceId":"a","updatedAt":now,
            "session":{"offerId":"new","queue":[{"id":"track"}]}})];
        assert!(!withdraw_offer(&mut entries, "a", "old"));
        assert!(!withdraw_offer(&mut entries, "b", "new"));
        assert!(live_offer(&entries[0], None, now));
        assert!(withdraw_offer(&mut entries, "a", "new"));
        assert!(!live_offer(&entries[0], None, now));
        assert_eq!(entries[0]["session"]["queue"][0]["id"], "track");
    }
}

#[cfg(test)]
mod discovery_shape_tests {
    use super::*;
    use burrata_providers::discovery::{DiscoveryPage, DiscoveryResult};

    fn page() -> DiscoveryPage {
        DiscoveryPage {
            source_id: "soulseek".into(),
            results: vec![DiscoveryResult {
                id: "r1".into(),
                kind: "track".into(),
                source_id: "soulseek".into(),
                title: "Song".into(),
                subtitle: None,
                url: None,
                artwork_url: None,
                track: None,
                data: json!({
                    "peer": "someone",
                    "directory": "Music/Artist/Album",
                    "source": {"kind": "soulseek", "username": "someone", "filename": "01 Song.flac"},
                }),
            }],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        }
    }

    #[test]
    fn discovery_pages_keep_remote_file_names_like_the_typed_result() {
        let typed = serde_json::to_value(page()).unwrap();
        assert_eq!(
            discovery_page_json(crate::tracks::CallerScope::Remote, page()).unwrap(),
            typed
        );
    }
}

#[cfg(test)]
mod track_info_presence_tests {
    use super::{refresh_granted_presence, track_info_file};
    use serde_json::json;

    #[test]
    fn a_granted_folder_file_the_host_cannot_open_is_reported_missing() {
        // No host opener is registered in this test, so the open fails.
        let path = "saf://presence-test-folder/Audio/gone.m4a";
        refresh_granted_presence(&[path.to_owned()]);
        assert_eq!(
            track_info_file(json!({ "path": path }))["presence"],
            "missing"
        );
        burrata_core::local_source::set_saf_missing(path, false);
    }

    #[test]
    fn a_granted_folder_file_is_not_reported_missing_because_it_has_no_filesystem_path() {
        let path = "saf://presence-test-folder/Audio/song.m4a";
        let present = track_info_file(json!({ "path": path }));
        assert_eq!(present["presence"], "present");
        burrata_core::local_source::set_saf_missing(path, true);
        let missing = track_info_file(json!({ "path": path }));
        assert_eq!(missing["presence"], "missing");
        burrata_core::local_source::set_saf_missing(path, false);
    }
}

#[cfg(test)]
mod session_storage_tests {
    use super::*;

    #[test]
    fn queues_leave_the_index_and_position_data_stays() {
        let mut entries = vec![
            json!({"deviceId":"a","session":{"queue":[{"id":"1"}],"queueRef":"r","position":4}}),
            json!({"deviceId":"b","session":{"position":9}}),
        ];
        let queues = split_queues(&mut entries);
        assert_eq!(
            queues,
            vec![("clientSessionQueue.v2.a".to_string(), json!([{"id":"1"}]))]
        );
        assert_eq!(entries[0]["session"], json!({"queueRef":"r","position":4}));
        assert_eq!(entries[1]["session"], json!({"position":9}));
    }
}

#[cfg(test)]
mod temporary_station_tests {
    use super::*;

    #[test]
    fn a_saved_browser_session_leaves_temporary_stations_out() {
        let song = |id: &str| json!({"id": id});
        let station = json!({"id":"radio:rb:x","provenance":{"temporaryRadio":true}});
        for (queue, index, kept, at, position) in [
            (
                vec![station.clone(), song("a"), song("b")],
                2,
                vec!["a", "b"],
                1,
                30,
            ),
            (
                vec![song("a"), station.clone(), song("b")],
                1,
                vec!["a", "b"],
                1,
                0,
            ),
            (vec![song("a"), station.clone()], 1, vec!["a"], 0, 0),
            (vec![station.clone()], 0, vec![], 0, 0),
        ] {
            let mut session = json!({"queue": queue, "index": index, "position": 30});
            drop_temporary_stations(&mut session, |track| {
                burrata_store::storage::is_temporary_station(&track["provenance"])
            });
            let ids: Vec<&str> = session["queue"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|track| track["id"].as_str())
                .collect();
            assert_eq!(ids, kept);
            assert_eq!(session["index"], at);
            assert_eq!(session["position"], position);
        }
    }

    // The mark has to reach the checks: both sanitizers drop keys by their ending.
    #[test]
    fn the_sanitizers_keep_the_temporary_mark() {
        let row = json!({"provenance":{"temporaryRadio":true, "localPath":"/x"}});
        for strip in [
            strip_file_fields,
            crate::tracks::strip_native_playback_fields,
        ] {
            let mut value = row.clone();
            strip(&mut value);
            assert!(burrata_store::storage::is_temporary_station(
                &value["provenance"]
            ));
        }
    }
}
