//! Lyrics of the track that is playing: read, search candidates, choose,
//! translate and export (as text, or embedded into the audio file). Lyrics
//! follow native playback, so a host without it answers `UNSUPPORTED`. The
//! detected-song (live recognition) identity of the desktop player is not
//! reachable here. Results carry no host paths.
use super::library_files::strip_host_paths;
use crate::{
    args::{optional_str_arg, str_arg, usize_arg},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    lyrics, lyrics_autoplay_metadata, lyrics_discovery, lyrics_further, lyrics_translation,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_lyrics",
    "search_lyric_candidates",
    "select_lyric_candidate",
    "translate_lyrics",
    "export_lyrics",
    "get_youtube_transcript",
];

/// Lyrics are matched to what native playback is playing right now.
fn playing_snapshot(ctx: &ServiceCtx) -> Result<Value, CommandError> {
    let playback = ctx.playback.as_ref().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Lyrics follow native playback, which is not running on this host",
        )
    })?;
    let snapshot = playback.snapshot_page(0, 1);
    let saved = lyrics_autoplay_metadata::lookup_id(&snapshot)
        .and_then(|id| ctx.store.get_track(id).ok().flatten());
    Ok(lyrics_autoplay_metadata::with_saved_metadata(
        snapshot,
        saved.as_ref(),
    ))
}

/// The track the lyrics tools work on: the one named by `visibleTrack` (a web
/// client plays in the browser, so the server has nothing playing), else what
/// native playback is playing. A client-supplied file path or detection claim
/// is never trusted: the path comes from the saved track of that id.
fn lyric_scope(
    ctx: &ServiceCtx,
    a: &Value,
) -> Result<(Value, Option<lyrics::LyricsRequestInput>), CommandError> {
    // The desktop app's own calls keep its local path and detection claim, and its live-playback checks decide.
    if let Some(guard) = ctx.local_guard.as_ref() {
        return scope_with_guard(guard.as_ref(), a);
    }
    let Some(visible) = a.get("visibleTrack").filter(|v| !v.is_null()) else {
        return Ok((playing_snapshot(ctx)?, None));
    };
    let mut input: lyrics::LyricsRequestInput = serde_json::from_value(visible.clone())
        .map_err(|e| CommandError::invalid_argument(format!("Invalid visibleTrack: {e}")))?;
    input.local_path = None;
    input.detection = None;
    if let Some(track) = input
        .track_id
        .as_deref()
        .filter(|id| id.len() <= 300)
        .and_then(|id| ctx.store.get_track(id).ok().flatten())
    {
        input.local_path = track.local_path;
    }
    Ok((json!({}), Some(input)))
}

/// The desktop app names its own local path and detection claim; its guard checks them against live playback.
fn scope_with_guard(
    guard: &dyn crate::LocalPlaybackGuard,
    a: &Value,
) -> Result<(Value, Option<lyrics::LyricsRequestInput>), CommandError> {
    let snapshot = guard.lyrics_snapshot();
    let input = a
        .get("visibleTrack")
        .filter(|v| !v.is_null())
        .map(|visible| {
            serde_json::from_value::<lyrics::LyricsRequestInput>(visible.clone())
                .map_err(|e| CommandError::invalid_argument(format!("Invalid visibleTrack: {e}")))
        })
        .transpose()?;
    let input = guard
        .authorize_lyrics(&snapshot, input)
        .map_err(CommandError::failed)?;
    Ok((snapshot, input))
}

/// One recognition of the playing song, through the recognizer, queue and pause that
/// radio and "Identify" use. Nothing is written to the song or its history.
async fn listen(
    ctx: &ServiceCtx,
    ask: lyrics_further::Ask,
    snapshot: &Value,
) -> Result<Option<lyrics_further::Heard>, String> {
    let playback = ctx.playback.as_ref().filter(|p| p.native_enabled());
    let playback = playback.ok_or("Nothing plays here")?;
    // By itself it waits out a pause the service asked for.
    if ask != lyrics_further::Ask::Identify
        && burrata_providers::recognition_pause::automatic_pause().is_some()
    {
        return Err("Shazam is busy".into());
    }
    let found = playback.identify_playing_track_for(None).await?;
    if snapshot["track"]["id"].as_str() != Some(found.track_id.as_str()) {
        return Err("Playback changed".into());
    }
    Ok(found
        .title
        .zip(found.artist)
        .map(|(title, artist)| lyrics_further::Heard { title, artist }))
}

