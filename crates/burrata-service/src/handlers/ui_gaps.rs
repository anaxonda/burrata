//! Tools for the UI commands the desktop answered itself and the web and
//! Android clients could not reach: local matching of catalog rows, library
//! saves, search-result preparation and the autotag and playlist-connection
//! reads. The logic is shared with the Tauri commands through `crate::ui_gaps`;
//! results never carry host paths.
use crate::{
    args::{optional_str_arg, str_arg, string_array, usize_arg},
    tracks::{required_track, strip_native_playback_fields},
    ui_gaps, BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::Track;
use burrata_store::storage::library::LibraryEntity;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "connect_remote_playlist_provider",
    "disconnect_remote_playlist_provider",
    "preview_import_tracks",
    "load_browser_import",
    "check_downloads_page",
    "preview_unsorted_library_entries",
    "remove_unsorted_library_entries",
    "match_artist_playback_sources",
    "list_artist_local_assets_page",
    "list_release_owned_tracks",
    "resolve_youtube_link",
    "catalog_search_verified_playback_links",
    "inspect_youtube_source",
    "load_youtube_video_description",
    "enrich_search_result",
    "prepare_search_result_sources",
    "set_disposition",
    "save_library_artist",
    "save_library_album",
    "remove_library_entity_save",
    "get_autotag_settings",
    "save_autotag_settings",
    "remote_playlist_connection_status",
    "resolve_radio_song",
    "record_radio_song_playback",
    "find_soulseek_album_candidates",
    "merge_recordings",
    "get_playback_waveform",
    "list_local_album_matches",
    "set_local_album_match",
    "enrich_chapters",
    "register_chapter_track",
    "migrate_radio_songs",
    "get_chart",
    "list_snapshots",
    "load_snapshot",
    "read_analysis_cache_record",
    "write_analysis_cache_record",
    "get_musicbrainz_recording_credits",
    "list_track_prefix",
    "local_ownership",
    "filter_owned_for_download",
    "get_release_setup",
    "complete_release_setup",
    "set_radio_recognition",
    "get_radio_history_setting",
    "set_radio_history_setting",
    "poll_radio_station",
    "identify_radio_station",
    "load_youtube_transcript",
    "discover_pairing_host",
];

const MAX_ROWS: usize = 200;
/// The rows a view's loaded prefix can hold (the library list asks for as many rows as it has loaded).
const MAX_PREFIX_ROWS: usize = 50_000;

fn failed(error: impl std::fmt::Display) -> CommandError {
    CommandError::failed(error.to_string())
}

fn invalid(message: &str) -> CommandError {
    CommandError::invalid_argument(message)
}

fn decode<T: serde::de::DeserializeOwned>(a: &Value, key: &str) -> Result<T, CommandError> {
    serde_json::from_value(a.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|_| CommandError::invalid_argument(format!("Invalid {key}")))
}

/// Run store work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(failed)?
        .map_err(failed)
}

fn saved_tracks(ctx: &ServiceCtx, ids: &[String]) -> Result<Vec<Track>, CommandError> {
    ids.iter()
        .map(|id| required_track(&ctx.store, id))
        .collect()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let mut result = run(ctx, name, a).await?;
        if !ctx.caller.shows_host_paths() {
            strip_native_playback_fields(&mut result);
        }
        Ok(result)
    })
}

fn keeper_session(ctx: &ServiceCtx) -> Result<Arc<dyn crate::ProviderSessionHost>, CommandError> {
    ctx.provider_session
        .clone()
        .ok_or_else(|| CommandError::failed("Remote playlist service is unavailable"))
}

/// A provider card's account status read from the host's provider session status.
fn keeper_account(status: &Value, provider: &str, error: Option<&str>) -> Value {
    let key = if provider == "youtube" {
        "youtubeAccountId"
    } else {
        "spotifyAccountId"
    };
    let account = status.get(key).and_then(Value::as_str);
    json!({
        "provider": provider,
        "connected": account.is_some(),
        "accountId": account,
        "displayName": Value::Null,
        "writeSyncEnabled": false,
        "checkedAt": chrono::Utc::now().to_rfc3339(),
        "error": if account.is_some() { None } else { error },
    })
}

