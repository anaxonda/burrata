//! Recover old chapter-download playlists from their stored source and range.
use burrata_core::models::{Chapter, DownloadRequest, ReplacementDisposition, Track};
use burrata_providers::acquisition::AcquisitionProvider;
use burrata_store::storage::Store;
use serde::Serialize;
use serde_json::json;
use std::collections::{btree_map::Entry, BTreeMap};

fn job_prefix(name: &str) -> Option<&str> {
    let (title, suffix) = name.rsplit_once(" — Chapters (")?;
    let suffix = suffix.strip_suffix(')')?;
    (!title.trim().is_empty()
        && suffix.len() == 8
        && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then_some(suffix)
}

fn recovered_download(mut saved: Track, prefix: &str) -> Result<DownloadRequest, String> {
    let chapter = &saved.provenance["chapter"];
    if saved.provider != "chapter"
        || !chapter.is_object()
        || chapter["jobId"].as_str().is_some_and(|job| {
            !job.get(..prefix.len())
                .is_some_and(|id| id.eq_ignore_ascii_case(prefix))
        })
    {
        return Err("The entry does not belong to this legacy chapter download".into());
    }
    if saved.provenance["acquisition"]["permission"] == "restricted"
        || saved.provenance["audioCandidate"]["permission"] == "restricted"
    {
        return Err("The saved chapter source is restricted".into());
    }
    burrata_providers::chapter_hydration::hydrate_chapter_range(&mut saved)?;
    let range = saved
        .playback_range
        .as_ref()
        .ok_or("The saved chapter range is missing")?;
    let (parent_provider, parent_provider_id) = range
        .parent_track_id
        .split_once(':')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .ok_or("The saved parent identity is invalid")?;
    let expected = format!("{}:{}", range.parent_track_id, range.chapter_id);
    if saved.id != format!("chapter:{expected}") || saved.provider_id != expected {
        return Err("The saved chapter identity does not match its range".into());
    }

    let exact_url = saved.provenance["chapter"]["sourceUrl"]
        .as_str()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or(&range.source_url);
    let mut candidate =
        burrata_providers::playback_sources::linked_candidate_from_url(&saved, exact_url, false)
            .filter(|candidate| matches!(candidate.provider.as_str(), "youtube" | "soundcloud"))
            .ok_or("The saved chapter source is not a supported public track URL")?;
    if burrata_providers::acquisition::validate_source_url(&range.source_url, &candidate.provider)
        .is_err()
        || (candidate.provider == "youtube"
            && burrata_providers::acquisition::youtube_video_id(&range.source_url)
                != burrata_providers::acquisition::youtube_video_id(&candidate.url))
        || (candidate.provider == "soundcloud"
            && burrata_providers::playback_sources::linked_candidate_from_url(
                &saved,
                &range.source_url,
                false,
            )
            .is_none_or(|original| original.url != candidate.url))
    {
        return Err("The saved chapter source does not match its range".into());
    }
    if parent_provider == "youtube" && candidate.id != range.parent_track_id {
        return Err("The saved video does not match the chapter's parent identity".into());
    }
    if candidate.id.is_empty() {
        let acquisition = &saved.provenance["acquisition"];
        candidate.id = acquisition["id"]
            .as_str()
            .filter(|id| {
                id.strip_prefix("soundcloud:").is_some_and(|number| {
                    !number.is_empty()
                        && number.len() <= 20
                        && number.bytes().all(|byte| byte.is_ascii_digit())
                })
            })
            .filter(|_| {
                acquisition["url"]
                    .as_str()
                    .and_then(|url| {
                        burrata_providers::playback_sources::linked_candidate_from_url(
                            &saved, url, false,
                        )
                    })
                    .is_some_and(|original| original.url == candidate.url)
            })
            .map(str::to_owned)
            .or_else(|| (parent_provider == "soundcloud").then(|| range.parent_track_id.clone()))
            .ok_or("The saved SoundCloud chapter has no source identity")?;
    }

    let text = |field: &str| {
        saved.provenance["chapter"][field]
            .as_str()
            .filter(|value| !value.trim().is_empty())
    };
    let parent_title = if range.parent_title.trim().is_empty() {
        text("parentTitle")
            .or(saved.album.as_deref())
            .unwrap_or("Chapter source")
    } else {
        &range.parent_title
    };
    let label = text("label").map(str::to_owned).unwrap_or_else(|| {
        if saved.artist.trim().is_empty() {
            saved.title.clone()
        } else {
            format!("{} - {}", saved.artist, saved.title)
        }
    });
    candidate.title = parent_title.to_owned();
    candidate.duration_seconds = range.parent_duration_seconds;
    candidate.chapters = Some(vec![Chapter {
        id: range.chapter_id.clone(),
        title: label,
        start_seconds: range.start_time,
        end_seconds: range.end_time,
        confidence: text("confidence").unwrap_or("saved").to_owned(),
        suggested_track: None,
        suggestion_confidence: None,
    }]);
    let source_url =
        burrata_providers::acquisition::validate_source_url(&candidate.url, &candidate.provider)?
            .to_string();
    candidate.url.clone_from(&source_url);
    let track = Track {
        id: range.parent_track_id.clone(),
        provider: parent_provider.to_owned(),
        provider_id: parent_provider_id.to_owned(),
        title: parent_title.to_owned(),
        source_url,
        duration_seconds: range.parent_duration_seconds,
        artwork_url: saved.artwork_url,
        provenance: json!({
            "userSelectedSource": {"provider":candidate.provider,"id":candidate.id,"url":candidate.url}
        }),
        ..Track::default()
    };
    Ok(DownloadRequest {
        track,
        candidate,
        format_id: None,
        output_profile: "source".into(),
        disposition: ReplacementDisposition::Keep,
        chapter_ids: Some(vec![range.chapter_id.clone()]),
        playlist_context: None,
    })
}

fn plan_downloads(
    store: &Store,
    collection_id: &str,
) -> Result<(Vec<DownloadRequest>, usize, Vec<String>), String> {
    let name = store
        .list_collections()?
        .into_iter()
        .find(|collection| collection.id == collection_id)
        .ok_or("The playlist is unavailable")?
        .name;
    let prefix = job_prefix(&name).ok_or("This is not a legacy chapter playlist")?;
    let rows = store.list_tracks("collection", Some(collection_id))?;
    let mut requests = BTreeMap::<_, DownloadRequest>::new();
    let mut skipped = 0;
    let mut issues = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        if row.local_availability != "missing" || !seen.insert(row.id.clone()) {
            continue;
        }
        match recovered_download(row, prefix) {
            Ok(mut request) => {
                match requests.entry((request.track.id.clone(), request.candidate.url.clone())) {
                    Entry::Vacant(entry) => {
                        entry.insert(request);
                    }
                    Entry::Occupied(mut entry) => {
                        let group = entry.get_mut();
                        group
                            .chapter_ids
                            .as_mut()
                            .unwrap()
                            .append(request.chapter_ids.as_mut().unwrap());
                        group
                            .candidate
                            .chapters
                            .as_mut()
                            .unwrap()
                            .append(request.candidate.chapters.as_mut().unwrap());
                    }
                }
            }
            Err(error) => {
                skipped += 1;
                if !issues.contains(&error) && issues.len() < 10 {
                    issues.push(error);
                }
            }
        }
    }
    let mut requests: Vec<_> = requests.into_values().collect();
    for request in &mut requests {
        if let Some(mut parent) = store.get_track(&request.track.id)? {
            if parent.provider == request.track.provider
                && parent.provider_id == request.track.provider_id
            {
                if !parent.provenance.is_object() {
                    parent.provenance = json!({});
                }
                parent.provenance["userSelectedSource"] =
                    request.track.provenance["userSelectedSource"].clone();
                parent
                    .provenance
                    .as_object_mut()
                    .unwrap()
                    .remove("downloadAutomaticFallback");
                parent.playback_range = None;
                request.track = parent;
            }
        }
    }
    Ok((requests, skipped, issues))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterRedownloadReceipt {
    queued_chapters: usize,
    skipped: usize,
    issues: Vec<String>,
}

pub async fn redownload_legacy_chapters(
    store: std::sync::Arc<Store>,
    acquisition: &std::sync::Arc<burrata_providers::acquisition::AcquisitionManager>,
    collection_id: String,
) -> Result<ChapterRedownloadReceipt, String> {
    let planning_store = store.clone();
    let (requests, skipped, issues, settings) = tokio::task::spawn_blocking(move || {
        let (requests, skipped, issues) = plan_downloads(&planning_store, &collection_id)?;
        Ok::<_, String>((requests, skipped, issues, planning_store.settings()?))
    })
    .await
    .map_err(|error| error.to_string())??;
    let mut receipt = ChapterRedownloadReceipt {
        queued_chapters: 0,
        skipped,
        issues,
    };
    for request in requests {
        let count = request.chapter_ids.as_ref().map_or(0, Vec::len);
        match acquisition.download(request, settings.clone()).await {
            Ok(_) => receipt.queued_chapters += count,
            Err(error) => {
                receipt.skipped += count;
                if !receipt.issues.contains(&error) && receipt.issues.len() < 10 {
                    receipt.issues.push(error);
                }
            }
        }
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_chapter() -> Track {
        Track {
            id: "chapter:youtube:G2SCdfq4ZvA:chapter-5".into(),
            provider: "chapter".into(),
            provider_id: "youtube:G2SCdfq4ZvA:chapter-5".into(),
            source_url: "https://www.youtube.com/watch?v=G2SCdfq4ZvA".into(),
            title: "El Diapazón".into(),
            local_availability: "missing".into(),
            provenance: json!({"chapter":{
                "id":"chapter-5", "jobId":"82b3247d-04ff-48b8-86c2-1dd86a0bb3b2",
                "parentTrackId":"youtube:G2SCdfq4ZvA",
                "parentTitle":"Sueño Afro-Cubano",
                "startSeconds":1556, "endSeconds":1835,
            }}),
            ..Track::default()
        }
    }

    #[test]
    fn legacy_chapter_plan_selects_only_the_original_range() {
        let prefix =
            job_prefix("Gia Fu // Sueño Afro-Cubano (vinyl session) — Chapters (82b3247d)")
                .unwrap();
        let request = recovered_download(old_chapter(), prefix).unwrap();
        assert_eq!(request.track.id, "youtube:G2SCdfq4ZvA");
        assert_eq!(
            request.candidate.url,
            "https://www.youtube.com/watch?v=G2SCdfq4ZvA"
        );
        assert_eq!(request.chapter_ids.unwrap(), ["chapter-5"]);
        let chapters = request.candidate.chapters.unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].start_seconds, 1556.0);
        assert_eq!(chapters[0].end_seconds - chapters[0].start_seconds, 279.0);
    }

    #[test]
    fn legacy_chapter_plan_rejects_other_jobs_sources_and_invalid_ranges() {
        assert_eq!(job_prefix("Downloaded chapters: source"), None);
        assert_eq!(job_prefix("User list — Chapters (gi123456)"), None);
        assert!(recovered_download(old_chapter(), "00000000").is_err());
        let mut wrong_video = old_chapter();
        wrong_video.source_url = "https://www.youtube.com/watch?v=aaaaaaaaaaa".into();
        assert!(recovered_download(wrong_video, "82b3247d").is_err());
        let mut invalid = old_chapter();
        invalid.provenance["chapter"]["endSeconds"] = json!(1555);
        assert!(recovered_download(invalid, "82b3247d").is_err());
    }
}
