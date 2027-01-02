//! Downloads that run on the host: candidate search with scoring, enqueue
//! with the client's pick or an automatic pick, and album/playlist
//! operations. See [`crate::download_ops`].
use crate::{
    args::{optional_str_arg, str_arg, string_array},
    download_ops::{self, job_json, EnqueueOptions, NewOperation, OperationParams, OperationTrack},
    download_pick::{self, SourceOps},
    support::{download_playlist_context, dry_run_requested, planned_change},
    tracks::required_track,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::{Candidate, Track};
use burrata_providers::acquisition::DownloadWatchRequest;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "find_download_candidates",
    "enqueue_download",
    "download_on_server",
    "find_server_candidates",
    "download_album",
    "download_playlist",
    "download_server_status",
    "list_download_operations",
    "get_download_operation",
    "cancel_download_operation",
    "retry_download_operation",
    "retry_download_import",
    "resolve_album_import",
];

fn candidate_arg(value: &Value, what: &str) -> Result<Candidate, CommandError> {
    serde_json::from_value(value.clone())
        .map_err(|e| CommandError::invalid_argument(format!("Invalid {what}: {e}")))
}

fn output_profile(a: &Value) -> Result<String, CommandError> {
    let profile = optional_str_arg(a, "outputProfile", 16)?.unwrap_or_else(|| "source".into());
    if !matches!(profile.as_str(), "source" | "mp3") {
        return Err(CommandError::invalid_argument(
            "outputProfile must be source or mp3",
        ));
    }
    Ok(profile)
}

const SOURCE_NAMES: &str = "monochrome, slskd (or soulseek), youtube, soundcloud, bandcamp";

/// Soulseek is spelled `slskd` by the providers and `soulseek` by people; accept both.
fn canonical_source(name: &str) -> String {
    if name == "soulseek" {
        "slskd".into()
    } else {
        name.into()
    }
}

/// "x is not a download source" naming the accepted values, so a caller that
/// passed a track id here learns that `providerId` is the source, not the track.
fn unknown_source(name: &str, field: &str) -> CommandError {
    let shown: String = name.chars().take(40).collect();
    let ellipsis = if name.chars().count() > 40 { "..." } else { "" };
    CommandError::invalid_argument(format!(
        "{field} \"{shown}{ellipsis}\" is not a download source; use one of {SOURCE_NAMES}. \
         To name a track, pass trackId (a library or search result id) or a track object"
    ))
}

fn source_provider(a: &Value) -> Result<Option<String>, CommandError> {
    let provider = optional_str_arg(a, "sourceProvider", 64)?.map(|p| canonical_source(&p));
    // "best" is the user's choice to let the host pick from its source order.
    let provider = provider.filter(|p| p != "best");
    if let Some(provider) = &provider {
        if !burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS
            .contains(&provider.as_str())
        {
            return Err(unknown_source(provider, "sourceProvider"));
        }
    }
    Ok(provider)
}

fn bool_arg(a: &Value, key: &str) -> Result<Option<bool>, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(CommandError::invalid_argument(format!(
            "{key} must be a boolean"
        ))),
    }
}

/// A candidate as a client chooses from: the candidate itself plus the
/// match policy's verdict. No host paths appear in candidates.
fn candidate_row(rank: usize, candidate: &Candidate, assessment: Option<&Value>) -> Value {
    json!({
        "rank": rank,
        "provider": candidate.provider,
        "score": candidate.score,
        "candidate": candidate,
        "assessment": assessment,
    })
}

fn assessment_json(assessment: &burrata_core::recording_match::MatchAssessment) -> Value {
    json!({
        "action": assessment.action,
        "relationship": assessment.relationship,
        "proofStrength": assessment.proof_strength,
        "accepted": download_pick::accepted(assessment),
    })
}

fn picks(a: &Value) -> Result<std::collections::HashMap<String, Candidate>, CommandError> {
    let mut map = std::collections::HashMap::new();
    let Some(value) = a.get("picks") else {
        return Ok(map);
    };
    let items = value
        .as_array()
        .ok_or_else(|| CommandError::invalid_argument("picks must be an array"))?;
    if items.len() > 500 {
        return Err(CommandError::invalid_argument("At most 500 picks"));
    }
    for item in items {
        let track_id = str_arg(item, "trackId", 300)?;
        let candidate = candidate_arg(
            item.get("candidate")
                .ok_or_else(|| CommandError::invalid_argument("A pick needs a candidate"))?,
            "pick candidate",
        )?;
        if map.insert(track_id, candidate).is_some() {
            return Err(CommandError::invalid_argument(
                "A track can have only one pick",
            ));
        }
    }
    Ok(map)
}

fn operation_id(a: &Value) -> Result<Option<String>, CommandError> {
    let id = optional_str_arg(a, "operationId", 36)?;
    if let Some(id) = &id {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(CommandError::invalid_argument("operationId must be a UUID"));
        }
    }
    Ok(id.map(|id| id.to_ascii_lowercase()))
}

fn signature(a: &Value) -> String {
    let mut a = a.clone();
    if let Some(object) = a.as_object_mut() {
        object.remove("dryRun");
        object.remove("operationId");
    }
    crate::canonical(&a)
}