fn encode<T: serde::Serialize>(value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    strip_host_paths(&mut value);
    Ok(value)
}

fn failed(message: String) -> CommandError {
    CommandError::failed(super::library_files::safe_message(&message))
}

fn plain_text(document: &lyrics::LyricsResponse) -> Option<String> {
    if let Some(lines) = document.lines.as_ref() {
        return Some(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    document.plain_lyrics.clone()
}

async fn current_document(
    ctx: &ServiceCtx,
    snapshot: &Value,
    visible: Option<lyrics::LyricsRequestInput>,
) -> lyrics::LyricsResponse {
    // The chosen candidate (this session or remembered) wins over the automatic match.
    if let Some(selected) = lyrics_discovery::remembered(&ctx.store, snapshot, visible.clone())
        .or_else(|| lyrics_discovery::selected(snapshot, visible.clone()))
    {
        return selected.document;
    }
    let found = lyrics::get_current_track_lyrics_with_catalog(
        snapshot,
        visible.clone(),
        &ctx.store,
        &ctx.artists,
    )
    .await;
    // The same last source as `get_lyrics`, so the shown lyrics are recognised here.
    lyrics_discovery::last_source(snapshot, visible, &found)
        .await
        .unwrap_or(found)
}

/// Guest lyrics use only public metadata. An ICY song may have no runtime.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuestVisibleTrack {
    provider: Option<String>,
    track_name: String,
    artist_name: String,
    album_name: Option<String>,
    duration_seconds: Option<f64>,
    playback_range: Option<Value>,
    #[serde(default)]
    radio: bool,
}

fn guest_visible_track(value: Value) -> Result<lyrics::LyricsRequestInput, CommandError> {
    let input: GuestVisibleTrack = serde_json::from_value(value)
        .map_err(|_| CommandError::invalid_argument("Invalid visible track"))?;
    let duration_seconds = input
        .duration_seconds
        .or_else(|| input.radio.then_some(0.))
        .ok_or_else(|| CommandError::invalid_argument("Invalid visible track duration"))?;
    Ok(lyrics::LyricsRequestInput {
        provider: input.provider,
        track_id: None,
        local_path: None,
        track_name: input.track_name,
        artist_name: input.artist_name,
        album_name: input.album_name,
        duration_seconds,
        playback_range: input.playback_range,
        radio: input.radio,
        detection: None,
        detected_track_verified: false,
    })
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_lyrics" | "search_lyric_candidates" | "select_lyric_candidate"
                if super::GUEST_CATALOG.try_with(|_| ()).is_ok() =>
            {
                let visible = guest_visible_track(a["visibleTrack"].clone())?;
                if name == "search_lyric_candidates" {
                    return encode(&lyrics_discovery::public_search(visible).await);
                }
                if name == "select_lyric_candidate" {
                    let id = str_arg(&a, "candidateId", 64)?;
                    return encode(
                        &lyrics_discovery::public_choice(visible, &id)
                            .await
                            .map_err(failed)?,
                    );
                }
                encode(&lyrics::public_visible_lyrics(visible).await)
            }
            "get_lyrics" => {
                let (snapshot, visible) = lyric_scope(ctx, &a)?;
                let ask = match a.get("search").and_then(Value::as_str) {
                    Some("further") => lyrics_further::Ask::Further,
                    Some("shazam") => lyrics_further::Ask::Identify,
                    _ => lyrics_further::Ask::Nothing,
                };
                let listen = listen(ctx, ask, &snapshot);
                encode(
                    &lyrics_further::lyrics_for(
                        ask,
                        // The owner's rule for anything that costs or listens.
                        crate::dispatch::may_spend(),
                        &snapshot,
                        visible,
                        &ctx.store,
                        &ctx.artists,
                        &ctx.connections,
                        listen,
                    )
                    .await,
                )
            }
            "search_lyric_candidates" => {
                let (snapshot, visible) = lyric_scope(ctx, &a)?;
                encode(
                    &lyrics_discovery::search(&snapshot, visible, &ctx.store, &ctx.artists).await,
                )
            }
            "select_lyric_candidate" => {
                let scope_id = str_arg(&a, "scopeId", 128)?;
                let candidate_id = str_arg(&a, "candidateId", 64)?;
                let (snapshot, visible) = lyric_scope(ctx, &a)?;
                if matches!(candidate_id.as_str(), "paste" | "online") {
                    let text = if candidate_id == "paste" {
                        Some(a["text"].as_str().ok_or_else(|| {
                            CommandError::invalid_argument("Lyrics text is required")
                        })?)
                    } else {
                        None
                    };
                    lyrics_discovery::change_pasted(
                        &ctx.store,
                        &snapshot,
                        visible.clone(),
                        &scope_id,
                        text,
                    )
                    .map_err(failed)?;
                    return encode(
                        &lyrics_discovery::current(&snapshot, visible, &ctx.store, &ctx.artists)
                            .await,
                    );
                }
                let result = lyrics_discovery::select_candidate(
                    Some(&ctx.store),
                    &snapshot,
                    visible,
                    &scope_id,
                    &candidate_id,
                )
                .map_err(failed)?;
                encode(&result)
            }
            "translate_lyrics" => {
                let source_hash = str_arg(&a, "sourceHash", 128)?;
                let start = usize_arg(&a, "lineStart", 1_000_000)?;
                let end = usize_arg(&a, "lineEnd", 1_000_000)?;
                let use_fallback = a
                    .get("useFallback")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let language = super::dictionaries::song_language(&a, "sourceLanguage")?;
                let (snapshot, visible) = lyric_scope(ctx, &a)?;
                let current = current_document(ctx, &snapshot, visible).await;
                if !matches!(current.status.as_str(), "synced" | "unsynced") {
                    return Err(CommandError::failed(
                        "Current playback does not have available lyrics to translate",
                    ));
                }
                if current.source_hash.as_deref() != Some(source_hash.as_str()) {
                    return Err(CommandError::failed(
                        "Current lyrics changed; call get_lyrics again before translating",
                    ));
                }
                // A client that names the lines it displays has them checked against the current document.
                if let Some(shown) = a.get("lines").filter(|v| !v.is_null()) {
                    let shown: Vec<lyrics::LyricsLine> = serde_json::from_value(shown.clone())
                        .map_err(|e| {
                            CommandError::invalid_argument(format!("Invalid lines: {e}"))
                        })?;
                    if !lyrics::displayed_document_matches(&current, &source_hash, &shown) {
                        return Err(CommandError::failed(
                            "Current lyrics changed; reload them before translating",
                        ));
                    }
                }
                let lines = current.lines.ok_or_else(|| {
                    CommandError::failed("Current playback does not have translatable lyrics")
                })?;
                let manager = ctx.connections.clone();
                let connection =
                    tokio::task::spawn_blocking(move || manager.song_translation(use_fallback))
                        .await
                        .map_err(|_| CommandError::failed("The operation did not finish"))?
                        .map_err(failed)?
                        .ok_or_else(|| {
                            CommandError::failed("Lyrics translation is disabled in Connections")
                        })?
                        .into_language(super::dictionaries::target_language(&a)?.as_deref())
                        .map_err(CommandError::invalid_argument)?;
                let response = match (start, end) {
                    (None, None) => {
                        lyrics_translation::translate_current_document(
                            connection,
                            source_hash,
                            lines,
                            language.as_deref(),
                        )
                        .await
                    }
                    (Some(start), Some(end)) => {
                        lyrics_translation::translate_current_chunk(
                            connection,
                            source_hash,
                            lines,
                            start,
                            end,
                            language.as_deref(),
                        )
                        .await
                    }
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "lineStart and lineEnd go together",
                        ))
                    }
                }
                .map_err(failed)?;
                encode(&response)
            }
            "export_lyrics" => export(ctx, &a).await,
            "get_youtube_transcript" => {
                let video_id = str_arg(&a, "videoId", 32)?;
                let playback = ctx.playback.as_ref().ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::Unsupported,
                        "The transcript follows native playback, which is not running on this host",
                    )
                })?;
                let current_upload = || {
                    let snapshot = playback.snapshot_page(0, 1);
                    let track = &snapshot["track"];
                    let candidate = &snapshot["candidate"];
                    let id_of = |url: &Value| {
                        burrata_core::source_url::youtube_video_id(url.as_str().unwrap_or_default())
                    };
                    track["provider"].as_str() == Some("youtube")
                        && track["providerId"].as_str() == Some(video_id.as_str())
                        && id_of(&track["sourceUrl"]).as_deref() == Some(video_id.as_str())
                        && (candidate.is_null()
                            || (candidate["provider"].as_str() == Some("youtube")
                                && id_of(&candidate["url"]).as_deref() == Some(video_id.as_str())))
                };
                if !current_upload() {
                    return Err(CommandError::failed(
                        "The current YouTube video is not that video",
                    ));
                }
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let result = burrata_providers::youtube_transcript::load(&video_id, &settings)
                    .await
                    .map_err(failed)?;
                if !current_upload() {
                    return Err(CommandError::failed("The current YouTube video changed"));
                }
                Ok(match result {
                    Some(transcript) => encode(&transcript)?,
                    None => json!({"available": false}),
                })
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