pub(crate) fn artist_library_tracks(
    store: &burrata_store::storage::Store,
    a: &Value,
    page: Option<(usize, usize)>,
) -> Result<(Vec<Track>, usize, std::collections::BTreeMap<String, bool>), CommandError> {
    let names = string_array(a, "names", MAX_ROWS)?;
    store
        .list_artist_library_tracks(
            &names,
            page,
            optional_str_arg(a, "query", 500)?.as_deref(),
            optional_str_arg(a, "sortField", 40)?.as_deref(),
            optional_str_arg(a, "direction", 10)?.as_deref(),
            crate::args::optional_u32_arg(a, "minDurationSeconds")?,
            crate::args::optional_u32_arg(a, "maxDurationSeconds")?,
            optional_str_arg(a, "availability", 20)?.as_deref(),
            optional_str_arg(a, "provider", 80)?.as_deref(),
            crate::args::release_window(a)?,
        )
        .map_err(failed)
}

async fn run(ctx: &ServiceCtx, name: &str, a: Value) -> Result<Value, CommandError> {
    match name {
        "match_artist_playback_sources" => {
            let names = string_array(&a, "artistNames", MAX_ROWS)?;
            let tracks: Vec<Track> = decode(&a, "sourceTracks")?;
            let store = ctx.store.clone();
            let matches =
                blocking(move || store.match_artist_playback_sources(&names, &tracks)).await?;
            Ok(json!(matches))
        }
        "list_artist_local_assets_page" => {
            let limit = usize_arg(&a, "limit", MAX_ROWS)?.unwrap_or(50);
            let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
            let scope = optional_str_arg(&a, "scope", 10)?.unwrap_or_else(|| "local".into());
            let store = ctx.store.clone();
            match scope.as_str() {
                "local" => {
                    let names = string_array(&a, "names", MAX_ROWS)?;
                    let query = optional_str_arg(&a, "query", 500)?;
                    let sort_field = optional_str_arg(&a, "sortField", 40)?;
                    let direction = optional_str_arg(&a, "direction", 10)?;
                    let availability = optional_str_arg(&a, "availability", 20)?;
                    let release = crate::args::release_window(&a)?;
                    let min = crate::args::optional_u32_arg(&a, "minDurationSeconds")?;
                    let max = crate::args::optional_u32_arg(&a, "maxDurationSeconds")?;
                    let (items, total, sort_availability) = blocking(move || {
                        store.list_artist_local_assets_page(
                            &names,
                            limit,
                            offset,
                            query.as_deref(),
                            sort_field.as_deref(),
                            direction.as_deref(),
                            min,
                            max,
                            availability.as_deref(),
                            release,
                        )
                    })
                    .await?;
                    Ok(
                        json!({"items": items, "total": total, "limit": limit.clamp(1, 200), "offset": offset, "sortAvailability": sort_availability}),
                    )
                }
                "library" => {
                    let (items, total, sort_availability) =
                        tokio::task::spawn_blocking(move || {
                            artist_library_tracks(&store, &a, Some((limit, offset)))
                        })
                        .await
                        .map_err(failed)??;
                    let items: Vec<Value> = items
                        .into_iter()
                        .map(|track| json!({"track": track}))
                        .collect();
                    Ok(
                        json!({"items": items, "total": total, "limit": limit.clamp(1, 200), "offset": offset, "sortAvailability": sort_availability, "playFromView": true}),
                    )
                }
                _ => Err(CommandError::invalid_argument(
                    "scope must be local or library",
                )),
            }
        }
        "list_release_owned_tracks" => {
            let provider = str_arg(&a, "provider", 64)?;
            let release = str_arg(&a, "releaseId", 512)?;
            let listings = string_array(&a, "listingIds", 1000)?;
            let store = ctx.store.clone();
            let owned =
                blocking(move || store.release_owned_listings(&provider, &release, &listings))
                    .await?;
            Ok(json!(owned))
        }
        "resolve_youtube_link" => {
            use burrata_providers::playback_purpose::Purpose;
            let track = super::navigation::listing(&ctx.store, &a)?;
            let purpose = if crate::dispatch::may_spend() {
                Purpose::OwnerListens
            } else {
                Purpose::Other
            };
            burrata_providers::playback_sources::youtube_link::resolve(
                &ctx.store,
                &ctx.acquisition,
                &track,
                purpose,
            )
            .await
            .map_err(failed)
        }
        "catalog_search_verified_playback_links" => {
            let tracks: Vec<Track> = decode(&a, "tracks")?;
            if tracks.len() > 64 {
                return Err(invalid("At most 64 tracks"));
            }
            let store = ctx.store.clone();
            Ok(json!(
                blocking(move || ui_gaps::verified_playback_links(&store, tracks)).await?
            ))
        }
        "inspect_youtube_source" => {
            let url = str_arg(&a, "url", 2048)?;
            Ok(json!(ui_gaps::inspect_source(&ctx.store, &url)
                .await
                .map_err(failed)?))
        }
        "load_youtube_video_description" => {
            let video_id = str_arg(&a, "videoId", 32)?;
            let settings = ctx.store.settings().map_err(failed)?;
            let request_id = optional_str_arg(&a, "requestId", 64)?;
            let (guard, receiver) = match (&ctx.provider_reads, request_id) {
                (Some(reads), Some(id)) => {
                    let guard = reads.begin(id).map_err(failed)?;
                    let receiver = guard.cancellation();
                    (Some(guard), receiver)
                }
                _ => {
                    let (_sender, receiver) = tokio::sync::watch::channel(false);
                    (None, receiver)
                }
            };
            let description = burrata_providers::acquisition::read_youtube_video_description(
                &video_id, &settings, receiver,
            )
            .await;
            drop(guard);
            Ok(json!(description))
        }
        "enrich_search_result" => {
            let track = super::navigation::listing(&ctx.store, &a)?;
            Ok(json!(ui_gaps::enrich_search_result(&ctx.store, track)
                .await
                .map_err(failed)?))
        }
        "prepare_search_result_sources" => {
            // The app names the search rows it shows; a client may name saved tracks by id instead.
            let tracks: Vec<Track> = if a.get("tracks").is_some_and(|v| !v.is_null()) {
                let rows: Vec<Track> = decode(&a, "tracks")?;
                if rows.len() > 200 {
                    return Err(invalid("Too many search results to prepare"));
                }
                rows
            } else {
                saved_tracks(ctx, &string_array(&a, "trackIds", MAX_ROWS)?)?
            };
            let queued = burrata_providers::search_result_preparation::schedule(
                ctx.acquisition.clone(),
                tracks,
            );
            Ok(json!({"scheduled": queued}))
        }
        "set_disposition" => {
            let track = super::navigation::listing(&ctx.store, &a)?;
            let value = optional_str_arg(&a, "value", 16)?;
            if value
                .as_deref()
                .is_some_and(|v| !matches!(v, "shortlist" | "reject"))
            {
                return Err(invalid("value must be shortlist, reject or null"));
            }
            let _guard = ctx.mutations.lock().await;
            ctx.store
                .set_disposition(&track, value.as_deref())
                .map_err(failed)?;
            ctx.notify_library();
            Ok(json!({"trackId": track.id, "value": value}))
        }
        "save_library_artist" => {
            let entry: LibraryEntity = decode(&a, "entry")?;
            let _guard = ctx.mutations.lock().await;
            let saved = ui_gaps::save_library_artist(&ctx.store, &ctx.artists, entry)
                .await
                .map_err(failed)?;
            ctx.notify_library();
            Ok(json!(saved))
        }
        "save_library_album" => {
            let entry: LibraryEntity = decode(&a, "entry")?;
            // The app sends its own track rows; `trackIds` names saved ones.
            let tracks: Vec<Track> = if a.get("tracks").is_some_and(|v| !v.is_null()) {
                let rows: Vec<Track> = decode(&a, "tracks")?;
                if rows.len() > 1000 {
                    return Err(invalid("At most 1000 tracks at a time"));
                }
                rows
            } else {
                saved_tracks(ctx, &string_array(&a, "trackIds", 1000)?)?
            };
            let expected = usize_arg(&a, "expectedCount", 1000)?.unwrap_or(tracks.len());
            let _guard = ctx.mutations.lock().await;
            let saved = ui_gaps::save_library_album(
                &ctx.store,
                &ctx.artists,
                entry,
                tracks.clone(),
                expected,
            )
            .await
            .map_err(failed)?;
            burrata_providers::source_preparation::schedule(ctx.acquisition.clone(), tracks);
            ctx.notify_library();
            Ok(json!(saved))
        }
        "remove_library_entity_save" => {
            let id = str_arg(&a, "id", 512)?;
            let store = ctx.store.clone();
            let _guard = ctx.mutations.lock().await;
            blocking(move || {
                let _permit = store.try_library_write()?;
                store.remove_library_entity_save(&id)
            })
            .await?;
            ctx.notify_library();
            Ok(json!({"removed": true}))
        }
        "get_autotag_settings" => autotag(ctx)?.settings().map_err(failed),
        "save_autotag_settings" => {
            let enabled = a
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("enabled must be a boolean"))?;
            let fallback = a
                .get("shazamFallback")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("shazamFallback must be a boolean"))?;
            autotag(ctx)?
                .save_settings(enabled, fallback)
                .map_err(failed)
        }
        "local_ownership" | "filter_owned_for_download" => {
            let items = serde_json::from_value(a.get("items").cloned().unwrap_or(Value::Null))
                .map_err(|_| invalid("items must be ownership items"))?;
            let store = ctx.store.clone();
            let out = if name == "local_ownership" {
                json!(crate::ownership::resolve(store, items)
                    .await
                    .map_err(failed)?)
            } else {
                json!(crate::ownership::filter_owned_for_download(store, items)
                    .await
                    .map_err(failed)?)
            };
            Ok(out)
        }
        "get_release_setup" => {
            let store = ctx.store.clone();
            let mut snapshot = blocking(move || ui_gaps::release_setup_base(&store)).await?;
            // The window also shows this computer's folders and tools.
            if ctx.caller.shows_host_paths() {
                super::restored::add_host_setup(&ctx.store, &mut snapshot)
                    .map_err(CommandError::failed)?;
            }
            Ok(snapshot)
        }
        "complete_release_setup" => {
            let enabled = a
                .get("radioRecognition")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("radioRecognition must be a boolean"))?;
            let store = ctx.store.clone();
            blocking(move || ui_gaps::complete_release_setup(&store, enabled)).await?;
            Ok(Value::Null)
        }
        "set_radio_recognition" => {
            let enabled = a
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("enabled must be a boolean"))?;
            let store = ctx.store.clone();
            blocking(move || ui_gaps::set_radio_recognition(&store, enabled)).await?;
            Ok(Value::Null)
        }
        "discover_pairing_host" => {
            let code = str_arg(&a, "code", 64)?;
            let hosts: Vec<String> = a
                .get("hosts")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|h| h.as_str().map(str::to_owned))
                        .take(8)
                        .collect()
                })
                .unwrap_or_default();
            ui_gaps::discover_pairing_host(&code, &hosts)
                .await
                .map_err(failed)
        }
        "get_radio_history_setting" => {
            let store = ctx.store.clone();
            Ok(json!(
                blocking(
                    move || burrata_engine::playback_history::include_radio_songs_in_history(
                        &store
                    )
                )
                .await?
            ))
        }
        "set_radio_history_setting" => {
            let enabled = a
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("enabled must be a boolean"))?;
            let store = ctx.store.clone();
            blocking(move || {
                burrata_engine::playback_history::set_include_radio_songs_in_history(
                    &store, enabled,
                )
            })
            .await?;
            Ok(Value::Null)
        }
        "poll_radio_station" => {
            let station_id = str_arg(&a, "stationId", 120)?;
            let recognize = a.get("recognize").and_then(Value::as_bool).unwrap_or(false);
            let enabled = ctx
                .store
                .get_json_preference("radioRecognitionEnabled.v1")
                .map_err(failed)?
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            // Playback must not change while the station is read: a native engine, or the
            // app's webview player (through the guard), is checked before and after.
            let tracked = |ctx: &ServiceCtx| -> Option<(Value, &'static str)> {
                match ctx.playback.as_ref().filter(|p| p.native_enabled()) {
                    Some(playback) => Some((playback.snapshot(), "generation")),
                    None => ctx
                        .local_guard
                        .as_ref()
                        .map(|guard| (guard.playback_tracking_snapshot(), "sourceGeneration")),
                }
            };
            if let Some(playback) = ctx.playback.as_ref().filter(|p| p.native_enabled()) {
                if let Some(metadata) = playback.delayed_radio_metadata(&station_id) {
                    if recognize && enabled && metadata.now_playing.is_none() {
                        let settings = ctx.store.playback_settings().map_err(failed)?;
                        burrata_providers::recognition_pause::set_pause_minutes(
                            settings.recognition_pause_minutes,
                        );
                        return delayed_poll(
                            metadata,
                            burrata_providers::recognition_pause::automatic_pause(),
                            playback.poll_delayed_radio(&station_id),
                        )
                        .await;
                    }
                    return Ok(json!(metadata));
                }
            }
            let before = tracked(ctx);
            let mut metadata = burrata_providers::radio::poll_radio_station(
                station_id.clone(),
                recognize && enabled,
                &ctx.store,
            )
            .await
            .map_err(failed)?;
            if let (Some((before, field)), Some((after, _))) = (before, tracked(ctx)) {
                reconcile_poll(&station_id, &before, &after, field, &mut metadata)?;
            }
            Ok(json!(metadata))
        }
        "identify_radio_station" => {
            let station_id = str_arg(&a, "stationId", 120)?;
            let capture_id = optional_str_arg(&a, "captureId", 120)?;
            // A host that plays through the engine listens to its own decoded audio; others fetch the stream.
            let metadata = match ctx.playback.as_ref().filter(|p| p.native_enabled()) {
                Some(playback) => playback
                    .identify_radio_for(&station_id, capture_id)
                    .await
                    .map_err(failed)?,
                None => burrata_providers::radio::identify_radio_station(station_id, &ctx.store)
                    .await
                    .map_err(failed)?,
            };
            Ok(json!(metadata))
        }
        "load_youtube_transcript" => {
            let video_id = str_arg(&a, "videoId", 32)?;
            let store = ctx.store.clone();
            let settings = blocking(move || store.settings()).await?;
            Ok(json!(burrata_providers::youtube_transcript::load(
                &video_id, &settings
            )
            .await
            .map_err(failed)?))
        }
        "get_chart" => {
            let provider = str_arg(&a, "providerId", 80)?;
            let url = str_arg(&a, "url", 2000)?;
            let refresh = a.get("refresh").and_then(Value::as_bool) == Some(true);
            let chart = ui_gaps::get_chart(&ctx.store, &provider, &url, refresh)
                .await
                .map_err(failed)?;
            Ok(json!(chart))
        }
        "list_snapshots" => {
            let (store, provider, url) = (
                ctx.store.clone(),
                str_arg(&a, "providerId", 80)?,
                str_arg(&a, "url", 2000)?,
            );
            Ok(json!(
                blocking(move || store.list_snapshots(&provider, &url)).await?
            ))
        }
        "load_snapshot" => {
            let (store, id) = (ctx.store.clone(), str_arg(&a, "id", 200)?);
            Ok(json!(blocking(move || store.load_snapshot(&id)).await?))
        }
        "read_analysis_cache_record" => {
            let (store, namespace, key) = (
                ctx.store.clone(),
                str_arg(&a, "namespace", 100)?,
                str_arg(&a, "key", 200)?,
            );
            Ok(json!(
                blocking(move || store.read_analysis_cache_record(&namespace, &key)).await?
            ))
        }
        "write_analysis_cache_record" => {
            let (store, namespace, key) = (
                ctx.store.clone(),
                str_arg(&a, "namespace", 100)?,
                str_arg(&a, "key", 200)?,
            );
            let payload = a
                .get("payload")
                .cloned()
                .ok_or_else(|| invalid("payload is required"))?;
            let recording = optional_str_arg(&a, "recordingId", 300)?;
            blocking(move || {
                store.write_analysis_cache_record(&namespace, &key, &payload, recording.as_deref())
            })
            .await?;
            Ok(Value::Null)
        }
        "get_musicbrainz_recording_credits" => {
            let id = str_arg(&a, "recordingId", 100)?;
            ctx.artists
                .musicbrainz_recording_credits(&id)
                .await
                .map_err(failed)
        }
        "list_track_prefix" => {
            let store = ctx.store.clone();
            let view = str_arg(&a, "view", 40)?;
            let collection = optional_str_arg(&a, "collectionId", 200)?;
            let limit = usize_arg(&a, "limit", MAX_PREFIX_ROWS)?.unwrap_or(50);
            let text = |k: &str| optional_str_arg(&a, k, 200);
            let (query, sort, direction, availability, provider, added) = (
                text("query")?,
                text("sortField")?,
                text("direction")?,
                text("availability")?,
                text("provider")?,
                text("addedFrom")?,
            );
            let min = a
                .get("minDurationSeconds")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let max = a
                .get("maxDurationSeconds")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let release = crate::args::release_window(&a)?;
            let has_note = a.get("hasNote").and_then(Value::as_bool).unwrap_or(false);
            let (rows, total) = blocking(move || {
                let (rows, total, _, _) = store.track_page_rows_filtered(
                    if view == "collections" {
                        "collection"
                    } else {
                        &view
                    },
                    collection.as_deref(),
                    limit,
                    0,
                    query.as_deref(),
                    sort.as_deref(),
                    direction.as_deref(),
                    min,
                    max,
                    availability.as_deref(),
                    provider.as_deref(),
                    added.as_deref(),
                    has_note,
                    false,
                    false,
                    false,
                    release,
                )?;
                let rows: Vec<Value> = rows.into_iter().map(|row| json!(row)).collect();
                Ok((rows, total))
            })
            .await?;
            let rows = rows
                .into_iter()
                .map(|mut row| {
                    strip_native_playback_fields(&mut row);
                    row
                })
                .collect::<Vec<_>>();
            Ok(json!({"rows": rows, "total": total, "limit": limit}))
        }
        "migrate_radio_songs" => {
            if a.get("undo").and_then(Value::as_bool) == Some(true) {
                let _guard = ctx.mutations.lock().await;
                let undone =
                    crate::radio_song::undo_migration(&ctx.store).map_err(CommandError::failed)?;
                ctx.notify_library();
                return Ok(json!({"undone": undone}));
            }
            let dry_run = a.get("dryRun").and_then(Value::as_bool) == Some(true);
            let result = crate::radio_song::migrate_saved(
                &ctx.store,
                &ctx.artists,
                &ctx.acquisition,
                &ctx.connections,
                &ctx.mutations,
                dry_run,
            )
            .await;
            if !dry_run
                && result["migrated"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
            {
                ctx.notify_library();
            }
            Ok(result)
        }
        "list_local_album_matches" => {
            let id = str_arg(&a, "localAlbumId", 512)?;
            let query = optional_str_arg(&a, "query", 200)?.unwrap_or_default();
            let store = ctx.store.clone();
            let paths = ctx.caller.shows_host_paths();
            blocking(move || ui_gaps::local_album_matches(&store, &id, &query, paths)).await
        }
        "set_local_album_match" => {
            let local = str_arg(&a, "localAlbumId", 512)?;
            let target = optional_str_arg(&a, "targetAlbumId", 512)?.unwrap_or_default();
            let decision = str_arg(&a, "decision", 16)?;
            let token = optional_str_arg(&a, "token", 200)?;
            let _guard = ctx.mutations.lock().await;
            let store = ctx.store.clone();
            let entity = blocking(move || {
                let _permit = store.try_library_write()?;
                store.set_local_album_match(&local, &target, &decision, token.as_deref())
            })
            .await?;
            ctx.notify_library();
            serde_json::to_value(entity).map_err(failed)
        }
        "enrich_chapters" => {
            let candidate: burrata_core::models::Candidate = decode(&a, "candidate")?;
            let credentials = crate::artist_support::artist_credentials(ctx.connections.clone())
                .await
                .map_err(failed)?;
            let enriched = ctx
                .artists
                .enrich_candidate_chapters(&candidate, &credentials)
                .await;
            serde_json::to_value(enriched).map_err(failed)
        }
        "register_chapter_track" => {
            let track: Track = decode(&a, "track")?;
            let _guard = ctx.mutations.lock().await;
            let saved = ui_gaps::register_chapter_track(&ctx.store, track)
                .await
                .map_err(failed)?;
            ctx.notify_library();
            let mut value = serde_json::to_value(saved).map_err(failed)?;
            if !ctx.caller.shows_host_paths() {
                strip_native_playback_fields(&mut value);
            }
            Ok(value)
        }
        "find_soulseek_album_candidates" => {
            let tracks: Vec<Track> = decode(&a, "tracks")?;
            let request_id = optional_str_arg(&a, "requestId", 64)?;
            let (guard, receiver) = match (&ctx.provider_reads, request_id) {
                (Some(reads), Some(id)) => {
                    let guard = reads.begin(id).map_err(failed)?;
                    let receiver = guard.cancellation();
                    (Some(guard), receiver)
                }
                _ => {
                    let (_sender, receiver) = tokio::sync::watch::channel(false);
                    (None, receiver)
                }
            };
            let found = ctx
                .acquisition
                .find_soulseek_album_candidates(&tracks, receiver)
                .await
                .map_err(failed);
            drop(guard);
            serde_json::to_value(found?).map_err(failed)
        }
        "merge_recordings" => {
            let primary = str_arg(&a, "primaryId", 512)?;
            let others = string_array(&a, "otherIds", 100)?;
            let _guard = ctx.mutations.lock().await;
            let store = ctx.store.clone();
            let count = others.len();
            blocking(move || store.merge_recordings(&primary, &others)).await?;
            ctx.notify_library();
            Ok(json!({"merged": count}))
        }
        "get_playback_waveform" => {
            let start = a.get("startSeconds").and_then(Value::as_f64).unwrap_or(0.0);
            let duration = a
                .get("durationSeconds")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            // Only an engine that plays on this host observes the audio; any other host has no live waveform.
            let Some(playback) = ctx.playback.clone().filter(|p| p.native_enabled()) else {
                return Ok(Value::Null);
            };
            let waveform = blocking(move || playback.waveform_snapshot(start, duration)).await?;
            serde_json::to_value(waveform).map_err(failed)
        }
        "record_radio_song_playback" => {
            let track_id = str_arg(&a, "trackId", 512)?;
            let did_fail = a
                .get("failed")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("failed must be a boolean"))?;
            let _guard = ctx.mutations.lock().await;
            ctx.store
                .record_radio_song_playback(&track_id, did_fail)
                .map_err(failed)?;
            ctx.notify_library();
            Ok(json!({"trackId": track_id, "failed": did_fail}))
        }
        "resolve_radio_song" => {
            let track = super::navigation::listing(&ctx.store, &a)?;
            let resolution = crate::radio_song::resolve(
                &ctx.store,
                &ctx.artists,
                &ctx.acquisition,
                &ctx.connections,
                &track,
            )
            .await;
            Ok(crate::radio_song::to_json(&resolution))
        }
        "connect_remote_playlist_provider" => {
            let provider = str_arg(&a, "provider", 32)?;
            let Some(service) = ctx.remote_playlists.clone() else {
                // A host with a provider session and no playlist service: open its sign-in window.
                let session = keeper_session(ctx)?;
                session.start_login(&provider).map_err(failed)?;
                return Ok(keeper_account(
                    &session.status(),
                    &provider,
                    Some("Signing in…"),
                ));
            };
            let status = service.connect(&provider).await.map_err(failed)?;
            serde_json::to_value(status).map_err(failed)
        }
        "disconnect_remote_playlist_provider" => {
            let provider = str_arg(&a, "provider", 32)?;
            let Some(service) = ctx.remote_playlists.clone() else {
                let session = keeper_session(ctx)?;
                let status = session.sign_out(&provider).await.map_err(failed)?;
                return Ok(keeper_account(&status, &provider, None));
            };
            let status = service.disconnect(&provider).map_err(failed)?;
            serde_json::to_value(status).map_err(failed)
        }
        "preview_import_tracks" => {
            let text = str_arg(&a, "text", 4_000_000)?;
            let kind = str_arg(&a, "kind", 32)?;
            let store = ctx.store.clone();
            let tracks = blocking(move || {
                store.name_imported_songs(burrata_core::imports::parse(&text, &kind)?)
            })
            .await?;
            let mut value = serde_json::to_value(tracks).map_err(failed)?;
            crate::tracks::strip_file_fields_for(ctx.caller, &mut value);
            Ok(value)
        }
        "load_browser_import" => {
            let (store, id) = (ctx.store.clone(), str_arg(&a, "id", 200)?);
            let chart = blocking(move || store.load_browser_import(&id)).await?;
            let mut value = serde_json::to_value(chart).map_err(failed)?;
            crate::tracks::strip_file_fields_for(ctx.caller, &mut value);
            Ok(value)
        }
        "check_downloads_page" => {
            let ids = string_array(&a, "trackIds", 200)?;
            let store = ctx.store.clone();
            let rows = blocking(move || store.check_downloads_page(&ids)).await?;
            let mut value = serde_json::to_value(rows).map_err(failed)?;
            crate::tracks::strip_file_fields_for(ctx.caller, &mut value);
            Ok(value)
        }
        "preview_unsorted_library_entries" => {
            let limit = usize_arg(&a, "limit", 500)?.unwrap_or(50).max(1);
            let offset = usize_arg(&a, "offset", 10_000_000)?.unwrap_or(0);
            let store = ctx.store.clone();
            let preview =
                blocking(move || store.preview_unsorted_library_entries(limit, offset)).await?;
            serde_json::to_value(preview).map_err(failed)
        }
        "remove_unsorted_library_entries" => {
            let selections: Vec<burrata_store::storage::LibraryEntrySelection> =
                decode(&a, "selections")?;
            if selections.is_empty() || selections.len() > 500 {
                return Err(invalid("Choose between 1 and 500 entries to remove"));
            }
            // The selection tokens come from preview_unsorted_library_entries: the
            // review step. The store refuses entries whose token no longer matches.
            if crate::support::dry_run_requested(&a)? {
                return Ok(crate::support::planned_change(
                    "remove_unsorted_library_entries",
                    json!({"entries": selections.len()}),
                ));
            }
            let _guard = ctx.mutations.lock().await;
            let store = ctx.store.clone();
            let result =
                blocking(move || store.remove_unsorted_library_entries(&selections)).await?;
            ctx.notify_library();
            serde_json::to_value(result).map_err(failed)
        }
        "remote_playlist_connection_status" => {
            let provider = str_arg(&a, "provider", 32)?;
            let Some(service) = ctx.remote_playlists.clone() else {
                let session = keeper_session(ctx)?;
                return Ok(keeper_account(&session.status(), &provider, None));
            };
            let status = service.connection_status(&provider).await.map_err(failed)?;
            serde_json::to_value(status).map_err(failed)
        }
        _ => Err(CommandError::new(
            ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        )),
    }
}