async fn start_operation(
    ctx: &ServiceCtx,
    a: &Value,
    kind: &'static str,
    name: String,
    tracks: Vec<Track>,
    playlist_context: Option<burrata_core::models::DownloadPlaylistContext>,
) -> Result<Value, CommandError> {
    ctx.downloads
        .check_destination(optional_str_arg(a, "destination", 16)?.as_deref())?;
    let mut picks = picks(a)?;
    let mut operation_tracks = Vec::with_capacity(tracks.len());
    for track in tracks {
        let pick = picks.remove(&track.id);
        operation_tracks.push(OperationTrack { track, pick });
    }
    if let Some(stray) = picks.keys().next() {
        return Err(CommandError::invalid_argument(format!(
            "pick for {stray} is not one of the tracks"
        )));
    }
    let params = OperationParams {
        output_profile: output_profile(a)?,
        playlist_context,
        source_provider: source_provider(a)?,
        auto: bool_arg(a, "auto")?.unwrap_or(true),
    };
    if dry_run_requested(a)? {
        return Ok(planned_change(
            if a.get("tracks").is_some() {
                "download_on_server"
            } else if kind == "album" {
                "download_album"
            } else {
                "download_playlist"
            },
            ctx.downloads
                .plan(ctx, kind, &name, &operation_tracks, &params),
        ));
    }
    let (id, reused) = ctx.downloads.start(
        ctx,
        NewOperation {
            id: operation_id(a)?,
            kind,
            name,
            tracks: operation_tracks,
            params,
            signature: signature(a),
        },
    )?;
    let mut status = ctx.downloads.status(ctx, &id)?;
    status["reused"] = json!(reused);
    Ok(status)
}

/// Rebuild from an allowlist on both sides of the link. Never forward a
/// desktop path, provider URL, credential, candidate or arbitrary provenance.
pub fn linked_metadata(a: &Value) -> Result<Value, CommandError> {
    let kind = str_arg(a, "kind", 16)?;
    let rows = a["tracks"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 500)
        .ok_or_else(|| CommandError::invalid_argument("Expected 1 to 500 recordings"))?;
    if !matches!(kind.as_str(), "track" | "album" | "playlist")
        || (kind == "track" && rows.len() != 1)
    {
        return Err(CommandError::invalid_argument(
            "Invalid recording selection",
        ));
    }
    let mut tracks = vec![];
    for row in rows {
        let mut t = json!({"artist":str_arg(row,"artist",500)?,"title":str_arg(row,"title",500)?});
        for key in ["album", "albumArtist", "version", "isrc", "releaseDate"] {
            if let Some(value) = row[key].as_str().filter(|s| !s.trim().is_empty()) {
                t[key] = json!(value.chars().take(500).collect::<String>());
            }
        }
        for key in ["trackNumber", "discNumber", "durationSeconds"] {
            if row[key].is_number() {
                t[key] = row[key].clone();
            }
        }
        for key in ["recordingId", "musicbrainzReleaseGroupId"] {
            if let Some(id) = row[key]
                .as_str()
                .or_else(|| row["provenance"][key].as_str())
                .and_then(|v| uuid::Uuid::parse_str(v).ok())
            {
                t[key] = json!(id.to_string());
            }
        }
        tracks.push(t);
    }
    let name = optional_str_arg(a, "name", 200)?.unwrap_or_else(|| {
        tracks[0]["title"]
            .as_str()
            .unwrap_or("Download")
            .chars()
            .take(200)
            .collect()
    });
    // The sheet's Source choice travels as given (best means the server's own
    // order); an older client that sends none gets Soulseek, as before.
    let mut args = json!({"tracks":tracks,"kind":kind,"name":name,"destination":"server"});
    match source_provider(a)? {
        Some(provider) => args["sourceProvider"] = json!(provider),
        None if a.get("sourceProvider").is_none_or(Value::is_null) => {
            args["sourceProvider"] = json!("slskd")
        }
        // Both the sending device and the server sanitize this payload. Preserve
        // explicit "best" until start_operation, or the second pass applies
        // the legacy Soulseek default to a missing field.
        None => args["sourceProvider"] = json!("best"),
    }
    if let Some(id) = operation_id(a)? {
        args["operationId"] = json!(id);
    }
    if let Some(pick) = optional_str_arg(a, "pickCandidateId", 200)? {
        if kind != "track" {
            return Err(CommandError::invalid_argument(
                "A chosen match applies to one track",
            ));
        }
        args["pickCandidateId"] = json!(pick);
    }
    Ok(args)
}

/// Candidates this server offered to a linked client, kept briefly so a pick
/// travels as an id and never as a URL or file the server would then fetch.
static OFFERED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::VecDeque<(std::time::Instant, Candidate)>>,
> = std::sync::LazyLock::new(Default::default);
const OFFER_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const OFFER_LIMIT: usize = 400;

fn offer_key(candidate: &Candidate) -> String {
    format!("{}:{}", candidate.provider, candidate.id)
}

fn remember_offers(candidates: &[Candidate]) {
    let mut offered = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    offered.retain(|(at, _)| at.elapsed() < OFFER_TTL);
    for candidate in candidates {
        let key = offer_key(candidate);
        offered.retain(|(_, old)| offer_key(old) != key);
        offered.push_back((std::time::Instant::now(), candidate.clone()));
    }
    while offered.len() > OFFER_LIMIT {
        offered.pop_front();
    }
}