async fn export(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let mode = optional_str_arg(a, "mode", 16)?.unwrap_or_else(|| "text".into());
    if !matches!(mode.as_str(), "text" | "lrc" | "embed") {
        return Err(CommandError::invalid_argument(
            "mode must be text, lrc or embed",
        ));
    }
    let source_hash = optional_str_arg(a, "sourceHash", 128)?;
    let dry = dry_run_requested(a)?;
    if mode == "embed" && source_hash.is_none() {
        return Err(CommandError::invalid_argument(
            "sourceHash is required to embed lyrics",
        ));
    }
    let (snapshot, visible) = lyric_scope(ctx, a)?;
    if mode == "embed" && visible.is_some() {
        return Err(CommandError::invalid_argument(
            "Embedding lyrics works on the track the server is playing; omit visibleTrack",
        ));
    }
    let current = lyrics_discovery::current(&snapshot, visible, &ctx.store, &ctx.artists).await;
    if let Some(expected) = source_hash.as_deref() {
        if current.document.source_hash.as_deref() != Some(expected) {
            return Err(CommandError::failed(
                "Displayed lyrics changed; call get_lyrics again before exporting",
            ));
        }
    }
    if !matches!(current.document.status.as_str(), "synced" | "unsynced") {
        return Err(CommandError::failed("No lyrics are available to export"));
    }
    if mode != "embed" {
        let text = if mode == "lrc" {
            lyrics::embedding_text(&current.document)
        } else {
            plain_text(&current.document)
        }
        .filter(|text| !text.trim().is_empty() && text.len() <= 131_072)
        .ok_or_else(|| CommandError::failed("No lyrics text is available to export"))?;
        return Ok(json!({
            "mode": mode,
            "sourceHash": current.document.source_hash,
            "fileName": "lyrics.txt",
            "text": text,
        }));
    }
    // Embed into the registered audio file of the track that is playing.
    let (scope, _, id) = lyrics_discovery::context(&snapshot, None)
        .ok_or_else(|| CommandError::failed("No current lyrics scope"))?;
    let id = id.ok_or_else(|| CommandError::failed("No current track"))?;
    let track = ctx
        .store
        .get_track(&id)
        .map_err(CommandError::failed)?
        .ok_or_else(|| CommandError::failed("Current track unavailable"))?;
    let path = snapshot["track"]["localPath"]
        .as_str()
        .filter(|_| {
            snapshot["engine"] == "native"
                && matches!(
                    snapshot["status"].as_str(),
                    Some("playing" | "paused" | "buffering")
                )
        })
        .or(track.local_path.as_deref())
        .ok_or_else(|| CommandError::failed("Download this song before saving lyrics"))?;
    let asset = ctx
        .store
        .get_asset_by_path(path)
        .map_err(CommandError::failed)?
        .ok_or_else(|| CommandError::failed("Registered local file unavailable"))?;
    if asset.recording_id != id || track.playback_range.is_some() {
        return Err(CommandError::failed(
            "Lyrics must belong to the full selected audio file",
        ));
    }
    let text = lyrics::embedding_text(&current.document)
        .ok_or_else(|| CommandError::failed("No source lyrics available to embed"))?;
    if dry {
        return Ok(planned_change(
            "export_lyrics",
            json!({"mode":"embed","assetId":asset.id,"status":current.document.status,"bytes":text.len()}),
        ));
    }
    let source_hash = source_hash.unwrap_or_default();
    let _guard = ctx.mutations.lock().await;
    // The playing track must not have changed while the lyrics loaded.
    let again = lyrics_discovery::context(&playing_snapshot(ctx)?, None).map(|v| v.0);
    if again.as_deref() != Some(scope.as_str()) {
        return Err(CommandError::failed(
            "Playback changed before saving lyrics",
        ));
    }
    let settings = ctx.store.settings().map_err(CommandError::failed)?;
    let _writer_lease = ctx
        .store
        .try_library_write()
        .map_err(CommandError::failed)?;
    let updated = burrata_providers::media::embed_lyrics(
        &asset,
        &settings,
        &text,
        json!({"sourceHash":source_hash,"provider":current.document.provider,"credit":current.document.matched,"selectionNotice":current.selection_notice}),
    )
    .await
    .map_err(failed)?;
    ctx.store
        .save_lyric_asset(&updated, &asset.hash)
        .map_err(CommandError::failed)?;
    if let Some(id) = updated.track.provenance["retagJournalId"].as_str() {
        burrata_providers::media::acknowledge_retag_journal(&settings, id).map_err(failed)?;
    }
    ctx.notify_library();
    Ok(json!({"saved":true,"assetId":updated.id}))
}