fn autotag(ctx: &ServiceCtx) -> Result<Arc<dyn crate::AutoTagHost>, CommandError> {
    ctx.autotag
        .clone()
        .ok_or_else(|| CommandError::failed("Autotag manager is not configured"))
}

// During a refusal, return the delayed station report without starting a capture job.
// The recognizer checks again after waiting for its gate.
async fn delayed_poll(
    metadata: burrata_providers::radio::RadioMetadata,
    pause: Option<std::time::Duration>,
    identify: impl std::future::Future<Output = Result<burrata_providers::radio::RadioMetadata, String>>,
) -> Result<Value, CommandError> {
    if pause.is_some() {
        return Ok(json!(metadata));
    }
    identify.await.map(|m| json!(m)).map_err(failed)
}

/// A station poll must not overlap a playback change; when the station is what plays, the
/// played-radio metadata is reconciled against the generation it was read for.
fn reconcile_poll(
    station_id: &str,
    before: &Value,
    after: &Value,
    field: &str,
    metadata: &mut burrata_providers::radio::RadioMetadata,
) -> Result<(), CommandError> {
    if before[field] != after[field] || before["sessionId"] != after["sessionId"] {
        return Err(failed("Playback changed during station metadata lookup"));
    }
    let active = after["trackId"]
        .as_str()
        .or_else(|| after["track"]["id"].as_str());
    if active == Some(format!("radio:{station_id}").as_str()) {
        if let Some(generation) = after[field].as_u64() {
            metadata.now_playing = burrata_providers::radio::reconcile_played_radio_metadata(
                station_id,
                generation,
                metadata.now_playing.take(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod poll_race_tests {
    use super::*;

    fn meta() -> burrata_providers::radio::RadioMetadata {
        burrata_providers::radio::RadioMetadata {
            station_read_failed: false,
            station_id: "r1".into(),
            now_playing: None,
            seconds_remaining: None,
            history: Vec::new(),
            history_available: false,
            note: String::new(),
        }
    }

    #[tokio::test]
    async fn a_paused_delayed_poll_does_not_start_identification() {
        let mut calls = 0;
        for pause in [Some(std::time::Duration::from_secs(60)), None] {
            delayed_poll(meta(), pause, async {
                calls += 1;
                Ok(meta())
            })
            .await
            .unwrap();
            assert_eq!(calls, if pause.is_some() { 0 } else { 1 });
        }
    }

    #[test]
    fn a_poll_that_overlapped_a_source_change_is_refused() {
        let before = json!({"sourceGeneration": 4, "sessionId": "s", "trackId": "radio:r1"});
        let after = json!({"sourceGeneration": 5, "sessionId": "s", "trackId": "radio:r1"});
        let error = reconcile_poll("r1", &before, &after, "sourceGeneration", &mut meta())
            .expect_err("generation changed");
        assert!(error.message.contains("Playback changed"));
        let other_session = json!({"sourceGeneration": 4, "sessionId": "t", "trackId": "radio:r1"});
        assert!(reconcile_poll(
            "r1",
            &before,
            &other_session,
            "sourceGeneration",
            &mut meta()
        )
        .is_err());
    }

    #[test]
    fn an_unchanged_playback_passes_for_the_native_and_webview_fields() {
        let native = json!({"generation": 2, "sessionId": "s", "trackId": "radio:r1"});
        assert!(reconcile_poll("r1", &native, &native, "generation", &mut meta()).is_ok());
        let webview = json!({"sourceGeneration": 9, "sessionId": "s", "track": {"id": "other"}});
        assert!(reconcile_poll("r1", &webview, &webview, "sourceGeneration", &mut meta()).is_ok());
    }
}