fn offered_candidate(key: &str) -> Option<Candidate> {
    let offered = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    offered
        .iter()
        .find(|(at, c)| at.elapsed() < OFFER_TTL && offer_key(c) == key)
        .map(|(_, c)| c.clone())
}

/// What a linked client may see of a candidate: display facts only.
fn candidate_view(rank: usize, candidate: &Candidate) -> Value {
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let formats: Vec<Value> = candidate
        .formats
        .iter()
        .take(12)
        .map(|f| {
            json!({"id": cut(&f.id, 100), "codec": cut(&f.codec, 24), "extension": cut(&f.extension, 12),
                "bitrate": f.bitrate, "sampleRate": f.sample_rate, "sizeBytes": f.size_bytes, "lossless": f.lossless})
        })
        .collect();
    let mut view = json!({
        "rank": rank,
        "key": offer_key(candidate),
        "id": cut(&candidate.id, 200),
        "provider": candidate.provider,
        "title": cut(&candidate.title, 300),
        "uploader": candidate.uploader.as_deref().map(|u| cut(u, 120)),
        "durationSeconds": candidate.duration_seconds,
        "permission": cut(&candidate.permission, 24),
        "confidence": cut(&candidate.confidence, 24),
        "score": candidate.score,
        "official": candidate.official,
        "reasons": candidate.reasons.iter().take(8).map(|r| cut(r, 200)).collect::<Vec<_>>(),
        "formats": formats,
        "url": if candidate.url.starts_with("https://") { cut(&candidate.url, 500) } else { String::new() },
    });
    if let Some(burrata_core::models::CandidateSource::Soulseek {
        username,
        filename,
        size_bytes,
        bitrate_kbps,
        ..
    }) = &candidate.source
    {
        let base = filename.rsplit(['\\', '/']).next().unwrap_or("");
        view["source"] = json!({"kind": "soulseek", "username": cut(username, 80),
            "filename": cut(base, 300), "size_bytes": size_bytes, "bitrate_kbps": bitrate_kbps});
    }
    view
}

/// The server's own recording rows for an allowlisted linked payload.
fn linked_tracks(args: &Value) -> Result<Vec<Track>, CommandError> {
    let mut tracks = vec![];
    for row in args["tracks"].as_array().unwrap() {
        use sha2::{Digest, Sha256};
        let key = format!("{:x}", Sha256::digest(crate::canonical(row).as_bytes()));
        let mut t = json!(Track::default());
        for field in [
            "artist",
            "title",
            "version",
            "album",
            "albumArtist",
            "isrc",
            "trackNumber",
            "discNumber",
            "durationSeconds",
            "releaseDate",
        ] {
            t[field] = row[field].clone();
        }
        t["provider"] = json!("linked-recording");
        t["providerId"] = json!(key);
        t["id"] = json!(format!("linked-recording:{key}"));
        t["provenance"] = json!({"recordingId":row["recordingId"],"musicbrainzReleaseGroupId":row["musicbrainzReleaseGroupId"]});
        tracks.push(
            serde_json::from_value(t)
                .map_err(|_| CommandError::invalid_argument("Invalid recording metadata"))?,
        );
    }
    Ok(tracks)
}

/// Ask the linked download server for matches. `None` when no server is linked (the caller
/// then searches on this host).
async fn forward_candidates(
    host: &dyn crate::ReleaseDownloadHost,
    track: &Value,
    provider: &str,
    request_id: Option<&str>,
) -> Result<Option<Value>, CommandError> {
    let linked = host
        .linked_download("download_server_status", json!({}))
        .await
        .ok()
        .and_then(|status| status["linked"].as_bool())
        .unwrap_or(false);
    if !linked {
        return Ok(None);
    }
    let mut args = json!({"track": track, "source": provider});
    if let Some(id) = request_id {
        args["requestId"] = json!(id);
    }
    host.linked_download("find_server_candidates", args)
        .await
        .map(Some)
}

/// Turn `trackIds` (or one `trackId`) into the `tracks` rows the link carries, using the
/// same id validation as get_track. Rows already given in `tracks` win.
fn resolve_track_ids(ctx: &ServiceCtx, a: &mut Value) -> Result<(), CommandError> {
    if a.get("tracks").is_some_and(|t| !t.is_null()) {
        return Ok(());
    }
    let ids = if a.get("trackIds").is_some_and(|t| !t.is_null()) {
        string_array(a, "trackIds", 500)?
    } else if let Some(id) = optional_str_arg(a, "trackId", 512)? {
        vec![id]
    } else {
        return Ok(());
    };
    let checked = crate::handlers::GUEST_DOWNLOAD_ROWS
        .try_with(Clone::clone)
        .ok();
    let tracks = ids
        .iter()
        .map(|id| match &checked {
            Some(rows) => rows
                .iter()
                .find(|row| &row.id == id)
                .cloned()
                .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Track was not found")),
            None => required_track(&ctx.store, id),
        })
        .collect::<Result<Vec<_>, _>>()?;
    a["tracks"] = json!(tracks);
    Ok(())
}

