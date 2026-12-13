//! Remote playlist, provider read and source inspection tools.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg, string_array},
    tracks::{required_track, safe_track},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::{Candidate, Chapter, PlaybackRange, Track};
use burrata_providers::discovery::DiscoveryService;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

pub(super) const NAMES: &[&str] = &[
    "list_remote_playlists",
    "search_remote_playlists",
    "repair_spotify_durations_public",
    "cancel_public_spotify_duration_repair",
    "public_spotify_duration_repair_running",
    "get_remote_track",
    "prepare_bandcamp_playback_source",
    "prepare_playback_catalog_identity",
    "prepare_spotify_recording_crosswalk",
    "get_remote_artist",
    "browse_remote_artist_tracks",
    "browse_youtube_channel_videos",
    "get_remote_album_tracks",
    "inspect_spotify_profile_page",
    "inspect_spotify_artist_page",
    "inspect_youtube_library_page",
    "inspect_youtube_playlist_page",
    "get_remote_playlist",
    "choose_play_anyway_source",
    "clear_user_chosen_playback_source",
    "set_preferred_track_file",
    "import_remote_playlists",
    "refresh_remote_playlist",
    "search_remote_playlist_writeback_candidates",
    "get_playlist_sync_preview",
    "apply_playlist_sync_preview",
    "get_remote_playlist_import_job",
    "cancel_remote_playlist_import",
    "poll_music_search",
    "inspect_source_chapters",
];

/// The id a provider read is registered under, so a client can cancel it: the
/// app's own `requestId` when it sends one, else a fresh one.
fn read_id(a: &Value) -> Result<String, CommandError> {
    Ok(optional_str_arg(a, "requestId", 64)?.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()))
}

