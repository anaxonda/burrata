//! Durable, bounded Soulseek requests. No transfer slot is held while searching.
//! Only accepted recording matches may enqueue; uncertain results require review.
use super::*;
use serde::Deserialize;

pub(super) const KEY: &str = "soulseekDownloadWatches.v1";
const LIMIT: usize = 500;
const HOUR: i64 = 3_600;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadWatchRequest {
    pub track: Track,
    pub output_profile: String,
    #[serde(default)]
    pub playlist_context: Option<DownloadPlaylistContext>,
    #[serde(default)]
    pub requires_lossless: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadWatch {
    pub id: String,
    pub request: DownloadWatchRequest,
    pub kind: String,
    pub state: String,
    pub next_check: i64,
    pub last_checked: Option<i64>,
    pub revision: u64,
    pub job_id: Option<String>,
    pub target_asset_id: Option<String>,
    pub expected_hash: Option<String>,
    #[serde(default)]
    failures: u32,
    #[serde(default)]
    subscribers: Vec<String>,
    music_directory: String,
    layout: DownloadLayout,
    matching_level: crate::recording_match::MatchLevel,
}
fn active(item: &DownloadWatch) -> bool {
    !matches!(item.state.as_str(), "completed" | "cancelled")
}
fn next_ready_watch(items: &[DownloadWatch], now: i64, not_before: u64) -> Option<usize> {
    if not_before > now.max(0) as u64 {
        return None;
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.state == "waiting" && item.next_check <= now)
        .min_by_key(|(index, item)| (item.next_check, *index))
        .map(|(index, _)| index)
}
fn next_delay(failures: u32) -> i64 {
    HOUR * (1_i64 << failures.min(3))
}
/// Move a queued watch along with the end of its job: a finished or cancelled job ends the request,
/// a failed or interrupted one sends it back to waiting (with backoff) to search again.
fn settle_queued_watch(item: &mut DownloadWatch, job_state: &str, now: i64) {
    match job_state {
        "completed" => item.state = "completed".into(),
        "cancelled" => item.state = "cancelled".into(),
        "failed" | "interrupted" => {
            item.state = "waiting".into();
            item.job_id = None;
            item.failures = item.failures.saturating_add(1);
            item.next_check = now + next_delay(item.failures);
        }
        _ => {}
    }
}
fn lossy(asset: &LocalAsset) -> bool {
    matches!(
        asset.final_codec.to_ascii_lowercase().as_str(),
        "mp3" | "aac" | "opus" | "vorbis" | "mp4a" | "mp4a.40.2"
    )
}
impl AcquisitionManager {
    pub fn list_download_watches(&self) -> Result<Vec<DownloadWatch>, String> {
        self.inner
            .store
            .get_json_preference(KEY)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Download watch storage is invalid".to_owned())
            .map(Option::unwrap_or_default)
    }
    fn save_download_watches(&self, items: &[DownloadWatch]) -> Result<(), String> {
        let value = serde_json::to_value(items).map_err(|e| e.to_string())?;
        if self.inner.store.get_json_preference(KEY)?.as_ref() == Some(&value) {
            return Ok(());
        }
        self.inner.store.set_json_preference(KEY, &value)?;
        if let Some(events) = &self.inner.events {
            events.emit_json("download-watches-changed", serde_json::Value::Null);
        }
        Ok(())
    }
    pub async fn queue_download_watch(
        &self,
        request: DownloadWatchRequest,
        settings: &Settings,
    ) -> Result<DownloadWatch, String> {
        if !settings.soulseek_wait_for_source {
            return Err("Enable waiting for Soulseek in Downloads settings first".into());
        }
        self.add_download_watch(request, settings, None, "manual", None)
            .await
    }
    pub async fn subscribe_download_watch(
        &self,
        request: DownloadWatchRequest,
        settings: &Settings,
        operation: &str,
    ) -> Result<DownloadWatch, String> {
        if !settings.soulseek_wait_for_source {
            return Err("Enable waiting for Soulseek first".into());
        }
        self.add_download_watch(request, settings, None, &format!("op:{operation}"), None)
            .await
    }
    async fn add_download_watch(
        &self,
        mut request: DownloadWatchRequest,
        settings: &Settings,
        asset: Option<&LocalAsset>,
        subscriber: &str,
        deferred: Option<&mut DownloadJob>,
    ) -> Result<DownloadWatch, String> {
        if request.track.provider == crate::archive78::PROVIDER {
            return Err(crate::archive78::DOWNLOAD_REFUSED.into());
        }
        if request.track.provider == crate::relisten::PROVIDER {
            // A watch looks for other copies.
            return Err(crate::relisten::playback::NOT_A_SOURCE.into());
        }
        let _lease = self.inner.store.try_library_write()?;
        if settings.music_directory.trim().is_empty()
            || !matches!(request.output_profile.as_str(), "source" | "mp3")
        {
            return Err("Configure a download destination and valid output profile first".into());
        }
        if request.track.id.trim().is_empty()
            || request.track.title.trim().is_empty()
            || request.track.artist.trim().is_empty()
            || request.track.playback_range.is_some()
        {
            return Err("Soulseek waiting needs an identified whole recording".into());
        }
        if request.requires_lossless && request.output_profile == "mp3" {
            return Err("Lossless waiting requires source output".into());
        }
        let _gate = self.inner.watch_gate.lock().await;
        let active_guard = if deferred.is_some() {
            Some(
                self.inner
                    .active
                    .lock()
                    .map_err(|_| "Queue lock poisoned")?,
            )
        } else {
            None
        };
        if let (Some(map), Some(job)) = (&active_guard, &deferred) {
            if map.get(&job.id).is_none_or(|stop| *stop.signal.borrow()) {
                return Err("Cancelled".into());
            }
        }
        let admit = |items: &[DownloadWatch], id: &str| -> Result<(), String> {
            let Some(job) = deferred else {
                return self.save_download_watches(items);
            };
            let mut waiting = job.clone();
            waiting.state = "waiting_for_source".into();
            waiting.track.provenance["deferredSoulseekWatchId"] = serde_json::json!(id);
            self.inner.store.defer_download(
                &waiting,
                &serde_json::to_value(items).map_err(|e| e.to_string())?,
            )?;
            *job = waiting;
            self.emit_progress(job);
            if let Some(events) = &self.inner.events {
                events.emit_json("download-watches-changed", serde_json::Value::Null);
            }
            Ok(())
        };
        let mut items = self.list_download_watches()?;
        let kind = if asset.is_some() {
            "upgrade"
        } else {
            "waiting"
        };
        if let Some(existing) = items.iter_mut().find(|item| {
            active(item)
                && item.request.track.id == request.track.id
                && item.kind == kind
                && item.request.output_profile == request.output_profile
                && item.request.playlist_context == request.playlist_context
                && item.request.requires_lossless == request.requires_lossless
                && item.target_asset_id.as_deref() == asset.map(|a| a.id.as_str())
        }) {
            if existing.subscribers.is_empty() {
                existing.subscribers.push("legacy".into())
            }
            if !existing.subscribers.iter().any(|s| s == subscriber) {
                existing.subscribers.push(subscriber.to_owned());
            }
            let existing = existing.clone();
            admit(&items, &existing.id)?;
            return Ok(existing);
        }
        items.retain(active);
        if items.len() >= LIMIT {
            return Err("Soulseek waiting list is full; cancel a request first".into());
        }
        if !request.track.provenance.is_object() {
            request.track.provenance = serde_json::json!({});
        }
        if self.withholds_host_accounts() || crate::storage::is_guest_call() {
            request.track.provenance["guestDownload"] = serde_json::json!(true);
        }
        request.track.provenance["downloadMatchingLevel"] =
            serde_json::to_value(settings.matching_level).map_err(|e| e.to_string())?;
        // A saved source choice cannot authorize an unrelated future peer file.
        for key in [
            "userSelectedSource",
            "audioCandidate",
            "downloadUserSelectedSource",
        ] {
            request
                .track
                .provenance
                .as_object_mut()
                .unwrap()
                .remove(key);
        }
        let item = DownloadWatch {
            subscribers: vec![subscriber.to_owned()],
            id: Uuid::new_v4().to_string(),
            request,
            kind: kind.into(),
            state: "waiting".into(),
            next_check: Utc::now().timestamp() + HOUR,
            last_checked: None,
            revision: 0,
            job_id: None,
            target_asset_id: asset.map(|a| a.id.clone()),
            expected_hash: asset.map(|a| a.hash.clone()),
            failures: 0,
            music_directory: settings.music_directory.clone(),
            layout: settings.download_layout,
            matching_level: settings.matching_level,
        };
        items.push(item.clone());
        admit(&items, &item.id)?;
        self.inner.watch_notify.notify_one();
        Ok(item)
    }
    pub async fn control_download_watch(&self, id: &str, action: &str) -> Result<(), String> {
        self.control_watch(id, action, None).await
    }
    pub async fn unsubscribe_download_watch(
        &self,
        id: &str,
        operation: &str,
    ) -> Result<(), String> {
        self.control_watch(id, "cancel", Some(format!("op:{operation}")))
            .await
    }
    async fn control_watch(
        &self,
        id: &str,
        action: &str,
        owner: Option<String>,
    ) -> Result<(), String> {
        if !matches!(action, "pause" | "cancel" | "check" | "resume") {
            return Err("Unknown download watch action".into());
        }
        let _lease = self.inner.store.try_library_write()?;
        let _gate = self.inner.watch_gate.lock().await;
        let mut items = self.list_download_watches()?;
        let item = items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or("Download watch not found")?;
        if !active(item) {
            return Err("This request has already ended".into());
        }
        if let Some(owner) = owner {
            if !item.subscribers.contains(&owner) {
                return Ok(());
            }
            item.subscribers.retain(|s| s != &owner);
            if !item.subscribers.is_empty() {
                return self.save_download_watches(&items);
            }
        }
        if let Some(job_id) = &item.job_id {
            // Publication owns its final short critical section. Do not claim
            // cancellation after the file has already been committed.
            self.cancel(job_id).await?;
            item.job_id = None;
        }
        item.state = match action {
            "pause" => "paused",
            "cancel" => "cancelled",
            "check" | "resume" => "waiting",
            _ => return Err("Unknown download watch action".into()),
        }
        .into();
        if matches!(action, "check" | "resume") && item.music_directory.is_empty() {
            let settings = self.inner.store.settings()?;
            if settings.music_directory.trim().is_empty() {
                return Err(
                    "Configure this computer's download destination before resuming".into(),
                );
            }
            item.music_directory = settings.music_directory;
        }
        item.revision = item.revision.wrapping_add(1);
        if action == "check" {
            item.next_check = 0;
        } else if action == "resume" {
            item.next_check = Utc::now().timestamp();
        }
        self.save_download_watches(&items)?;
        self.inner.watch_notify.notify_one();
        Ok(())
    }
    /// The request that queued a job, if a request did: `Some(None)` once that request has ended.
    fn request_of(&self, job: &DownloadJob) -> Result<Option<Option<DownloadWatch>>, String> {
        let Some(id) = job.track.provenance["soulseekDownloadWatchId"].as_str() else {
            return Ok(None);
        };
        Ok(Some(
            self.list_download_watches()?
                .into_iter()
                .find(|item| item.id == id && active(item)),
        ))
    }
    /// Whether an interrupted job may go on after a restart. A request can lose its job when the server was not
    /// reachable at an earlier start; what became of the request since then counts. The job of an ended request
    /// ends too.
    pub(crate) fn request_wants_job(&self, job: &DownloadJob) -> Result<bool, String> {
        match self.request_of(job)? {
            None => Ok(true),
            Some(Some(item)) => {
                Ok(item.state != "paused" && item.job_id.as_ref().is_none_or(|id| *id == job.id))
            }
            Some(None) => {
                let mut job = job.clone();
                job.state = "cancelled".into();
                self.inner.store.save_job(&job)?;
                Ok(false)
            }
        }
    }
    /// A job retried by hand after its request ended stands on its own.
    pub(crate) fn detach_from_ended_request(&self, job: &mut DownloadJob) -> Result<(), String> {
        if matches!(self.request_of(job)?, Some(None)) {
            if let Some(provenance) = job.track.provenance.as_object_mut() {
                provenance.remove("soulseekDownloadWatchId");
            }
        }
        Ok(())
    }
    /// A finished job is about to be removed from the Downloads list: settle the watch that queued it first,
    /// so a removed failed job sends its request back to searching instead of leaving it queued forever.
    pub async fn settle_watches_for_removed_job(&self, job: &DownloadJob) -> Result<(), String> {
        let _gate = self.inner.watch_gate.lock().await;
        let mut items = self.list_download_watches()?;
        let now = Utc::now().timestamp();
        let mut changed = false;
        for item in items
            .iter_mut()
            .filter(|item| item.state == "queued" && item.job_id.as_deref() == Some(&job.id))
        {
            settle_queued_watch(item, &job.state, now);
            changed = true;
        }
        if changed {
            self.save_download_watches(&items)?;
            self.inner.watch_notify.notify_one();
        }
        Ok(())
    }
    pub fn start_download_watch_scheduler(&self) {
        if self
            .inner
            .watch_scheduler_started
            .swap(true, Ordering::AcqRel)
        {
            return;
        }
        let manager = self.clone();
        let mut workers = self.inner.workers.lock().unwrap_or_else(|p| p.into_inner());
        if workers.0 {
            return;
        }
        workers.1.push(burrata_core::rt::spawn(async move {
            // Reconcile interrupted searches; jobs remain durable and are never duplicated.
            if let Ok(_gate) = manager.inner.watch_gate.try_lock() {
                if let Ok(mut items) = manager.list_download_watches() {
                    for item in &mut items {
                        if item.state == "checking" {
                            item.state = "waiting".into();
                        }
                    }
                    let _ = manager.save_download_watches(&items);
                }
            }
            while !manager.inner.shutting_down.load(Ordering::SeqCst) {
                let sleep = manager
                    .check_next_download_watch()
                    .await
                    .unwrap_or(HOUR as u64);
                tokio::select! { _ = manager.inner.watch_notify.notified()=>{}, _ = tokio::time::sleep(Duration::from_secs(sleep.max(60)))=>{} }
            }
        }));
    }
    async fn stop_requested(&self) {
        let mut stop = self.inner.stop_watches.subscribe();
        let _ = stop.wait_for(|stopped| *stopped).await;
    }
    async fn check_next_download_watch(&self) -> Result<u64, String> {
        let now = Utc::now().timestamp();
        let item = {
            let _gate = self.inner.watch_gate.lock().await;
            let mut items = self.list_download_watches()?;
            // With no runnable request or transfer to reconcile, avoid reading
            // download history at startup or on an idle hourly wake.
            if !items
                .iter()
                .any(|item| matches!(item.state.as_str(), "waiting" | "queued"))
            {
                return Ok(HOUR as u64);
            }
            let jobs = self.inner.store.list_jobs()?;
            for item in items.iter_mut().filter(|item| item.state == "queued") {
                if let Some(job) = jobs
                    .iter()
                    .find(|job| Some(&job.id) == item.job_id.as_ref())
                {
                    settle_queued_watch(item, &job.state, now);
                }
            }
            // Crash recovery between enqueue and saving job_id: the watch stamp
            // on the durable job is the idempotency key.
            for item in items.iter_mut().filter(|item| item.state == "waiting") {
                if let Some(job) = jobs.iter().rev().find(|job| {
                    job.track.provenance["soulseekDownloadWatchId"].as_str() == Some(&item.id)
                        && !matches!(job.state.as_str(), "failed" | "cancelled" | "interrupted")
                }) {
                    item.job_id = Some(job.id.clone());
                    item.state = if job.state == "completed" {
                        "completed"
                    } else {
                        "queued"
                    }
                    .into();
                }
            }
            let selected = next_ready_watch(
                &items,
                now,
                self.inner.watch_search_not_before.load(Ordering::Acquire),
            );
            let item = selected.map(|index| {
                items[index].state = "checking".into();
                items[index].clone()
            });
            self.save_download_watches(&items)?;
            if item.is_none() {
                return Ok(items
                    .iter()
                    .filter(|i| i.state == "waiting")
                    .map(|i| (i.next_check - now).max(60) as u64)
                    .min()
                    .unwrap_or(HOUR as u64)
                    .min(HOUR as u64));
            }
            item.unwrap()
        };
        self.inner
            .watch_search_not_before
            .store(now.max(0) as u64 + 60, Ordering::Release);
        let result = tokio::select! {
            result = self.search_download_watch(&item) => result,
            // A search can take minutes: stopping does not wait for it. The request stays "checking"
            // and goes back to waiting at the next start.
            _ = self.stop_requested() => return Ok(HOUR as u64),
        };
        let _gate = self.inner.watch_gate.lock().await;
        let mut items = self.list_download_watches()?;
        let Some(current) = items
            .iter_mut()
            .find(|i| i.id == item.id && i.revision == item.revision && i.state == "checking")
        else {
            return Ok(60);
        };
        current.last_checked = Some(now);
        match result {
            Ok(Some(candidate)) => {
                let mut settings = self.inner.store.settings()?;
                settings.music_directory = item.music_directory.clone();
                settings.download_layout = item.layout;
                settings.matching_level = item.matching_level;
                settings.download_fallback_enabled = false; // This request holds at Soulseek.
                let mut track = item.request.track.clone();
                track.provenance["soulseekDownloadWatchId"] = serde_json::json!(item.id);
                track.provenance["soulseekDownloadWatchKind"] = serde_json::json!(item.kind);
                track.provenance["downloadFallbackRequiresLossless"] =
                    serde_json::json!(item.request.requires_lossless);
                let disposition = match (&item.target_asset_id, &item.expected_hash) {
                    (Some(id), Some(hash)) => ReplacementDisposition::Replace {
                        target_asset_id: id.clone(),
                        expected_hash: hash.clone(),
                    },
                    _ => ReplacementDisposition::Keep,
                };
                let format_id = if item.request.requires_lossless {
                    candidate
                        .formats
                        .iter()
                        .find(|f| f.lossless)
                        .map(|f| f.id.clone())
                } else {
                    None
                };
                let request = DownloadRequest {
                    track,
                    candidate,
                    format_id,
                    output_profile: item.request.output_profile.clone(),
                    disposition,
                    chapter_ids: None,
                    playlist_context: item.request.playlist_context.clone(),
                };
                match self.enqueue(request, settings).await {
                    Ok(job) => {
                        current.job_id = Some(job.id);
                        current.state = "queued".into();
                    }
                    Err(_) => {
                        current.state = "review".into();
                    }
                }
            }
            Ok(None) => {
                current.state = "waiting".into();
                current.next_check = now + HOUR;
                current.failures = 0;
            }
            Err(reason) => {
                current.state = if reason == "review" {
                    "review"
                } else {
                    "waiting"
                }
                .into();
                current.failures = current.failures.saturating_add(1);
                current.next_check = now + next_delay(current.failures);
            }
        }
        self.save_download_watches(&items)?;
        Ok(60)
    }
    async fn search_download_watch(
        &self,
        item: &DownloadWatch,
    ) -> Result<Option<Candidate>, String> {
        let _lease = self.inner.store.try_library_write()?;
        if self.inner.connections.slskd()?.is_none() {
            return Ok(None);
        }
        if let Some(id) = &item.target_asset_id {
            let asset = self.inner.store.get_asset_by_id(id)?.ok_or("review")?;
            if Some(&asset.hash) != item.expected_hash.as_ref() || !lossy(&asset) {
                return Err("review".into());
            }
            if let Some(playback) = self.inner.host.playback_ownership() {
                if playback.recording_in_use(&asset.recording_id)? {
                    return Ok(None);
                }
            }
        }
        let candidates = self
            .find_slskd_candidates_for_track(&item.request.track)
            .await?;
        let mut review = false;
        for candidate in &candidates {
            if candidate.provider != "slskd"
                || soulseek_ai::refused(&self.inner.store, &item.request.track, candidate)
                || candidate.permission == "restricted"
                || (item.request.requires_lossless && !candidate.formats.iter().any(|f| f.lossless))
            {
                continue;
            }
            let assessment = crate::recording_match_context::assess(
                &self.inner.store,
                &item.request.track,
                candidate,
                item.matching_level,
                crate::recording_match::MatchStage::Resolved,
            );
            if assessment.action == crate::recording_match::MatchAction::Accept {
                return Ok(Some(candidate.clone()));
            }
            if assessment.action != crate::recording_match::MatchAction::Reject {
                review = true;
            }
        }
        if item.target_asset_id.is_none() {
            let mut settings = self.inner.store.settings()?;
            settings.matching_level = item.matching_level;
            let (_keep, cancel) = watch::channel(false);
            if let Some(row) = soulseek_ai::automatic(
                self,
                &item.request.track,
                candidates,
                &settings,
                item.request.requires_lossless,
                &[],
                cancel,
            )
            .await
            {
                return Ok(Some(row));
            }
        }
        if review {
            Err("review".into())
        } else {
            Ok(None)
        }
    }
    pub(super) fn commit_download_result(
        &self,
        job: &DownloadJob,
        asset: &LocalAsset,
    ) -> Result<LocalAsset, String> {
        if job.track.provenance["soulseekDownloadWatchKind"].as_str() == Some("upgrade") {
            if let Some(playback) = self.inner.host.playback_ownership() {
                return playback.commit_background_upgrade(asset, job);
            }
        }
        self.inner.store.finish_download(job, asset)
    }
    pub(super) async fn wait_for_upgrade_playback(
        &self,
        job: &mut DownloadJob,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), String> {
        if job.track.provenance["soulseekDownloadWatchKind"].as_str() != Some("upgrade") {
            return Ok(());
        }
        let recording = self.inner.store.recording_id(&job.track.id)?;
        if let Some(playback) = self.inner.host.playback_ownership() {
            let mut updates = playback.subscribe();
            while playback.recording_in_use(&recording)? {
                job.state = "waiting_for_playback".into();
                self.update(job)?;
                tokio::select! {_ = crate::playback_util::wait_for_cancellation(cancel.clone())=>return Err("Cancelled".into()), result=updates.changed()=>{result.map_err(|_|"Playback ownership is unavailable")?;}}
            }
        }
        Ok(())
    }
    pub(super) async fn defer_soulseek_job(
        &self,
        job: &mut DownloadJob,
        settings: &Settings,
        lossless: bool,
    ) -> Result<(), String> {
        if job.chapter_ids.as_ref().is_some_and(|ids| !ids.is_empty())
            || job.disposition != ReplacementDisposition::Keep
        {
            return Err("This download needs an explicit source selection".into());
        }
        let request = DownloadWatchRequest {
            track: job.track.clone(),
            output_profile: job.output_profile.clone(),
            playlist_context: job.playlist_context.clone(),
            requires_lossless: lossless && !settings.download_fallback_allow_lossy,
        };
        let mut snapshot = settings.clone();
        snapshot.download_layout = job.download_layout;
        snapshot.matching_level = download_matching_level(&job.track);
        self.add_download_watch(
            request,
            &snapshot,
            None,
            &format!("job:{}", job.id),
            Some(job),
        )
        .await?;
        Ok(())
    }
    pub(super) async fn remember_lossless_upgrade(
        &self,
        job: &DownloadJob,
        asset: &LocalAsset,
        settings: &Settings,
    ) {
        if settings.soulseek_lossless_upgrades
            && job.output_profile == "source"
            && job.chapter_ids.as_ref().is_none_or(Vec::is_empty)
            && job.track.provenance["soulseekDownloadWatchId"].is_null()
            && lossy(asset)
        {
            let request = DownloadWatchRequest {
                track: job.track.clone(),
                output_profile: "source".into(),
                playlist_context: job.playlist_context.clone(),
                requires_lossless: true,
            };
            if let Err(error) = self
                .add_download_watch(request, settings, Some(asset), "upgrade", None)
                .await
            {
                eprintln!("Could not schedule lossless upgrade: {error}");
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overdue_requests_get_a_turn_before_early_entries_recheck() {
        let start = 1_800_000_000i64;
        let mut items = (0..100)
            .map(|index| DownloadWatch {
                subscribers: vec![],
                id: index.to_string(),
                request: DownloadWatchRequest {
                    track: Track::default(),
                    output_profile: "source".into(),
                    playlist_context: None,
                    requires_lossless: false,
                },
                kind: "waiting".into(),
                state: "waiting".into(),
                next_check: start,
                last_checked: None,
                revision: 0,
                job_id: None,
                target_asset_id: None,
                expected_hash: None,
                failures: 0,
                music_directory: String::new(),
                layout: DownloadLayout::ArtistAlbum,
                matching_level: crate::recording_match::MatchLevel::Balanced,
            })
            .collect::<Vec<_>>();
        for index in 0..items.len() {
            // 100 slow checks exceed the hourly recheck period. Insertion-order
            // selection would revisit early rows and starve the back of the list.
            let now = start + index as i64 * 78;
            let selected = next_ready_watch(&items, now, 0).unwrap();
            assert_eq!(selected, index);
            items[selected].last_checked = Some(now);
            items[selected].next_check = now + HOUR;
        }
        assert!(items.iter().all(|item| item.last_checked.is_some()));
        let now = start + 100 * 78;
        items[99].next_check = 0;
        assert_eq!(next_ready_watch(&items, now, 0), Some(99));
        assert_eq!(next_ready_watch(&items, now, now as u64 + 1), None);
        items[99].state = "paused".into();
        assert_ne!(next_ready_watch(&items, now, 0), Some(99));
    }
    #[test]
    fn retries_are_bounded_and_back_off() {
        assert_eq!(next_delay(0), HOUR);
        assert_eq!(next_delay(100), HOUR * 8);
    }
    #[test]
    fn old_settings_do_not_opt_into_background_downloads() {
        let settings = Settings::default();
        assert!(!settings.soulseek_wait_for_source);
        assert!(!settings.soulseek_lossless_upgrades);
    }
    #[tokio::test]
    async fn cancellation_while_waiting_for_watch_gate_cannot_create_watch() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("watch.sqlite")).unwrap());
        let manager = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(ConnectionManager::new(store.clone())),
        );
        let settings = Settings {
            music_directory: dir.path().display().to_string(),
            soulseek_wait_for_source: true,
            ..Default::default()
        };
        let mut job:DownloadJob=serde_json::from_value(serde_json::json!({"id":"waiting","state":"downloading","progress":0.0,"createdAt":"","outputProfile":"source","track":Track{id:"fixture:track".into(),provider:"fixture".into(),provider_id:"track".into(),title:"Song".into(),artist:"Artist".into(),..Track::default()},"candidate":Candidate::default()})).unwrap();
        let mut absent = job.clone();
        absent.state = "waiting_for_source".into();
        assert!(store
            .defer_download(&absent, &serde_json::json!([{"id":"orphan"}]))
            .is_err());
        assert!(store.get_json_preference(KEY).unwrap().is_none());
        store.save_job(&job).unwrap();
        let (tx, _rx) = idle_cancel();
        manager.inner.active.lock().unwrap().insert(
            job.id.clone(),
            JobStop {
                signal: tx,
                host: Default::default(),
            },
        );
        let gate = manager.inner.watch_gate.lock().await;
        let deferred = manager.defer_soulseek_job(&mut job, &settings, false);
        tokio::pin!(deferred);
        tokio::select! {biased; _=&mut deferred=>panic!("passed held gate"),_=tokio::task::yield_now()=>{}}
        manager.cancel("waiting").await.unwrap();
        drop(gate);
        assert_eq!(deferred.await.unwrap_err(), "Cancelled");
        assert!(manager.list_download_watches().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_request_keeps_its_interrupted_job_until_the_job_is_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("watch.sqlite")).unwrap());
        let manager = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(ConnectionManager::new(store.clone())),
        );
        let settings = Settings {
            music_directory: dir.path().display().to_string(),
            soulseek_wait_for_source: true,
            ..Default::default()
        };
        let track = Track {
            id: "fixture:track".into(),
            provider: "fixture".into(),
            provider_id: "track".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        let mut job: DownloadJob = serde_json::from_value(serde_json::json!({
            "id":"resumable","state":"interrupted","progress":0.0,"createdAt":"",
            "outputProfile":"source","track":track,"candidate":Candidate::default()
        }))
        .unwrap();
        store.save_job(&job).unwrap();
        let request = DownloadWatchRequest {
            track,
            output_profile: "source".into(),
            requires_lossless: false,
            playlist_context: None,
        };
        let id = manager
            .queue_download_watch(request, &settings)
            .await
            .unwrap()
            .id;
        let mut items = manager.list_download_watches().unwrap();
        items[0].state = "queued".into();
        items[0].job_id = Some(job.id.clone());
        manager.save_download_watches(&items).unwrap();

        // Resuming waits for this lock: until it is through, nothing settles the request.
        let mut active = manager.inner.active.lock().unwrap();
        let resuming = tokio::spawn({
            let (manager, settings) = (manager.clone(), settings.clone());
            async move { manager.resume_soulseek_and_watches(settings).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let item = manager.list_download_watches().unwrap().remove(0);
        assert_eq!(
            (item.state.as_str(), item.job_id.as_deref()),
            ("queued", Some("resumable"))
        );
        // The job runs again, as a resumed one does.
        job.state = "queued".into();
        store.save_job(&job).unwrap();
        let (tx, stopped) = idle_cancel();
        active.insert(
            job.id.clone(),
            JobStop {
                signal: tx,
                host: Default::default(),
            },
        );
        drop(active);
        resuming.await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(manager
            .inner
            .watch_scheduler_started
            .load(Ordering::Acquire));
        // Cancelling the request reaches the transfer.
        manager.control_download_watch(&id, "cancel").await.unwrap();
        assert!(*stopped.borrow());
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_cancelled_request_does_not_come_back_when_its_old_job_is_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watch.sqlite");
        let settings = Settings {
            music_directory: dir.path().display().to_string(),
            soulseek_wait_for_source: true,
            ..Default::default()
        };
        let open = || {
            let store = Arc::new(crate::test_support::open_store(&path).unwrap());
            let connections = Arc::new(ConnectionManager::new(store.clone()));
            let mut enabled = connections.settings().unwrap();
            enabled.slskd.enabled = true;
            // Nothing listens there: the server cannot be reached.
            enabled.slskd.base_url = "http://127.0.0.1:9".into();
            connections
                .update(crate::connections::ConnectionUpdate {
                    settings: enabled,
                    slskd_api_key: Some("fixture-key".into()),
                    session_only: true,
                    ..Default::default()
                })
                .unwrap();
            let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections);
            (store, manager)
        };
        let (store, manager) = open();
        let mut ids = Vec::new();
        for name in ["cancelled", "waiting"] {
            let mut track = Track {
                id: format!("fixture:{name}"),
                provider: "fixture".into(),
                provider_id: name.into(),
                title: name.into(),
                artist: "Artist".into(),
                ..Track::default()
            };
            let request = DownloadWatchRequest {
                track: track.clone(),
                output_profile: "source".into(),
                requires_lossless: false,
                playlist_context: None,
            };
            let id = manager
                .queue_download_watch(request, &settings)
                .await
                .unwrap()
                .id;
            track.provenance = serde_json::json!({"soulseekDownloadWatchId":id});
            let mut candidate = serde_json::to_value(Candidate::default()).unwrap();
            candidate["provider"] = "slskd".into();
            candidate["source"] = serde_json::json!({
                "kind":"soulseek","username":"peer","filename":"song.flac","sizeBytes":1,"size_bytes":1});
            let job: DownloadJob = serde_json::from_value(serde_json::json!({
                "id":name,"state":"interrupted","progress":0.0,"createdAt":"",
                "outputProfile":"source","track":track,"candidate":candidate
            }))
            .unwrap();
            assert!(crate::acquisition::resumable_soulseek_job(&job));
            store.save_job(&job).unwrap();
            ids.push(id);
        }
        // The first restart could not reach the server; the requests went back to waiting without their jobs.
        manager
            .control_download_watch(&ids[0], "cancel")
            .await
            .unwrap();
        manager.shutdown().await;
        drop((manager, store));

        let (store, manager) = open();
        manager
            .resume_interrupted_soulseek(settings.clone())
            .await
            .unwrap();
        // The job of the cancelled request ends with it; the other one is tried and stays for the next start.
        assert_eq!(store.get_job("cancelled").unwrap().state, "cancelled");
        assert_eq!(store.get_job("waiting").unwrap().state, "interrupted");
        // Retried by hand, the job no longer belongs to the request that ended.
        for (name, detached) in [("cancelled", true), ("waiting", false)] {
            let mut job = store.get_job(name).unwrap();
            manager.detach_from_ended_request(&mut job).unwrap();
            assert_eq!(
                job.track.provenance["soulseekDownloadWatchId"].is_null(),
                detached
            );
        }
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn requests_persist_policy_and_cancel_without_a_transfer_slot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watches.sqlite");
        let store = Arc::new(crate::test_support::open_store(&path).unwrap());
        let manager = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(ConnectionManager::new(store.clone())),
        );
        let settings = Settings {
            soulseek_wait_for_source: true,
            music_directory: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let request = DownloadWatchRequest {
            track: Track {
                id: "catalog:recording".into(),
                artist: "Artist".into(),
                title: "Recording".into(),
                ..Track::default()
            },
            output_profile: "source".into(),
            requires_lossless: true,
            playlist_context: None,
        };
        let item = manager
            .queue_download_watch(request.clone(), &settings)
            .await
            .unwrap();
        let other = manager
            .subscribe_download_watch(request.clone(), &settings, "other")
            .await
            .unwrap();
        assert_eq!(other.id, item.id);
        manager
            .unsubscribe_download_watch(&other.id, "other")
            .await
            .unwrap();
        assert_eq!(manager.list_download_watches().unwrap()[0].state, "waiting");
        assert_eq!(manager.inner.slots.available_permits(), 2);
        assert_eq!(
            manager
                .queue_download_watch(request, &settings)
                .await
                .unwrap()
                .id,
            item.id
        );
        assert_eq!(manager.list_download_watches().unwrap().len(), 1);
        let restored = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(ConnectionManager::new(store.clone())),
        );
        let saved = restored.list_download_watches().unwrap().pop().unwrap();
        assert!(saved.request.requires_lossless);
        assert_eq!(saved.music_directory, settings.music_directory);
        assert_eq!(saved.matching_level, settings.matching_level);
        restored
            .control_download_watch(&item.id, "cancel")
            .await
            .unwrap();
        assert_eq!(
            restored.list_download_watches().unwrap()[0].state,
            "cancelled"
        );
        assert!(restored.inner.active.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn opt_in_and_whole_recording_validation_do_not_create_phantom_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("invalid.sqlite")).unwrap());
        let manager = AcquisitionManager::new_for_playback_test(
            store.clone(),
            Arc::new(ConnectionManager::new(store.clone())),
        );
        let request = DownloadWatchRequest {
            track: Track::default(),
            output_profile: "source".into(),
            requires_lossless: false,
            playlist_context: None,
        };
        assert!(manager
            .queue_download_watch(request.clone(), &Settings::default())
            .await
            .is_err());
        let settings = Settings {
            soulseek_wait_for_source: true,
            music_directory: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        assert!(manager
            .queue_download_watch(request, &settings)
            .await
            .is_err());
        assert!(store.list_jobs().unwrap().is_empty());
        assert!(manager.list_download_watches().unwrap().is_empty());
    }
}