#[cfg(test)]
mod guest_tests {
    use super::*;

    fn named_song() -> Value {
        json!({
            "trackName": "Fixture Song",
            "artistName": "Fixture Artist",
            "radio": true,
            "trackId": "local:fixture",
            "localPath": "/fixture/private.flac",
            "detection": {"trackId": "local:fixture"}
        })
    }

    fn record(artist: &str) -> lyrics::ApiRecord {
        lyrics::ApiRecord {
            track_name: "Fixture Song".into(),
            artist_name: artist.into(),
            album_name: None,
            duration: 180.,
            instrumental: false,
            synced_lyrics: Some("[00:03]Fixture lyrics".into()),
            plain_lyrics: None,
        }
    }

    #[tokio::test]
    async fn guest_radio_never_uses_private_metadata_or_recording_timestamps() {
        lyrics::TEST_RECORD
            .scope(("42".into(), record("Fixture Artist")), async {
                let mut named = named_song();
                for duration in [None, Some(Value::Null), Some(json!(0)), Some(json!(180))] {
                    if let Some(duration) = duration {
                        named["durationSeconds"] = duration;
                    }
                    let input = guest_visible_track(named.clone()).unwrap();
                    assert!(input.track_id.is_none());
                    assert!(input.local_path.is_none());
                    assert!(input.detection.is_none());
                    let found = lyrics::public_visible_lyrics(input.clone()).await;
                    assert_eq!(found.status, "unsynced");
                    assert_eq!(found.plain_lyrics.as_deref(), Some("Fixture lyrics"));
                    assert!(found
                        .lines
                        .unwrap()
                        .iter()
                        .all(|line| line.time_seconds.is_none()));
                    assert!(found.source_offset_seconds.is_none());

                    let candidates = lyrics_discovery::public_search(input.clone()).await;
                    assert_eq!(candidates.candidates.len(), 1);
                    assert!(!candidates.candidates[0].has_synced);
                    assert!(candidates.candidates[0].plain_text_match);
                    let choice = lyrics_discovery::public_choice(input, "42").await.unwrap();
                    assert_eq!(choice.document.status, "unsynced");
                }

                named["radio"] = json!(false);
                let input = guest_visible_track(named).unwrap();
                assert_eq!(lyrics::public_visible_lyrics(input).await.status, "synced");
            })
            .await;
    }