fn remote_service(
    ctx: &ServiceCtx,
) -> Result<Arc<burrata_providers::remote_playlists::RemotePlaylistService>, CommandError> {
    ctx.remote_playlists
        .clone()
        .ok_or_else(|| CommandError::failed("Remote playlist service is unavailable"))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_remote_playlists" => {
                let service = remote_service(ctx)?;
                let provider = str_arg(&a, "provider", 32)?;
                let owner = optional_str_arg(&a, "ownerId", 256)?;
                let cursor = optional_str_arg(&a, "cursor", 512)?;
                let page = match &ctx.provider_reads {
                    Some(reads) => {
                        reads
                            .run(Some(read_id(&a)?), || async {
                                service
                                    .list_playlists(&provider, owner.as_deref(), cursor.as_deref())
                                    .await
                            })
                            .await
                    }
                    None => {
                        service
                            .list_playlists(&provider, owner.as_deref(), cursor.as_deref())
                            .await
                    }
                }
                .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "search_remote_playlists" => {
                let service = remote_service(ctx)?;
                let provider = str_arg(&a, "provider", 32)?;
                let query = str_arg(&a, "query", 256)?;
                let kind = optional_str_arg(&a, "kind", 32)?;
                let cursor = optional_str_arg(&a, "cursor", 512)?;
                let page = match &ctx.provider_reads {
                    Some(reads) => {
                        reads
                            .run(Some(read_id(&a)?), || async {
                                service
                                    .search(&provider, &query, kind.as_deref(), cursor.as_deref())
                                    .await
                            })
                            .await
                    }
                    None => {
                        service
                            .search(&provider, &query, kind.as_deref(), cursor.as_deref())
                            .await
                    }
                }
                .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "repair_spotify_durations_public" => {
                require_no_arguments(&a, name)?;
                let result = remote_service(ctx)?
                    .repair_spotify_durations_public()
                    .await
                    .map_err(|error| public_duration_repair_error(&error))?;
                json!({"changed":result.changed,"processed":result.processed,"complete":result.complete})
            }
            "cancel_public_spotify_duration_repair" => {
                require_no_arguments(&a, name)?;
                json!({"cancelled":remote_service(ctx)?.cancel_public_spotify_duration_repair().map_err(CommandError::failed)?})
            }
            "public_spotify_duration_repair_running" => {
                require_no_arguments(&a, name)?;
                json!({"running":remote_service(ctx)?.public_spotify_duration_repair_running()})
            }
            "get_remote_track" => {
                let service = remote_service(ctx)?;
                let provider = str_arg(&a, "provider", 16)?;
                let track_id = str_arg(&a, "trackId", 22)?;
                let track = service
                    .get_remote_track(&provider, &track_id)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"track":safe_track(track)})
            }
            "prepare_bandcamp_playback_source" => {
                let track_id = parse_catalog_identity_request(&a)?;
                let track = required_track(&ctx.store, &track_id)?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                if !burrata_providers::bandcamp_fallback::eligible(&track, &settings, false, 2) {
                    return Err(CommandError::invalid_argument(
                        "This saved recording is not eligible for Bandcamp fallback",
                    ));
                }
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Provider read registry is unavailable"))?;
                let guard = state
                    .begin(uuid::Uuid::new_v4().to_string())
                    .map_err(|_| CommandError::failed("Recording verification is unavailable"))?;
                let started = std::time::Instant::now();
                let deadline = burrata_providers::playback_sources::PlaybackDeadline::after(
                    Duration::from_secs(45),
                );
                let prepared = tokio::time::timeout_at(
                    deadline.instant(),
                    burrata_providers::bandcamp_fallback::resolve(
                        &ctx.store,
                        &ctx.acquisition,
                        &track,
                        &settings,
                        guard.cancellation(),
                        burrata_providers::playback_sources::SourceTrace::new(None, None, None)
                            .into(),
                        deadline,
                        &[],
                        true,
                    ),
                )
                .await
                .map_err(|_| CommandError::failed("Bandcamp verification timed out"))?
                .map_err(CommandError::failed)?;
                drop(guard);
                json!({"prepared":true,"provider":"bandcamp","durationSeconds":prepared.duration,"elapsedMs":started.elapsed().as_millis()})
            }
            "prepare_playback_catalog_identity" => {
                let track_id = parse_catalog_identity_request(&a)?;
                // Read an existing saved track only. The acquisition method may
                // cache proof, but this diagnostic never writes tags or playback state.
                let track = required_track(&ctx.store, &track_id)?;
                let app_state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let guard = app_state
                    .begin(uuid::Uuid::new_v4().to_string())
                    .map_err(|_| CommandError::failed("Catalog identity read is unavailable"))?;
                let started = std::time::Instant::now();
                let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
                let result = tokio::time::timeout_at(
                    deadline,
                    ctx.acquisition.prepare_catalog_duration_track(
                        &track,
                        burrata_providers::discogs_duration_orchestration::CatalogDurationPolicy {
                            matching_level: burrata_core::recording_match::MatchLevel::Balanced,
                            flexible_options:
                                burrata_core::recording_match::FlexibleMatchingOptions::default(),
                        },
                        guard.cancellation(),
                        deadline,
                    ),
                )
                .await;
                // Dropping the bounded registry guard closes its cancellation
                // sender on every return/drop path; no detached diagnostic job.
                drop(guard);
                match result {
                    Ok(Ok(prepared)) => catalog_identity_summary(
                        prepared.as_ref().map(|value| &value.track),
                        started.elapsed().as_millis(),
                    ),
                    _ => {
                        return Err(CommandError::new(
                            if tokio::time::Instant::now() >= deadline {
                                ErrorCode::Timeout
                            } else {
                                ErrorCode::OperationFailed
                            },
                            "Catalog identity preparation did not complete",
                        ));
                    }
                }
            }
            "prepare_spotify_recording_crosswalk" => {
                let track_id = spotify_id_arg(&a, "trackId")?;
                let album_id_hint = optional_str_arg(&a, "albumIdHint", 22)?;
                let musicbrainz_recording_id_hint =
                    optional_str_arg(&a, "musicBrainzRecordingIdHint", 36)?;
                if album_id_hint.as_deref().is_some_and(|id| {
                    !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) || id.len() != 22
                }) {
                    return Err(CommandError::invalid_argument(
                        "albumIdHint must be a Spotify album ID",
                    ));
                }
                if album_id_hint.is_some() && musicbrainz_recording_id_hint.is_some() {
                    return Err(CommandError::invalid_argument(
                        "Choose either albumIdHint or musicBrainzRecordingIdHint",
                    ));
                }
                if musicbrainz_recording_id_hint.as_deref().is_some_and(|id| {
                    !burrata_providers::artist_credit_aliases::valid_musicbrainz_recording_id(id)
                }) {
                    return Err(CommandError::invalid_argument(
                        "musicBrainzRecordingIdHint must be a MusicBrainz recording ID",
                    ));
                }
                let request_id = str_arg(&a, "requestId", 36)?;
                if uuid::Uuid::parse_str(&request_id).is_err() {
                    return Err(CommandError::invalid_argument("requestId must be a UUID"));
                }
                let app_state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let remote = remote_service(ctx)?;
                let artists = ctx.artists.clone();
                let guard = app_state.begin(request_id).map_err(CommandError::failed)?;
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
                if let Some(recording_id) = musicbrainz_recording_id_hint.as_deref() {
                    let status = remote
                        .prepare_spotify_artist_credit_crosswalk(
                            &artists,
                            &track_id,
                            recording_id,
                            deadline,
                            guard.cancellation(),
                        )
                        .await
                        .map_err(CommandError::failed)?;
                    drop(guard);
                    return serde_json::to_value(status).map_err(|_| {
                        CommandError::failed("Recording credit crosswalk serialization failed")
                    });
                }
                let result = remote
                    .prepare_spotify_recording_crosswalk(
                        &artists,
                        &track_id,
                        album_id_hint.as_deref(),
                        deadline,
                        guard.cancellation(),
                    )
                    .await
                    .map_err(CommandError::failed)?;
                drop(guard);
                serde_json::to_value(result)
                    .map_err(|_| CommandError::failed("Recording crosswalk serialization failed"))?
            }
            "get_remote_artist" => {
                let service = remote_service(ctx)?;
                let artist_id = spotify_id_arg(&a, "artistId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                let page = match &ctx.provider_reads {
                    Some(reads) => {
                        reads
                            .run(Some(read_id(&a)?), || async {
                                service.browse_artist(&artist_id, cursor.as_deref()).await
                            })
                            .await
                    }
                    None => service.browse_artist(&artist_id, cursor.as_deref()).await,
                }
                .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "browse_remote_artist_tracks" => {
                let service = remote_service(ctx)?;
                let artist_id = spotify_id_arg(&a, "artistId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let page = state
                    .run(Some(read_id(&a)?), || async {
                        service
                            .browse_artist_tracks(&artist_id, cursor.as_deref())
                            .await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                ctx.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(CommandError::failed)?;
                serde_json::to_value(page)
                    .map_err(|_| CommandError::failed("Artist tracks serialization failed"))?
            }
            "browse_youtube_channel_videos" => {
                let owner_id = a
                    .get("ownerId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty() && value.len() <= 2048)
                    .ok_or_else(|| {
                        CommandError::invalid_argument(
                            "ownerId must be a YouTube channel ID or URL",
                        )
                    })?
                    .to_owned();
                let cursor = match a.get("cursor") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) if value.len() <= 1024 => Some(value.clone()),
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "cursor must be a string or null",
                        ))
                    }
                };
                let limit = match a.get("limit") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .and_then(|value| usize::try_from(value).ok())
                            .ok_or_else(|| {
                                CommandError::invalid_argument(
                                    "limit must be an integer from 1 to 50",
                                )
                            })?,
                    ),
                };
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let page = state
                    .run(Some(read_id(&a)?), || async {
                        let settings = ctx.store.settings()?;
                        burrata_providers::youtube_channel::browse_youtube_channel_videos(
                            &owner_id,
                            cursor.as_deref(),
                            limit,
                            &settings,
                        )
                        .await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                ctx.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|_| {
                    CommandError::failed("YouTube channel page serialization failed")
                })?
            }
            "get_remote_album_tracks" => {
                let service = remote_service(ctx)?;
                let album_id = spotify_id_arg(&a, "albumId")?;
                let cursor = numeric_spotify_cursor_arg(&a)?;
                let page = service
                    .browse_album_tracks(&album_id, cursor.as_deref())
                    .await
                    .map_err(CommandError::failed)?;
                // Like browsed YouTube channel and remote playlist pages: register
                // the listed tracks (not in the Library) so their IDs can be played.
                ctx.store
                    .cache_missing_tracks(&page.tracks)
                    .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "inspect_spotify_profile_page" => {
                let request: burrata_providers::remote_playlists::SpotifyProfileInspectionRequest =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        CommandError::invalid_argument(
                            "Spotify profile inspection request is invalid",
                        )
                    })?;
                request
                    .normalized_owner_id()
                    .map_err(CommandError::invalid_argument)?;
                if request.summary_mode() {
                    request
                        .summary_limit()
                        .map_err(CommandError::invalid_argument)?;
                } else {
                    request
                        .page_bounds()
                        .map_err(CommandError::invalid_argument)?;
                }
                let service = remote_service(ctx)?;
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .run(Some(read_id(&a)?), || async {
                        service.inspect_spotify_profile_page(&request).await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    CommandError::failed("Spotify profile inspection serialization failed")
                })?
            }
            "inspect_spotify_artist_page" => {
                let request: burrata_providers::remote_playlists::SpotifyArtistInspectionRequest =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        CommandError::invalid_argument(
                            "Spotify artist inspection request is invalid",
                        )
                    })?;
                request.validate().map_err(CommandError::invalid_argument)?;
                let service = remote_service(ctx)?;
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .run(Some(read_id(&a)?), || async {
                        service.inspect_spotify_artist_page(&request).await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    CommandError::failed("Spotify artist inspection serialization failed")
                })?
            }
            "inspect_youtube_library_page" => {
                if !a.as_object().is_some_and(|object| object.is_empty()) {
                    return Err(CommandError::invalid_argument(
                        "YouTube library inspection accepts no arguments",
                    ));
                }
                let service = remote_service(ctx)?;
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                let result = state
                    .run(Some(read_id(&a)?), || async {
                        service.inspect_youtube_library_page().await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                serde_json::to_value(result).map_err(|_| {
                    CommandError::failed("YouTube library inspection serialization failed")
                })?
            }
            "inspect_youtube_playlist_page" => {
                let request: burrata_providers::remote_playlists::YouTubePlaylistInspectionRequest =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        CommandError::invalid_argument("YouTube inspection request is invalid")
                    })?;
                request.validate().map_err(CommandError::invalid_argument)?;
                let service = remote_service(ctx)?;
                let state = ctx
                    .provider_reads
                    .clone()
                    .ok_or_else(|| CommandError::failed("Remote read registry is unavailable"))?;
                // A distinct guard prevents this diagnostic read from sharing cancellation
                // state with UI navigation or any other provider read.
                let result = state
                    .run(Some(read_id(&a)?), || async {
                        service
                            .inspect_youtube_playlist_page(
                                &request.playlist_id,
                                request.cursor.as_deref(),
                            )
                            .await
                    })
                    .await
                    .map_err(CommandError::failed)?;
                serde_json::to_value(result)
                    .map_err(|_| CommandError::failed("YouTube inspection serialization failed"))?
            }
            "get_remote_playlist" => {
                let service = remote_service(ctx)?;
                let provider = str_arg(&a, "provider", 32)?;
                let playlist_id = str_arg(&a, "playlistId", 2048)?;
                let cursor = optional_str_arg(&a, "cursor", 2048)?;
                let page = match &ctx.provider_reads {
                    Some(reads) => {
                        reads
                            .run(Some(read_id(&a)?), || async {
                                service
                                    .browse_playlist(&provider, &playlist_id, cursor.as_deref())
                                    .await
                            })
                            .await
                    }
                    None => {
                        service
                            .browse_playlist(&provider, &playlist_id, cursor.as_deref())
                            .await
                    }
                }
                .map_err(CommandError::failed)?;
                serde_json::to_value(page).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "choose_play_anyway_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let candidate_id = str_arg(&a, "candidateId", 120)?;
                let offer = burrata_providers::playback_sources::choose_play_anyway_source(
                    &ctx.store,
                    &track_id,
                    &candidate_id,
                )
                .map_err(CommandError::failed)?;
                json!({"chosen":true,"trackId":track_id,"offer":offer})
            }
            "clear_user_chosen_playback_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let had = ctx
                    .store
                    .user_chosen_playback_source(&track_id)
                    .map_err(CommandError::failed)?
                    .is_some();
                ctx.store
                    .clear_user_chosen_playback_source(&track_id)
                    .map_err(CommandError::failed)?;
                json!({"cleared":had,"trackId":track_id})
            }
            "set_preferred_track_file" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let asset_id = str_arg(&a, "assetId", 300)?;
                let track = ctx
                    .store
                    .set_preferred_track_file(&track_id, &asset_id)
                    .map_err(CommandError::failed)?;
                ctx.notify_library();
                serde_json::to_value(track).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "import_remote_playlists" => {
                let service = remote_service(ctx)?;
                let provider = str_arg(&a, "provider", 32)?;
                let playlist_ids = string_array(&a, "playlistIds", 500)?;
                if playlist_ids.is_empty() {
                    return Err(CommandError::invalid_argument(
                        "playlistIds must contain at least one ID",
                    ));
                }
                serde_json::to_value(
                    service
                        .import_playlists(&provider, playlist_ids)
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "refresh_remote_playlist" => {
                let service = remote_service(ctx)?;
                let binding_id = str_arg(&a, "bindingId", 256)?;
                serde_json::to_value(
                    service
                        .refresh(&binding_id)
                        .await
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "search_remote_playlist_writeback_candidates" => {
                let request = parse_writeback_candidates(&a)?;
                let service = remote_service(ctx)?;
                serde_json::to_value(
                    service
                        .search_remote_playlist_writeback_candidates(
                            &request.binding_id,
                            &request.local_track_id,
                        )
                        .await
                        .map_err(CommandError::failed)?,
                )
                .map_err(|_| CommandError::failed("Playlist candidates serialization failed"))?
            }
            "get_playlist_sync_preview" => {
                let request = parse_writeback_preview(&a)?;
                let service = remote_service(ctx)?;
                let reviewed = request.reviewed_matches.map(|matches| {
                    matches
                        .into_iter()
                        .map(|entry| {
                            burrata_providers::remote_playlists::ReviewedRemoteTrackMatch {
                                local_track_id: entry.local_track_id,
                                candidate_token: entry.candidate_token,
                            }
                        })
                        .collect()
                });
                serde_json::to_value(
                    service
                        .get_sync_preview(&request.binding_id, reviewed)
                        .await
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "apply_playlist_sync_preview" => {
                let service = remote_service(ctx)?;
                let preview_id = str_arg(&a, "previewId", 256)?;
                let changes = a
                    .get("changes")
                    .cloned()
                    .map(
                        serde_json::from_value::<
                            burrata_providers::remote_playlists::RemotePlaylistSyncChanges,
                        >,
                    )
                    .transpose()
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                serde_json::to_value(
                    service
                        .apply_sync_preview(&preview_id, changes)
                        .await
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "get_remote_playlist_import_job" => {
                let service = remote_service(ctx)?;
                let job_id = str_arg(&a, "jobId", 256)?;
                serde_json::to_value(
                    service
                        .import_job_status(&job_id)
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "cancel_remote_playlist_import" => {
                let service = remote_service(ctx)?;
                let job_id = str_arg(&a, "jobId", 256)?;
                serde_json::to_value(
                    service
                        .cancel_import(&job_id)
                        .map_err(CommandError::failed)?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "poll_music_search" => {
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                let page = discovery
                    .poll_slskd(&str_arg(&a, "searchId", 300)?)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"page":page,"partial":!page.complete})
            }
            "inspect_source_chapters" => {
                let parent = required_track(&ctx.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("An explicit source candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                validate_public_candidate(&candidate)?;
                let chapters = burrata_providers::acquisition::inspect_chapters(
                    &parent,
                    &candidate,
                    &ctx.store.settings().map_err(CommandError::failed)?,
                )
                .await
                .map_err(CommandError::failed)?;
                let mut registered = Vec::new();
                let mut tracks = Vec::new();
                for chapter in chapters {
                    if !valid_chapter(&chapter, candidate.duration_seconds) {
                        continue;
                    }
                    let inferred = chapter.suggested_track.as_deref();
                    let (label_artist, label_title) = chapter
                        .title
                        .split_once(" - ")
                        .map(|(artist, title)| (artist.trim(), title.trim()))
                        .filter(|(artist, title)| !artist.is_empty() && !title.is_empty())
                        .unwrap_or(("", chapter.title.as_str()));
                    let inferred_artist = inferred
                        .map(|track| track.artist.as_str())
                        .filter(|artist| !artist.trim().is_empty() && *artist != "Unknown artist")
                        .unwrap_or(label_artist);
                    let chapter_track_id = registered_chapter_id(&parent.id, &chapter.id);
                    let track = Track {
                        id: chapter_track_id.clone(),
                        provider: "chapter".into(),
                        provider_id: format!("{}:{}", parent.id, chapter.id),
                        source_url: candidate.url.clone(),
                        artist: inferred_artist.to_owned(),
                        title: inferred
                            .map(|track| track.title.clone())
                            .filter(|title| !title.trim().is_empty())
                            .unwrap_or_else(|| label_title.to_owned()),
                        duration_seconds: Some(chapter.end_seconds - chapter.start_seconds),
                        artwork_url: candidate.artwork_url.clone().or(parent.artwork_url.clone()),
                        isrc: None,
                        catalog_number: None,
                        playback_range: Some(PlaybackRange {
                            parent_track_id: parent.id.clone(),
                            chapter_id: chapter.id.clone(),
                            source_url: candidate.url.clone(),
                            start_time: chapter.start_seconds,
                            end_time: chapter.end_seconds,
                            parent_title: candidate.title.clone(),
                            parent_duration_seconds: candidate.duration_seconds,
                        }),
                        provenance: json!({"sourceKind":"chapter","parentTrackId":parent.id,"parentTrack":parent,"chapterId":chapter.id,"audioCandidate":candidate,"inferredArtist":(!inferred_artist.is_empty()).then_some(inferred_artist)}),
                        ..Track::default()
                    };
                    let saved = ctx
                        .store
                        .cache_track(&track)
                        .map_err(CommandError::failed)?;
                    registered.push(json!({"chapter":chapter,"trackId":chapter_track_id}));
                    tracks.push(safe_track(saved));
                }
                json!({"parentTrackId":parent.id,"candidate":candidate,"chapters":registered,"tracks":tracks})
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ))
            }
        };
        Ok(result)
    })
}

fn parse_catalog_identity_request(arguments: &Value) -> Result<String, CommandError> {
    arguments
        .as_object()
        .filter(|object| object.len() == 1 && object.contains_key("trackId"))
        .ok_or_else(|| {
            CommandError::invalid_argument("Catalog identity preparation accepts only trackId")
        })?;
    Ok(str_arg(arguments, "trackId", 256)?)
}

fn catalog_identity_summary(prepared: Option<&Track>, elapsed_ms: u128) -> Value {
    let duration = prepared
        .and_then(|track| track.duration_seconds)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    json!({
        "enriched": duration.is_some(),
        "durationSeconds": duration,
        "isrcKnown": duration.is_some() && prepared.and_then(|track| track.isrc.as_deref()).is_some_and(|code| !code.trim().is_empty()),
        "provider": "spotify",
        "elapsedMs": elapsed_ms.min(u64::MAX as u128) as u64,
    })
}

fn spotify_id_arg(a: &Value, key: &str) -> Result<String, CommandError> {
    let id = a
        .get(key)
        .and_then(Value::as_str)
        .filter(|id| id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| {
            CommandError::invalid_argument(format!(
                "{key} must be a 22-character alphanumeric Spotify ID"
            ))
        })?;
    Ok(id.to_owned())
}

fn numeric_spotify_cursor_arg(a: &Value) -> Result<Option<String>, CommandError> {
    a.get("cursor")
        .filter(|value| !value.is_null())
        .map(|value| {
            let cursor = value
                .as_str()
                .filter(|s| {
                    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                        return false;
                    }
                    match s.parse::<u64>() {
                        Ok(n) => n <= 100_000 && n.to_string() == *s,
                        Err(_) => false,
                    }
                })
                .ok_or_else(|| {
                    CommandError::invalid_argument(
                        "cursor must be a canonical decimal string from 0 to 100000",
                    )
                })?;
            Ok(cursor.to_owned())
        })
        .transpose()
}

fn valid_writeback_id(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}

fn parse_writeback_candidates(a: &Value) -> Result<WritebackCandidateRequest, CommandError> {
    let request: WritebackCandidateRequest = serde_json::from_value(a.clone()).map_err(|_| {
        CommandError::invalid_argument("Invalid playlist candidate-search arguments")
    })?;
    if !valid_writeback_id(&request.binding_id, 256)
        || !valid_writeback_id(&request.local_track_id, 300)
    {
        return Err(CommandError::invalid_argument(
            "Invalid playlist candidate-search identity",
        ));
    }
    Ok(request)
}

fn parse_writeback_preview(a: &Value) -> Result<WritebackPreviewRequest, CommandError> {
    if a.get("reviewedMatches").is_some_and(Value::is_null) {
        return Err(CommandError::invalid_argument(
            "reviewedMatches must be an array when provided",
        ));
    }
    let request: WritebackPreviewRequest = serde_json::from_value(a.clone())
        .map_err(|_| CommandError::invalid_argument("Invalid playlist preview arguments"))?;
    if !valid_writeback_id(&request.binding_id, 256) {
        return Err(CommandError::invalid_argument(
            "Invalid playlist binding identity",
        ));
    }
    if let Some(matches) = &request.reviewed_matches {
        // Service retains at most 1000 review tokens; no URI/raw candidate can be supplied.
        if matches.len() > 1000 {
            return Err(CommandError::invalid_argument("Too many reviewed matches"));
        }
        let mut tracks = std::collections::HashSet::new();
        let mut tokens = std::collections::HashSet::new();
        for entry in matches {
            if !valid_writeback_id(&entry.local_track_id, 300)
                || entry.candidate_token.len() != 36
                || uuid::Uuid::parse_str(&entry.candidate_token).is_err()
                || !tracks.insert(&entry.local_track_id)
                || !tokens.insert(&entry.candidate_token)
            {
                return Err(CommandError::invalid_argument(
                    "Invalid or duplicate reviewed match",
                ));
            }
        }
    }
    Ok(request)
}

fn public_duration_repair_error(error: &str) -> CommandError {
    if error.starts_with("RATE_LIMITED:") {
        CommandError::new(
            ErrorCode::RateLimited,
            "Spotify public duration repair is cooling down; retry later",
        )
    } else if error.to_ascii_lowercase().contains("already running") {
        CommandError::new(
            ErrorCode::Busy,
            "A Spotify duration repair is already running",
        )
    } else if error.to_ascii_lowercase().contains("cancelled") {
        CommandError::new(
            ErrorCode::Cancelled,
            "Spotify public duration repair was cancelled",
        )
    } else {
        CommandError::new(
            ErrorCode::OperationFailed,
            "Public Spotify duration repair failed; check status before retrying",
        )
    }
}

pub fn registered_chapter_id(parent_track_id: &str, chapter_id: &str) -> String {
    format!("chapter:{parent_track_id}:{chapter_id}")
}

fn valid_chapter(chapter: &Chapter, duration: Option<f64>) -> bool {
    chapter.start_seconds.is_finite()
        && chapter.end_seconds.is_finite()
        && chapter.start_seconds >= 0.0
        && chapter.end_seconds > chapter.start_seconds
        && duration.map_or(true, |length| {
            !length.is_finite() || chapter.end_seconds <= length
        })
}

fn validate_public_candidate(candidate: &Candidate) -> Result<(), CommandError> {
    if !matches!(candidate.provider.as_str(), "youtube" | "soundcloud") {
        return Err(CommandError::invalid_argument(
            "Chapter inspection supports YouTube and SoundCloud candidates",
        ));
    }
    let url = url::Url::parse(&candidate.url)
        .map_err(|_| CommandError::invalid_argument("Candidate URL is invalid"))?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = if candidate.provider == "youtube" {
        [
            "youtube.com",
            "www.youtube.com",
            "m.youtube.com",
            "youtu.be",
            "music.youtube.com",
        ]
        .contains(&host.as_str())
    } else {
        [
            "soundcloud.com",
            "www.soundcloud.com",
            "m.soundcloud.com",
            "on.soundcloud.com",
            "api.soundcloud.com",
        ]
        .contains(&host.as_str())
    };
    if url.scheme() != "https" || !allowed || !url.username().is_empty() || url.password().is_some()
    {
        return Err(CommandError::invalid_argument(
            "Candidate URL must be a public HTTPS URL for its selected provider",
        ));
    }
    Ok(())
}

// These read-only tools reuse service-owned, account/track-bound review tokens.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackCandidateRequest {
    binding_id: String,
    local_track_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackReviewedMatch {
    local_track_id: String,
    candidate_token: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WritebackPreviewRequest {
    binding_id: String,
    #[serde(default)]
    reviewed_matches: Option<Vec<WritebackReviewedMatch>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_catalog_identity_summary_is_safe_and_does_not_mutate_track() {
        let track = Track {
            duration_seconds: Some(228.0),
            isrc: Some("PRIVATE_CODE".into()),
            source_url: "https://example.org/signed?token=PRIVATE_TOKEN".into(),
            provenance: json!({"proof":"PRIVATE_PROOF","account":"PRIVATE_ACCOUNT"}),
            ..Track::default()
        };
        let before = serde_json::to_value(&track).unwrap();
        assert_eq!(
            catalog_identity_summary(Some(&track), 17),
            json!({"enriched":true,
            "durationSeconds":228.0,"isrcKnown":true,"provider":"spotify","elapsedMs":17})
        );
        assert_eq!(serde_json::to_value(&track).unwrap(), before);
        assert_eq!(
            catalog_identity_summary(None, 20),
            json!({"enriched":false,
            "durationSeconds":null,"isrcKnown":false,"provider":"spotify","elapsedMs":20})
        );
        let invalid = Track {
            duration_seconds: Some(f64::NAN),
            ..track
        };
        assert_eq!(
            catalog_identity_summary(Some(&invalid), 0)["enriched"],
            false
        );
    }

    #[test]
    fn public_duration_repair_errors_are_sanitized() {
        assert_eq!(
            public_duration_repair_error("RATE_LIMITED: private retry metadata").code,
            ErrorCode::RateLimited
        );
        assert_eq!(
            public_duration_repair_error("PUBLIC_FETCH_FAILED: https://private/path").message,
            "Public Spotify duration repair failed; check status before retrying"
        );
    }

    #[test]
    fn chapter_ids_and_ranges_are_stable_and_bounded() {
        let first = registered_chapter_id("recording-1", "chapter-2");
        assert_eq!(first, "chapter:recording-1:chapter-2");
        assert_eq!(first, registered_chapter_id("recording-1", "chapter-2"));
        let chapter = Chapter {
            id: "chapter-2".into(),
            title: "Part".into(),
            start_seconds: 5.0,
            end_seconds: 10.0,
            confidence: "high".into(),
            suggested_track: None,
            suggestion_confidence: None,
        };
        assert!(valid_chapter(&chapter, Some(10.0)));
        assert!(!valid_chapter(
            &Chapter {
                end_seconds: 11.0,
                ..chapter.clone()
            },
            Some(10.0)
        ));
        assert!(!valid_chapter(
            &Chapter {
                start_seconds: f64::NAN,
                ..chapter
            },
            None
        ));
    }

    #[test]
    fn chapter_candidate_urls_are_provider_scoped() {
        let candidate = Candidate {
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abc".into(),
            ..Candidate::default()
        };
        assert!(validate_public_candidate(&candidate).is_ok());
        assert!(validate_public_candidate(&Candidate {
            url: "http://www.youtube.com/watch?v=abc".into(),
            ..candidate.clone()
        })
        .is_err());
        assert!(validate_public_candidate(&Candidate {
            url: "https://127.0.0.1/".into(),
            ..candidate
        })
        .is_err());
    }

    #[test]
    fn spotify_browse_arguments_validate_ids_and_numeric_cursors() {
        assert!(spotify_id_arg(&json!({"id":"0123456789ABCDEFGHIJKL"}), "id").is_ok());
        assert!(spotify_id_arg(&json!({"id":"too-short"}), "id").is_err());
        assert!(spotify_id_arg(&json!({"id":"0123456789ABCDEFGHIJK!"}), "id").is_err());
        assert_eq!(
            numeric_spotify_cursor_arg(&json!({"cursor":"30"}))
                .unwrap()
                .as_deref(),
            Some("30")
        );
        assert_eq!(numeric_spotify_cursor_arg(&json!({})).unwrap(), None);
        assert_eq!(
            numeric_spotify_cursor_arg(&json!({"cursor":null})).unwrap(),
            None
        );
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"100001"})).is_err());
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"3.5"})).is_err());
        assert!(numeric_spotify_cursor_arg(&json!({"cursor":"030"})).is_err());
    }

    #[test]
    fn reviewed_preview_parser_preserves_tokens_and_rejects_unreviewed_payloads() {
        let token = "123e4567-e89b-42d3-a456-426614174000";
        assert!(parse_writeback_preview(&json!({"bindingId":"binding"}))
            .unwrap()
            .reviewed_matches
            .is_none());
        let item = json!({"localTrackId":"local","candidateToken":token});
        let parsed = parse_writeback_preview(
            &json!({"bindingId":"binding","reviewedMatches":[item.clone()]}),
        )
        .unwrap();
        assert_eq!(parsed.reviewed_matches.unwrap()[0].candidate_token, token);
        for value in [
            json!({"bindingId":"binding","reviewedMatches":[{"localTrackId":"local","candidateToken":token,"uri":"spotify:track:injected"}]}),
            json!({"bindingId":"binding","reviewedMatches":[item.clone(),item]}),
            json!({"bindingId":"binding","reviewedMatches":[{"localTrackId":"local","candidateToken":"not-a-token"}]}),
            json!({"bindingId":"binding","enableWrites":true}),
            json!({"bindingId":"binding","reviewedMatches":null}),
            json!({"bindingId":" "}),
        ] {
            assert!(parse_writeback_preview(&value).is_err());
        }
    }

    #[test]
    fn catalog_identity_request_accepts_only_a_track_id() {
        assert_eq!(
            parse_catalog_identity_request(&json!({"trackId":"radio_song:saved"})).unwrap(),
            "radio_song:saved"
        );
        for input in [
            json!({}),
            json!({"trackId":""}),
            json!({"trackId":"x".repeat(257)}),
            json!({"trackId":42}),
            json!({"trackId":"saved","track":{"durationSeconds":999}}),
            json!({"trackId":"saved","url":"https://example.org"}),
        ] {
            assert!(parse_catalog_identity_request(&input).is_err());
        }
    }

    #[test]
    fn candidate_search_parser_is_bounded_and_read_only() {
        assert!(
            parse_writeback_candidates(&json!({"bindingId":"binding","localTrackId":"local"}))
                .is_ok()
        );
        for value in [
            json!({"bindingId":"binding"}),
            json!({"bindingId":"binding","localTrackId":""}),
            json!({"bindingId":"binding","localTrackId":"x".repeat(301)}),
            json!({"bindingId":"binding","localTrackId":"local","provider":"spotify"}),
        ] {
            assert!(parse_writeback_candidates(&value).is_err());
        }
    }
}
