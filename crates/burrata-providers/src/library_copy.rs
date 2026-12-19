//! "Prefer my library copy": before searching online, play the owner's own
//! copy (local file, Jellyfin or Subsonic) of the same recording.
//! Identity and quality policy live in `burrata_core::library_copy`.

use crate::acquisition::AcquisitionManager;
use crate::models::{Settings, Track};
use crate::playback_sources::{
    resolve_inner, PlaybackDeadline, ResolvedSource, ResolvedSourceOrigin, SourceTrace,
};
use crate::resolved_source::FailedPlaybackCandidate;
use crate::storage::Store;
use burrata_core::library_copy::{codec_is_lossless, copy_evidence, CopyEvidence, CopyQuality};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::watch;

/// Catalog and video rows whose audio is otherwise found online.
const STREAM_PROVIDERS: &[&str] = &[
    "spotify",
    "deezer",
    "musicbrainz",
    "lastfm",
    "catalog",
    "youtube",
];
const COPY_BUDGET: Duration = Duration::from_secs(5);

/// The UI's "Play the video instead" sets this on the track it replays.
pub const DECLINED_FLAG: &str = "libraryCopyDeclined";

pub fn eligible(
    track: &Track,
    settings: &Settings,
    failed: &[FailedPlaybackCandidate],
    bypass_local: bool,
) -> bool {
    settings.prefer_library_copy
        && !bypass_local
        && failed.is_empty()
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.playback_range.is_none()
        && track.provenance[DECLINED_FLAG] != true
        && STREAM_PROVIDERS.contains(&track.provider.as_str())
}

struct Copy {
    track: Track,
    kind: &'static str,
    evidence: CopyEvidence,
    codec: Option<String>,
}

fn find_copies(store: &Store, request: &Track) -> Vec<Copy> {
    let mut copies = Vec::new();
    let isrc = request
        .isrc
        .as_deref()
        .and_then(burrata_core::recording_identity::normalize_isrc);
    // Local files the library already owns.
    let query = burrata_core::ownership_types::RecordingQuery {
        track: Track {
            isrc: isrc.clone(),
            ..request.clone()
        },
        recording_mbids: request.provenance["recordingId"]
            .as_str()
            .map(|id| vec![id.to_ascii_lowercase()])
            .unwrap_or_default(),
        provider_refs: Vec::new(),
    };
    if let Ok(decisions) = store.ownership_decisions(&[query]) {
        if let Some(burrata_core::ownership_types::Decision::Owned { local_asset_id, .. }) =
            decisions.into_iter().next()
        {
            if let Ok(Some(asset)) = store.get_asset_by_id(&local_asset_id) {
                let mut track = asset.track.clone();
                track.local_path = Some(asset.path.clone());
                track.asset_id = Some(asset.id.clone());
                track.local_availability = "available".into();
                if track.duration_seconds.is_none() {
                    track.duration_seconds = asset.duration_seconds;
                }
                // The same strict policy applies to local files.
                if let Some(evidence) = copy_evidence(request, &track) {
                    copies.push(Copy {
                        codec: Some(asset.final_codec.clone()),
                        track,
                        kind: "local",
                        evidence,
                    });
                }
            }
        }
    }
    // Media servers (visible catalogs).
    if let Ok(found) = store.server_library_copies(&request.title, isrc.as_deref()) {
        for track in found {
            if let Some(evidence) = copy_evidence(request, &track) {
                let kind = if track.provider == "jellyfin" {
                    "jellyfin"
                } else {
                    "subsonic"
                };
                copies.push(Copy {
                    codec: None,
                    track,
                    kind,
                    evidence,
                });
            }
        }
    }
    // ISRC/MBID evidence outranks a title policy match; local outranks servers.
    copies.sort_by_key(|copy| {
        (
            matches!(copy.evidence, CopyEvidence::ExactPolicy),
            copy.kind != "local",
        )
    });
    copies
}

fn label(kind: &str) -> &'static str {
    match kind {
        "local" => "local",
        "jellyfin" => "Jellyfin",
        _ => "Navidrome",
    }
}

/// Play the owner's copy when one exists, matches strictly and meets the
/// quality condition. Any failure returns `None` so normal resolution runs.
pub async fn resolve_preferred_copy(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Option<ResolvedSource> {
    let quality = CopyQuality::parse(&settings.library_copy_quality);
    let copies =
        crate::playback_sources::run_store_on_blocking_worker(|| find_copies(store, track));
    for copy in copies {
        if *cancel.borrow() || deadline.remaining() < Duration::from_secs(2) {
            return None;
        }
        // Original streams and videos are never known to be lossless up front.
        // A copy whose format is known (local file) is judged before resolving.
        if copy.codec.is_some()
            && !quality.allows(copy.codec.as_deref().map(codec_is_lossless), false)
        {
            trace.event(
                "library_copy_skipped",
                copy.kind,
                json!({"reason":"quality"}),
            );
            continue;
        }
        let limited = PlaybackDeadline::at(deadline.cap(COPY_BUDGET));
        let resolved = Box::pin(resolve_inner(
            store,
            acquisition,
            &copy.track,
            None,
            cancel.clone(),
            trace,
            &[],
            limited,
            1,
            false,
        ))
        .await;
        let Ok(mut source) = resolved else {
            trace.event(
                "library_copy_skipped",
                copy.kind,
                json!({"reason":"unavailable"}),
            );
            continue;
        };
        // A media-server "fallback" that searched online is not the owner's copy.
        let genuine = match copy.kind {
            "local" => source.candidate.is_none() && source.quality["sourceKind"] == "localAsset",
            _ => source.origin == ResolvedSourceOrigin::MediaServer,
        };
        if !genuine {
            continue;
        }
        let codec = copy
            .codec
            .clone()
            .or_else(|| source.quality["codec"].as_str().map(str::to_owned));
        let lossless = codec.as_deref().map(codec_is_lossless);
        if !quality.allows(lossless, false) {
            continue;
        }
        source.quality["libraryCopy"] = library_copy_info(&copy, track, codec, lossless);
        trace.event(
            "library_copy_selected",
            copy.kind,
            json!({"evidence":copy.evidence}),
        );
        return Some(source);
    }
    None
}

pub fn library_copy_info(
    copy_kind: &Copy,
    original: &Track,
    codec: Option<String>,
    lossless: Option<bool>,
) -> Value {
    json!({
        "kind": copy_kind.kind,
        "provider": copy_kind.track.provider,
        "trackId": copy_kind.track.id,
        "originalTrackId": original.id,
        "evidence": copy_kind.evidence,
        "codec": codec.as_deref().map(|codec| codec.to_ascii_uppercase()),
        "lossless": lossless,
        "text": match codec.as_deref() {
            Some(codec) => format!("Playing your {} copy · {}", label(copy_kind.kind), codec.to_ascii_uppercase()),
            None => format!("Playing your {} copy", label(copy_kind.kind)),
        },
        "canPlayOriginal": true,
    })
}