/// A linked server is sent names, not tapes, and would fetch another recording: concert songs
/// are downloaded here. Returns how many were left out, and refuses when nothing else was asked for.
fn leave_out_concert_songs(a: &mut Value) -> Result<usize, CommandError> {
    let Some(rows) = a["tracks"].as_array_mut() else {
        return Ok(0);
    };
    let asked = rows.len();
    rows.retain(|row| row["provider"] != burrata_providers::relisten::PROVIDER);
    let left_out = asked - rows.len();
    if left_out > 0 && rows.is_empty() {
        return Err(CommandError::new(
            ErrorCode::OperationFailed,
            burrata_providers::relisten::playback::NOT_SENT_TO_SERVER,
        ));
    }
    Ok(left_out)
}

fn report_left_out(mut result: Value, left_out: usize) -> Value {
    if left_out > 0 && result.is_object() {
        result["skippedConcertSongs"] = json!(left_out);
        result["skippedReason"] = json!(burrata_providers::relisten::playback::NOT_SENT_TO_SERVER);
    }
    result
}

async fn linked_start(ctx: &ServiceCtx, mut a: Value) -> Result<Value, CommandError> {
    // A guest's names come from the rows the gate checked. Without them nothing is planned:
    // never from the host's saved row.
    if burrata_store::storage::is_guest_call()
        && crate::handlers::GUEST_DOWNLOAD_ROWS
            .try_with(|_| ())
            .is_err()
    {
        return Err(CommandError::new(
            ErrorCode::NotFound,
            "That track is not available",
        ));
    }
    if ctx.downloads.destination() == "device" {
        if let Some(id) = optional_str_arg(&a, "playlistId", 300)? {
            let collection = ctx
                .store
                .list_collections()
                .map_err(CommandError::failed)?
                .into_iter()
                .find(|c| c.id == id)
                .ok_or_else(|| CommandError::invalid_argument("Unknown playlist"))?;
            a["kind"] = json!("playlist");
            a["name"] = json!(collection.name.chars().take(200).collect::<String>());
            a["tracks"] = json!(ctx
                .store
                .list_tracks("collection", Some(&id))
                .map_err(CommandError::failed)?);
        } else {
            resolve_track_ids(ctx, &mut a)?;
        }
        let left_out = leave_out_concert_songs(&mut a)?;
        let args = linked_metadata(&a)?;
        if dry_run_requested(&a)? {
            return Ok(report_left_out(
                planned_change("download_on_server", args),
                left_out,
            ));
        }
        return ctx
            .release_downloads
            .as_ref()
            .ok_or_else(|| CommandError::failed("No desktop link"))?
            .linked_download("download_on_server", args)
            .await
            .map(|result| report_left_out(result, left_out));
    }
    resolve_track_ids(ctx, &mut a)?;
    let left_out = leave_out_concert_songs(&mut a)?;
    let mut args = linked_metadata(&a)?;
    args["dryRun"] = json!(dry_run_requested(&a)?);
    let tracks = linked_tracks(&args)?;
    if let Some(key) = args.get("pickCandidateId").and_then(Value::as_str) {
        let candidate = offered_candidate(key).ok_or_else(|| {
            CommandError::invalid_argument("That match expired; choose a source again")
        })?;
        let [only] = tracks.as_slice() else {
            return Err(CommandError::invalid_argument(
                "A chosen match applies to one track",
            ));
        };
        args["picks"] = json!([{"trackId": only.id, "candidate": candidate}]);
    }
    let kind = match args["kind"].as_str() {
        Some("album") => "album",
        Some("playlist") => "playlist",
        _ => "track",
    };
    let name = str_arg(&args, "name", 200)?;
    start_operation(ctx, &args, kind, name, tracks, None)
        .await
        .map(|result| report_left_out(result, left_out))
}

#[cfg(test)]
mod forward_tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn concert_songs_are_left_out_of_a_server_download() {
        let mut args = json!({"tracks": [{"provider": "relisten", "title": "A"}, {"title": "B"}]});
        assert_eq!(leave_out_concert_songs(&mut args).unwrap(), 1);
        assert_eq!(args["tracks"], json!([{"title": "B"}]));
        let mut only = json!({"tracks": [{"provider": "relisten", "title": "A"}]});
        let refused = leave_out_concert_songs(&mut only).unwrap_err();
        assert_eq!(
            refused.message,
            burrata_providers::relisten::playback::NOT_SENT_TO_SERVER
        );
    }

    struct Host {
        linked: bool,
        calls: Mutex<Vec<(&'static str, Value)>>,
    }
    impl crate::ReleaseDownloadHost for Host {
        fn linked_download(
            &self,
            tool: &'static str,
            args: Value,
        ) -> futures_util::future::BoxFuture<'_, Result<Value, CommandError>> {
            self.calls.lock().unwrap().push((tool, args));
            let linked = self.linked;
            Box::pin(async move {
                Ok(match tool {
                    "download_server_status" => json!({"linked": linked}),
                    _ => json!({"items": [{"id": "from-the-server"}]}),
                })
            })
        }
        fn start_release_download(&self, _: &Value) -> Result<Value, CommandError> {
            unreachable!()
        }
        fn start_local_playlist_download(&self, _: &Value) -> Result<Value, CommandError> {
            unreachable!()
        }
        fn download_status(&self, _: &Value) -> Result<Value, CommandError> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn a_linked_desktop_asks_the_download_server_and_an_unlinked_one_searches_locally() {
        let track = json!({"artist": "A", "title": "T"});
        let linked = Host {
            linked: true,
            calls: Mutex::new(vec![]),
        };
        let found = forward_candidates(&linked, &track, "slskd", Some("r1"))
            .await
            .unwrap();
        assert_eq!(found.unwrap()["items"][0]["id"], "from-the-server");
        let calls = linked.calls.lock().unwrap();
        assert_eq!(calls[1].0, "find_server_candidates");
        assert_eq!(
            calls[1].1,
            json!({"track": track, "source": "slskd", "requestId": "r1"})
        );
        drop(calls);
        let unlinked = Host {
            linked: false,
            calls: Mutex::new(vec![]),
        };
        assert!(forward_candidates(&unlinked, &track, "slskd", None)
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            unlinked.calls.lock().unwrap().len(),
            1,
            "only the status probe, no search"
        );
    }
}