    #[tokio::test]
    async fn invalid_guest_metadata_and_unrelated_radio_matches_are_refused() {
        lyrics::TEST_RECORD
            .scope(("42".into(), record("Another Artist")), async {
                let input = guest_visible_track(named_song()).unwrap();
                assert_eq!(
                    lyrics::public_visible_lyrics(input.clone()).await.status,
                    "unmatched"
                );
                assert_eq!(
                    lyrics_discovery::public_search(input.clone()).await.status,
                    "notFound"
                );
                assert!(lyrics_discovery::public_choice(input, "42").await.is_err());

                for (field, value) in [
                    ("trackName", json!(" ")),
                    ("artistName", json!("a\0b")),
                    ("albumName", json!("x".repeat(257))),
                    ("durationSeconds", json!(-1.)),
                    ("durationSeconds", json!(3601.)),
                    ("playbackRange", json!({"startTime": 5, "endTime": 20})),
                ] {
                    let mut visible = named_song();
                    visible[field] = value;
                    let input = guest_visible_track(visible).unwrap();
                    assert_eq!(
                        lyrics::public_visible_lyrics(input.clone()).await.status,
                        "invalidRequest",
                        "{field}"
                    );
                    assert_eq!(
                        lyrics_discovery::public_search(input).await.status,
                        "invalidRequest",
                        "{field}"
                    );
                }

                for duration in [f64::INFINITY, f64::NAN] {
                    let mut input = guest_visible_track(named_song()).unwrap();
                    input.duration_seconds = duration;
                    assert_eq!(
                        lyrics::public_visible_lyrics(input).await.status,
                        "invalidRequest"
                    );
                }

                let mut visible = named_song();
                visible["radio"] = json!("true");
                assert!(guest_visible_track(visible.clone()).is_err());
                visible["radio"] = json!(false);
                assert!(guest_visible_track(visible.clone()).is_err());
                visible["durationSeconds"] = json!(0);
                let input = guest_visible_track(visible).unwrap();
                assert_eq!(
                    lyrics::public_visible_lyrics(input).await.status,
                    "invalidRequest"
                );
            })
            .await;
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    struct Guard {
        refuse: bool,
    }
    impl crate::LocalPlaybackGuard for Guard {
        fn lyrics_snapshot(&self) -> Value {
            json!({"status":"playing"})
        }
        fn playback_tracking_snapshot(&self) -> Value {
            json!({})
        }
        fn authorize_lyrics(
            &self,
            _snapshot: &Value,
            visible: Option<lyrics::LyricsRequestInput>,
        ) -> Result<Option<lyrics::LyricsRequestInput>, String> {
            if self.refuse && visible.as_ref().is_some_and(|v| v.detection.is_some()) {
                return Err("Playback changed before detection options were read".into());
            }
            Ok(visible)
        }
        fn playing_detection_key(
            &self,
            _track_id: &str,
            _generation: u64,
            _seek_serial: u64,
        ) -> Result<burrata_providers::playing_track_detections::DetectionResourceKey, String>
        {
            Err("not used".into())
        }
        fn stream_media_track(
            &self,
            _context: &burrata_engine::analysis_stream_selection::StreamMediaTrackContext,
            _duration_seconds: f64,
            _provider: &str,
            _source_id: &str,
        ) -> Result<burrata_core::models::Track, String> {
            Err("not used".into())
        }
        fn stream_media_candidate(
            &self,
            _generation: u64,
            _context: &burrata_engine::analysis_stream_selection::StreamMediaTrackContext,
            _duration_seconds: f64,
            _provider: &str,
            _source_id: &str,
        ) -> Result<Option<burrata_core::models::Candidate>, String> {
            Err("not used".into())
        }
    }

    fn visible(detection: bool) -> Value {
        let mut value = json!({
            "trackId":"t1","trackName":"Song","artistName":"Artist","albumName":null,
            "durationSeconds":200.0,"localPath":"/music/song.flac"
        });
        if detection {
            value["detection"] = json!({
                "trackId":"t1","generation":4,"seekSerial":2,
                "resourceKey":"k","detectedAtSeconds":10.0
            });
        }
        value
    }

    #[test]
    fn a_stale_detection_claim_is_refused_by_the_guard() {
        let refusing = Guard { refuse: true };
        let error = scope_with_guard(&refusing, &json!({"visibleTrack": visible(true)}))
            .err()
            .expect("stale claim is refused");
        assert!(error.message.contains("Playback changed"));
    }

    #[test]
    fn the_app_keeps_its_local_path_and_the_snapshot_is_the_guards() {
        let guard = Guard { refuse: true };
        let (snapshot, input) =
            scope_with_guard(&guard, &json!({"visibleTrack": visible(false)})).unwrap();
        assert_eq!(snapshot["status"], "playing");
        assert_eq!(
            input.unwrap().local_path.as_deref(),
            Some("/music/song.flac")
        );
        let (_, none) = scope_with_guard(&guard, &json!({})).unwrap();
        assert!(none.is_none());
    }
}