#[test]
fn unknown_source_names_the_accepted_values_and_clips_the_echo() {
    assert_eq!(canonical_source("soulseek"), "slskd");
    assert_eq!(canonical_source("youtube"), "youtube");
    let long = "0f6d1a52-4b0e-4f3a-9a3e-6a1f2d0c9b11".repeat(4);
    let message = unknown_source(&long, "source").to_string();
    assert!(
        message.contains("monochrome, slskd (or soulseek), youtube, soundcloud, bandcamp"),
        "{message}"
    );
    assert!(message.contains("trackId"), "{message}");
    assert!(message.contains("..."), "{message}");
    assert!(message.len() < 300, "{message}");
}

#[test]
fn linked_payload_is_bounded_and_metadata_only() {
    let v=linked_metadata(&json!({"kind":"track","tracks":[{"artist":"A","title":"T","sourceUrl":"private","localPath":"private","provenance":{"other":"private"}}]})).unwrap();
    assert_eq!(v["tracks"][0], json!({"artist":"A","title":"T"}));
    assert_eq!(v["sourceProvider"], "slskd");
    assert!(linked_metadata(&json!({"kind":"track","tracks":[]})).is_err());
    // The sheet's Source choice is honoured; "best" leaves the choice to the server.
    let row = json!([{"artist":"A","title":"T"}]);
    let with = |source: Value| {
        linked_metadata(&json!({"kind":"track","tracks":row,"sourceProvider":source})).unwrap()
    };
    assert_eq!(with(json!("youtube"))["sourceProvider"], "youtube");
    assert_eq!(with(json!("bandcamp"))["sourceProvider"], "bandcamp");
    for source in [json!("best"), json!("slskd"), json!("youtube"), Value::Null] {
        let sent = with(source.clone());
        let received = linked_metadata(&sent).unwrap();
        let expected = match source.as_str() {
            Some("best") => None,
            Some(provider) => Some(provider),
            None => Some("slskd"),
        };
        assert_eq!(source_provider(&received).unwrap().as_deref(), expected);
    }
    assert!(
        linked_metadata(&json!({"kind":"track","tracks":row,"sourceProvider":"napster"})).is_err()
    );
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "find_download_candidates" => {
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                // A concert song has one source, its own tape: nothing is searched.
                if a.get("trackId").is_some() || a.get("track").is_some() {
                    let track = crate::tracks::track_arg(&ctx.store, &a)?;
                    if track.provider == burrata_providers::relisten::PROVIDER {
                        let own = burrata_providers::relisten::download::candidate(&track);
                        return Ok(json!({"items": [candidate_row(1, &own, None)]}));
                    }
                }
                // The Download picker's own form: one provider for the app's track row, cancellable by `requestId`.
                if let Some(provider) = optional_str_arg(&a, "providerId", 32)? {
                    let track = crate::tracks::track_arg(&ctx.store, &a)?;
                    let request_id = optional_str_arg(&a, "requestId", 64)?;
                    let (guard, cancel, cancel_keepalive) = match (&ctx.provider_reads, request_id)
                    {
                        (Some(reads), Some(id)) => {
                            let guard = reads.begin(id).map_err(CommandError::failed)?;
                            let cancel = guard.cancellation();
                            (Some(guard), cancel, None)
                        }
                        _ => {
                            let (sender, cancel) = tokio::sync::watch::channel(false);
                            (None, cancel, Some(sender))
                        }
                    };
                    let found = if provider == "slskd" {
                        ctx.acquisition
                            .find_slskd_candidates_for_track_with_cancel(&track, cancel)
                            .await
                    } else {
                        let deadline = burrata_providers::playback_sources::PlaybackDeadline::after(
                            std::time::Duration::from_secs(22),
                        );
                        ctx.acquisition
                            .find_download_candidates_with_cached_aliases(
                                &track, &provider, &settings, cancel, deadline,
                            )
                            .await
                    };
                    drop(guard);
                    drop(cancel_keepalive);
                    let found = found.map_err(CommandError::failed)?;
                    return Ok(json!({"items": found
                        .iter()
                        .enumerate()
                        .map(|(index, candidate)| candidate_row(index + 1, candidate, None))
                        .collect::<Vec<_>>()}));
                }
                let track = required_track(&ctx.store, &str_arg(&a, "trackId", 300)?)?;
                let providers = if a.get("providers").is_some() {
                    let list = string_array(&a, "providers", 5)?;
                    for provider in &list {
                        if !burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS
                            .contains(&provider.as_str())
                        {
                            return Err(unknown_source(provider, "providers"));
                        }
                    }
                    list
                } else {
                    download_pick::provider_order(
                        &settings,
                        source_provider(&a)?.as_deref(),
                        ctx.acquisition.bandcamp_playback_enabled(),
                    )
                };
                let (_stop, cancel) = tokio::sync::watch::channel(false);
                let _ = download_ops::prepare_identity(ctx, &track, cancel.clone()).await;
                let ops = download_ops::CtxSourceOps::new(ctx, settings.clone(), cancel);
                let mut items = Vec::new();
                let mut failures = Vec::new();
                let mut recommended: Option<Candidate> = None;
                for provider in &providers {
                    let found = match ops.find(&track, provider).await {
                        Ok(found) => found,
                        Err(error) => {
                            failures.push(format!("{provider}: {error}"));
                            continue;
                        }
                    };
                    let rows: Vec<(
                        Candidate,
                        Option<burrata_core::recording_match::MatchAssessment>,
                    )> = download_pick::eligible_candidates(provider, found)
                        .into_iter()
                        .map(|candidate| {
                            let assessment = ops.assess(&track, &candidate).ok();
                            (candidate, assessment)
                        })
                        .collect();
                    let verdicts: std::collections::HashMap<String, _> = rows
                        .iter()
                        .filter_map(|(c, a)| a.clone().map(|a| (c.id.clone(), a)))
                        .collect();
                    for candidate in download_pick::rank_candidates(rows) {
                        let verdict = verdicts.get(&candidate.id);
                        if recommended.is_none() && verdict.is_some_and(download_pick::accepted) {
                            recommended = Some(candidate.clone());
                        }
                        let json = verdict.map(assessment_json);
                        items.push(candidate_row(items.len() + 1, &candidate, json.as_ref()));
                    }
                }
                Ok(json!({
                    "trackId": track.id,
                    "providers": providers,
                    "autoPick": settings.auto_pick_download_source,
                    "recommended": recommended.map(|c| c.id),
                    "items": items,
                    "failures": failures,
                }))
            }
            "enqueue_download" => {
                // The app sends `{request: {track, candidate, ...}}` with the track as the
                // user edited it; a client may also name a saved track by `trackId`.
                let mut a = a;
                if let Some(Value::Object(request)) = a.get("request").cloned() {
                    if let Some(outer) = a.as_object_mut() {
                        outer.remove("request");
                        for (key, value) in request {
                            if !value.is_null() {
                                outer.entry(key).or_insert(value);
                            }
                        }
                    }
                }
                let track =
                    download_ops::download_caller(crate::tracks::track_arg(&ctx.store, &a)?);
                let destination = ctx
                    .downloads
                    .check_destination(optional_str_arg(&a, "destination", 16)?.as_deref())?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let explicit = a
                    .get("candidate")
                    .filter(|v| !v.is_null())
                    .map(|v| candidate_arg(v, "candidate"))
                    .transpose()?;
                let auto = bool_arg(&a, "auto")?;
                if explicit.is_some() && auto == Some(true) {
                    return Err(CommandError::invalid_argument(
                        "Pass either a candidate or auto, not both",
                    ));
                }
                let profile = output_profile(&a)?;
                let playlist_context = download_playlist_context(&a)?;
                let format_id = optional_str_arg(&a, "formatId", 300)?;
                let chapter_ids = a
                    .get("chapterIds")
                    .filter(|v| !v.is_null())
                    .map(|_| string_array(&a, "chapterIds", 500))
                    .transpose()?;
                let disposition = a
                    .get("disposition")
                    .filter(|v| !v.is_null())
                    .map(|v| {
                        serde_json::from_value(v.clone()).map_err(|e| {
                            CommandError::invalid_argument(format!("Invalid file disposition: {e}"))
                        })
                    })
                    .transpose()?;
                // Without a candidate the host picks, when asked to or when
                // the user turned automatic picking on.
                let picked_by = if explicit.is_some() {
                    "client"
                } else if auto.unwrap_or(settings.auto_pick_download_source) {
                    "auto"
                } else {
                    return Err(CommandError::invalid_argument(
                        "Choose a candidate (find_download_candidates) or pass auto: true",
                    ));
                };
                // A concert song has one source, its own tape.
                let concert = track.provider == burrata_providers::relisten::PROVIDER;
                let explicit = if concert {
                    if explicit
                        .as_ref()
                        .is_some_and(|chosen| chosen.id != track.id)
                    {
                        return Err(CommandError::invalid_argument(
                            burrata_providers::relisten::playback::NOT_A_SOURCE,
                        ));
                    }
                    Some(burrata_providers::relisten::download::candidate(&track))
                } else {
                    explicit
                };
                let candidate = match explicit {
                    Some(candidate) => candidate,
                    None => {
                        let (_stop, cancel) = tokio::sync::watch::channel(false);
                        let _ = download_ops::prepare_identity(ctx, &track, cancel.clone()).await;
                        let mut policy = settings.clone();
                        if dry_run_requested(&a)?
                            || chapter_ids.is_some()
                            || format_id.is_some()
                            || matches!(
                                &disposition,
                                Some(burrata_core::models::ReplacementDisposition::Replace { .. })
                            )
                        {
                            policy.ai_matching.enabled = false;
                        }
                        let ops = download_ops::CtxSourceOps::new(ctx, policy, cancel);
                        let providers = download_pick::provider_order(
                            &settings,
                            source_provider(&a)?.as_deref(),
                            ctx.acquisition.bandcamp_playback_enabled(),
                        );
                        let resolution = download_pick::resolve_source(
                            &ops,
                            &track,
                            &providers,
                            None,
                            None,
                            settings.soulseek_wait_for_source,
                        )
                        .await;
                        match resolution.candidate {
                            Some(candidate) => candidate,
                            None if resolution.waiting_for_soulseek => {
                                if dry_run_requested(&a)? {
                                    return Ok(planned_change(
                                        "enqueue_download",
                                        json!({"trackId": track.id, "pickedBy": "auto", "waitForSoulseek": true, "destination": destination}),
                                    ));
                                }
                                let watch = ctx
                                    .acquisition
                                    .queue_download_watch(
                                        DownloadWatchRequest {
                                            track: track.clone(),
                                            output_profile: profile,
                                            playlist_context,
                                            requires_lossless: false,
                                        },
                                        &settings,
                                    )
                                    .await
                                    .map_err(CommandError::failed)?;
                                return Ok(json!({
                                    "watching": true,
                                    "watchId": watch.id,
                                    "destination": destination,
                                    "pickedBy": "auto",
                                }));
                            }
                            None => {
                                return Err(CommandError::new(
                                    ErrorCode::OperationFailed,
                                    format!(
                                        "No suitable source was found: {}",
                                        resolution.failures.join("; ")
                                    ),
                                ))
                            }
                        }
                    }
                };
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "enqueue_download",
                        json!({
                            "trackId": track.id,
                            "pickedBy": picked_by,
                            "candidate": candidate,
                            "destination": destination,
                            "outputProfile": profile,
                        }),
                    ));
                }
                let job = download_ops::enqueue_job(
                    ctx,
                    &settings,
                    track,
                    candidate,
                    picked_by == "client",
                    EnqueueOptions {
                        destination,
                        operation_id: None,
                        output_profile: &profile,
                        playlist_context,
                        format_id,
                        chapter_ids,
                        disposition,
                    },
                )
                .await
                .map_err(CommandError::failed)?;
                Ok(json!({"job": job_json(job), "destination": destination, "pickedBy": picked_by}))
            }
            "download_on_server" => linked_start(ctx, a).await,
            "download_server_status" => {
                // A desktop asks the link it holds; a standalone server is the download server.
                if ctx.downloads.destination() == "device" {
                    return Ok(match ctx.release_downloads.as_ref() {
                        Some(host) => {
                            host.linked_download("download_server_status", json!({}))
                                .await?
                        }
                        None => json!({"linked": false, "reachable": false, "role": "device"}),
                    });
                }
                Ok(json!({"linked": false, "reachable": true, "role": "server"}))
            }
            "find_server_candidates" => {
                // `source` is the documented name; `providerId` stays as an alias. Both name the
                // download SOURCE to search, never the track.
                let named = match optional_str_arg(&a, "source", 64)? {
                    Some(source) => source,
                    None => str_arg(&a, "providerId", 64)?,
                };
                let provider = canonical_source(&named);
                if !burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS
                    .contains(&provider.as_str())
                {
                    return Err(unknown_source(&named, "source"));
                }
                let row = match a.get("track") {
                    Some(row) if !row.is_null() => row.clone(),
                    // A plain trackId: the same ids get_track accepts (library, search
                    // result, MusicBrainz, Jellyfin), whatever their length.
                    _ => match optional_str_arg(&a, "trackId", 512)? {
                        Some(id) => json!(required_track(&ctx.store, &id)?),
                        None => {
                            return Err(CommandError::invalid_argument(
                                "Give a track object or a trackId",
                            ))
                        }
                    },
                };
                let metadata = linked_metadata(&json!({"kind": "track", "tracks": [row]}))?;
                // A desktop with a paired download server asks that server, the same way
                // download_on_server does; the server's own sources are the ones that matter.
                let request_id = optional_str_arg(&a, "requestId", 64)?;
                if ctx.downloads.destination() == "device" {
                    if let Some(host) = ctx.release_downloads.as_deref() {
                        if let Some(found) = forward_candidates(
                            host,
                            &metadata["tracks"][0],
                            &provider,
                            request_id.as_deref(),
                        )
                        .await?
                        {
                            return Ok(found);
                        }
                    }
                }
                let track = serde_json::to_value(
                    linked_tracks(&metadata)?
                        .into_iter()
                        .next()
                        .ok_or_else(|| CommandError::invalid_argument("Give a track"))?,
                )
                .map_err(|e| CommandError::failed(e.to_string()))?;
                let mut find = json!({"providerId": provider, "track": track});
                if let Some(id) = &request_id {
                    find["requestId"] = json!(id);
                }
                let found = call(ctx, "find_download_candidates", find).await;
                let found = match found {
                    Err(error) if provider == "slskd" && ctx.downloads.destination() == "device" => {
                        return Err(CommandError::failed(format!(
                            "No download server linked, and this host has no Soulseek source ({error})"
                        )))
                    }
                    other => other?,
                };
                let mut candidates = Vec::new();
                for item in found["items"].as_array().into_iter().flatten() {
                    if let Ok(c) = serde_json::from_value::<Candidate>(item["candidate"].clone()) {
                        candidates.push(c);
                    }
                }
                remember_offers(&candidates);
                Ok(json!({"items": candidates
                    .iter()
                    .enumerate()
                    .map(|(i, c)| candidate_view(i + 1, c))
                    .collect::<Vec<_>>()}))
            }
            "download_album" => {
                let ids = string_array(&a, "trackIds", 500)?;
                let mut tracks = Vec::with_capacity(ids.len());
                for id in &ids {
                    tracks.push(required_track(&ctx.store, id)?);
                }
                let title = optional_str_arg(&a, "name", 200)?
                    .or_else(|| tracks.first().and_then(|t| t.album.clone()))
                    .unwrap_or_else(|| "Album".into());
                start_operation(ctx, &a, "album", title, tracks, None).await
            }
            "download_playlist" => {
                let id = str_arg(&a, "playlistId", 300)?;
                let collection = ctx
                    .store
                    .list_collections()
                    .map_err(CommandError::failed)?
                    .into_iter()
                    .find(|c| c.id == id)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "Playlist was not found")
                    })?;
                let tracks = ctx
                    .store
                    .list_tracks("collection", Some(&id))
                    .map_err(CommandError::failed)?;
                let context = burrata_core::models::DownloadPlaylistContext {
                    id: collection.id,
                    name: collection.name.clone(),
                };
                start_operation(ctx, &a, "playlist", collection.name, tracks, Some(context)).await
            }
            "list_download_operations" => {
                let linked = bool_arg(&a, "linked")?.unwrap_or(false);
                if linked && ctx.downloads.destination() == "device" {
                    return ctx
                        .release_downloads
                        .as_ref()
                        .ok_or_else(|| CommandError::failed("No desktop link"))?
                        .linked_download("list_download_operations", json!({"linked":true}))
                        .await;
                }
                let items = if linked {
                    ctx.downloads.linked_operations(ctx)
                } else {
                    ctx.downloads.list(ctx)
                };
                Ok(json!({"total": items.len(), "items": items}))
            }
            "get_download_operation" => ctx.downloads.status(ctx, &str_arg(&a, "operationId", 36)?),
            "cancel_download_operation" => {
                ctx.downloads
                    .cancel(ctx, &str_arg(&a, "operationId", 36)?)
                    .await
            }
            "retry_download_operation" => {
                let id = str_arg(&a, "operationId", 36)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "retry_download_operation",
                        ctx.downloads.retry_preview(ctx, &id)?,
                    ));
                }
                ctx.downloads.retry(ctx, &id).await
            }
            "retry_download_import" => {
                let job = optional_str_arg(&a, "jobId", 300)?;
                let operation = optional_str_arg(&a, "operationId", 36)?;
                let dry = dry_run_requested(&a)?;
                let result = ctx
                    .downloads
                    .retry_import(ctx, job.as_deref(), operation.as_deref(), dry)
                    .await?;
                if dry {
                    return Ok(planned_change("retry_download_import", result));
                }
                Ok(result)
            }
            "resolve_album_import" => {
                let id = str_arg(&a, "operationId", 36)?;
                let action = str_arg(&a, "action", 16)?;
                ctx.downloads.resolve_album_import(ctx, &id, &action).await
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}

#[test]
fn a_linked_pick_is_an_offered_id_and_the_view_is_display_only() {
    let mut candidate = Candidate {
        id: "slskd:abc".into(),
        provider: "slskd".into(),
        url: "file:///home/me/secret.flac".into(),
        title: "Song".into(),
        reasons: vec!["availability:free-upload-slot".into()],
        source: Some(burrata_core::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "C:\\Music\\Album\\01 Song.flac".into(),
            size_bytes: 123,
            bitrate_kbps: None,
            search_id: Some("search".into()),
            batch_id: None,
            transfer_id: Some("transfer".into()),
        }),
        ..Default::default()
    };
    let view = candidate_view(1, &candidate);
    assert_eq!(view["url"], "");
    assert_eq!(view["source"]["filename"], "01 Song.flac");
    assert!(view["source"].get("search_id").is_none());
    assert!(view["source"].get("transfer_id").is_none());
    remember_offers(std::slice::from_ref(&candidate));
    let found = offered_candidate(&view["key"].as_str().unwrap().to_string()).unwrap();
    assert_eq!(found.id, "slskd:abc");
    assert!(offered_candidate("slskd:never-offered").is_none());
    candidate.provider = "youtube".into();
    assert!(offered_candidate(&offer_key(&candidate)).is_none());
    let row = json!({"artist":"A","title":"T"});
    let args = linked_metadata(
        &json!({"kind":"track","tracks":[row.clone()],"pickCandidateId":"slskd:slskd:abc"}),
    )
    .unwrap();
    assert_eq!(args["pickCandidateId"], "slskd:slskd:abc");
    assert!(linked_metadata(
        &json!({"kind":"album","tracks":[row.clone(), row],"pickCandidateId":"x"})
    )
    .is_err());
}
