//! One host-side listener. A restored queue is inert until record_started.
//! No audio, provider or database work runs under the playback lock.
use super::*;
use crate::{
    album_loudness::{self, AlbumLoudnessJobs, AlbumMemberRef, MAX_ALBUM_TRACKS},
    loudness::NormalizationMode,
    loudness_manager::{LoudnessSettings, MeasureOnlineSongs},
    restore_work_policy::{self, AutomaticWorkKind},
};
use std::sync::Weak;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Trigger {
    generation: u64,
    revision: u64,
    paused: bool,
    next: Option<usize>,
}

impl Trigger {
    fn from_state(s: &State) -> Self {
        if !s.recorded || s.station.is_some() || !matches!(s.status.as_str(), "playing" | "paused")
        {
            return Self::default();
        }
        Self {
            generation: s.generation,
            revision: s.queue_revision,
            paused: s.status == "paused",
            next: s
                .manual_fade
                .as_ref()
                .map(|fade| fade.index)
                .or_else(|| queue_next(s.queue.len(), s.index, &s.repeat, 1, true)),
        }
    }
}

impl PlaybackService {
    pub fn album_jobs(&self) -> &Arc<AlbumLoudnessJobs> {
        &self.inner.album_jobs
    }

    // Refresh the preload only. Never send the active generation a new level.
    pub(super) fn refresh_queued_album(&self) {
        let Some((generation, track, status, context, decoder)) =
            self.inner.state.lock().ok().and_then(|s| {
                let queued = s.preload.as_ref()?;
                let status = &queued.loudness_status;
                if status.mode != NormalizationMode::Album
                    || s.manual_fade.is_some()
                    || s.crossfade_transition.is_some()
                    || status.album.is_some_and(|a| a.complete)
                    || (status.stream.is_none()
                        && (status.source_resource_key.is_none()
                            || status.status
                                == crate::loudness_manager::LoudnessStatusKind::Applied))
                {
                    return None;
                }
                Some((
                    queued.generation,
                    s.queue.get(queued.index)?.clone(),
                    status.clone(),
                    queued.loudness_album_context.clone(),
                    queued.opus_decoder_capability.clone(),
                ))
            })
        else {
            return;
        };
        let Ok(settings) = self.loudness_settings() else {
            return;
        };
        if settings.mode != NormalizationMode::Album {
            return;
        }
        let plan = if status.stream.is_some() {
            let Some((members, expected)) = self.album_members_for(&track) else {
                return;
            };
            let summary = album_loudness::summarize(&self.inner.store, &members, expected);
            let Some(mut album) =
                album_loudness::album_status(&settings, &summary, status.source_resource_key)
            else {
                return;
            };
            album.stream = status.stream;
            crate::loudness_manager::NativeNormalizationGainPlan::fixed(album)
        } else {
            // Recheck the local file seal, decoder and output route. A preload
            // prepared before analysis may have had no track gain at all.
            let plan = self.native_loudness_plan_for_track_context(
                &settings, &track, None, context, false, decoder,
            );
            if !plan.select(2).album.is_some_and(|a| a.complete) {
                return;
            }
            plan
        };
        let _ = self
            .inner
            .output
            .send(OutputCommand::NormalizationGainPlan {
                queued_only: true,
                generation,
                ramp_ms: 0,
                plan,
            });
    }

    pub(super) fn observe_album_queue(&self, state: &State) {
        let next = Trigger::from_state(state);
        self.inner.album_wake.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }
}

struct Album {
    tracks: Vec<Track>,
    current: String,
    next: Option<String>,
}

fn prefer_saved_copy(store: &Store, track: &mut Track) {
    if track.asset_id.is_none() && track.local_path.is_none() {
        if let Ok(Some(saved)) = store.get_track(&track.id) {
            if saved.local_availability == "available" {
                track.asset_id = saved.asset_id;
                track.local_path = saved.local_path;
            }
        }
    }
}

impl Album {
    fn playing(state: &State, trigger: Trigger, settings: &LoudnessSettings) -> Option<Self> {
        if settings.mode != NormalizationMode::Album
            || trigger.generation == 0
            || trigger != Trigger::from_state(state)
            || (settings.analyze_when_idle && !trigger.paused)
        {
            return None;
        }
        if state
            .entries
            .get(state.index)
            .is_some_and(|entry| state.queue_sources.contains_key(entry))
        {
            return None;
        }
        let track = state.track()?;
        let key = album_loudness::album_key(track)?;
        // Require an album run around the playing entry. Two isolated
        // occurrences in a mixed playlist must not initiate downloads.
        let same = |t: &Track| {
            t.playback_range.is_none()
                && t.provider != "radio"
                && album_loudness::album_key(t).as_ref() == Some(&key)
        };
        let before = state.queue[..state.index]
            .iter()
            .rev()
            .take(MAX_ALBUM_TRACKS)
            .take_while(|t| same(t))
            .count();
        let mut seen = HashSet::new();
        let tracks: Vec<_> = state.queue[state.index - before..]
            .iter()
            .take(MAX_ALBUM_TRACKS + 1)
            .take_while(|t| same(t))
            .filter(|t| seen.insert(t.id.as_str()))
            .cloned()
            .collect();
        album_loudness::validate_tracks(&tracks).ok()?;
        if !seen.contains(track.id.as_str()) {
            return None;
        }
        Some(Self {
            tracks,
            current: track.id.clone(),
            next: trigger
                .next
                .and_then(|i| state.queue.get(i))
                .map(|t| t.id.clone()),
        })
    }

    fn pending(&self, store: &Store, online: bool, attempted: &HashSet<String>) -> Vec<Track> {
        if store.is_guest_song(&self.current).unwrap_or(true) {
            return vec![];
        }
        let mut assets = HashSet::new();
        let mut tracks = Vec::new();
        for row in &self.tracks {
            if attempted.contains(&row.id) || store.is_guest_song(&row.id).unwrap_or(true) {
                continue;
            }
            let mut track = row.clone();
            prefer_saved_copy(store, &mut track);
            if track.asset_id.is_none() {
                if let Some(path) = &track.local_path {
                    track.asset_id = store.get_asset_by_path(path).ok().flatten().map(|a| a.id);
                    if track.asset_id.is_none() {
                        continue;
                    }
                }
            }
            if let Some(asset) = &track.asset_id {
                if !assets.insert(asset.clone()) {
                    continue;
                }
            } else if !online
                || track.provider == "local"
                || track.id == self.current
                || Some(&track.id) == self.next.as_ref()
                || store.download_pending_for_track(&track.id).unwrap_or(true)
            {
                // Playback and the gapless preload feed the passive PCM observer.
                continue;
            }
            tracks.push(track);
        }
        let members: Vec<_> = tracks.iter().map(AlbumMemberRef::from_track).collect();
        tracks
            .into_iter()
            .zip(album_loudness::member_measurements(store, &members))
            .filter_map(|(track, measured)| measured.is_none().then_some(track))
            .collect()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Conditions {
    network: String,
    paused: bool,
    metered: bool,
}

impl Conditions {
    fn online(&self, policy: MeasureOnlineSongs) -> bool {
        !self.paused
            && match policy {
                MeasureOnlineSongs::Played => false,
                MeasureOnlineSongs::Wifi => !self.metered,
                MeasureOnlineSongs::Always => true,
            }
    }

    fn eligible<'a>(
        &self,
        store: &Store,
        policy: MeasureOnlineSongs,
        pending: &'a [Track],
    ) -> Option<&'a Track> {
        pending.first().filter(|track| {
            !self.paused
                && (track.asset_id.is_some()
                    || (self.online(policy)
                        && !restore_work_policy::is_paused(
                            store,
                            AutomaticWorkKind::BackgroundStreamMediaAnalysis,
                        )))
        })
    }

    fn start_pending(
        &self,
        store: &Arc<Store>,
        jobs: &Arc<AlbumLoudnessJobs>,
        acquisition: &Arc<AcquisitionManager>,
        policy: MeasureOnlineSongs,
        pending: &mut Vec<Track>,
        wake: &watch::Receiver<Trigger>,
    ) -> Option<String> {
        let mut track = self.eligible(store, policy, pending)?.clone();
        // A download can start or finish while earlier songs are measured.
        if track.asset_id.is_none() {
            if store.download_pending_for_track(&track.id).unwrap_or(true) {
                pending.remove(0);
                return None;
            }
            prefer_saved_copy(store, &mut track);
        }
        let tools = store.settings().ok().map(|s| {
            (
                burrata_providers::tools::executable(&s.ffmpeg_path, "ffmpeg"),
                burrata_providers::tools::executable(&s.ffprobe_path, "ffprobe"),
            )
        });
        if track.asset_id.is_none() {
            // Imports can commit while the listener is preparing this track.
            let current = crate::loudness_manager::load_settings(store).ok()?;
            if current.mode != NormalizationMode::Album
                || current.measure_online_songs != policy
                || (current.analyze_when_idle && !wake.borrow().paused)
                || restore_work_policy::is_paused(
                    store,
                    AutomaticWorkKind::BackgroundStreamMediaAnalysis,
                )
            {
                return None;
            }
        }
        if wake.has_changed().unwrap_or(true) {
            return None;
        }
        jobs.start_batch(
            store.clone(),
            acquisition.clone(),
            vec![track],
            tools,
            Some(policy),
        )
        .ok()
        .map(|job| job.job_id)
    }

    async fn read(ahead: bool) -> Self {
        let (cost, saver, network) = host_conditions(ahead).await;
        let metered = cost.restrict_wifi();
        Self {
            network,
            metered,
            paused: saver || crate::stream_analysis::available_mib().is_some_and(|m| m < 512),
        }
    }
}

pub(super) fn listen(service: Weak<PlaybackService>, mut wake: watch::Receiver<Trigger>) {
    album_loudness::spawn_album_task(async move {
        let mut attempted = HashSet::new();
        let mut revision = None;
        while wake.changed().await.is_ok() {
            let mut trigger = *wake.borrow_and_update();
            if trigger.generation == 0 {
                continue;
            }
            let Some(player) = service.upgrade() else {
                break;
            };
            let Ok(settings) = player.loudness_settings() else {
                continue;
            };
            let Some(album) = player
                .inner
                .state
                .lock()
                .ok()
                .and_then(|s| Album::playing(&s, trigger, &settings))
            else {
                continue;
            };
            let store = player.inner.store.clone();
            let jobs = player.album_jobs().clone();
            let acquisition = player.inner.acquisition.clone();
            drop(player);
            if revision != Some(trigger.revision) {
                attempted.clear();
                revision = Some(trigger.revision);
            }
            attempted.retain(|id| album.tracks.iter().any(|t| &t.id == id));
            let ahead = settings.measure_online_songs != MeasureOnlineSongs::Played;
            let mut pending = album.pending(&store, ahead, &attempted);
            pending.sort_by_key(|track| track.asset_id.is_none());
            let mut running: Option<String> = None;
            let mut previous = None;
            let mut retry_secs = 2;
            #[cfg(target_os = "android")]
            let mut network = Some(burrata_core::audio_quality::BACKGROUND.subscribe());
            #[cfg(all(test, not(target_os = "android")))]
            let mut network = jobs.network.get().map(|sender| sender.subscribe());
            #[cfg(all(not(test), not(target_os = "android")))]
            let mut network: Option<watch::Receiver<(bool, bool, i64)>> = None;
            while !pending.is_empty() {
                if wake.has_changed().unwrap_or(true) {
                    break;
                }
                // Handle completion before probing the system again so a
                // ready successor can use the result immediately.
                if let Some(id) = &running {
                    let Some(job) = jobs.get(id) else { break };
                    if job.state == "cancelled" {
                        // A dispatch refusal invalidates the network before it
                        // cancels the job. Explicit cancellation stays final.
                        if network
                            .as_ref()
                            .is_some_and(|rx| rx.has_changed().unwrap_or(false))
                        {
                            running = None;
                        } else {
                            break;
                        }
                    }
                    if job.state == "completed" {
                        if let Some(player) = service.upgrade() {
                            player.refresh_queued_album();
                        }
                        attempted.insert(pending.remove(0).id);
                        running = None;
                        continue;
                    }
                }
                let conditions = tokio::select! {
                    value = async {
                        #[cfg(test)]
                        if jobs.record_resolutions.get().is_some() {
                            jobs.probes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let metered = jobs.network.get().is_none_or(|sender| sender.borrow().0);
                            return Conditions { network: "test".into(), metered, paused: false };
                        }
                        Conditions::read(ahead).await
                    } => value,
                    changed = wake.changed() => {
                        if changed.is_ok() { wake.mark_changed(); }
                        break;
                    }
                };
                if wake.has_changed().unwrap_or(true) {
                    break;
                }
                if previous.as_ref() != Some(&conditions) {
                    if let Some(id) = running.take() {
                        jobs.cancel(&id);
                    }
                    previous = Some(conditions.clone());
                }
                if running.is_none() {
                    let count = pending.len();
                    running = conditions.start_pending(
                        &store,
                        &jobs,
                        &acquisition,
                        settings.measure_online_songs,
                        &mut pending,
                        &wake,
                    );
                    if pending.len() != count {
                        continue;
                    }
                }
                // Monitor active work closely. When blocked, limit external
                // system probes while still responding to policy and queue edits.
                retry_secs = if running.is_some() {
                    2
                } else {
                    (retry_secs * 2).min(300)
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                    _ = jobs.finished.notified() => {}
                    _ = async {
                        match &mut network {
                            Some(receiver) => { let _ = receiver.changed().await; }
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        if settings.measure_online_songs == MeasureOnlineSongs::Wifi
                            && pending[0].asset_id.is_none()
                        {
                            if let Some(id) = running.take() {
                                jobs.cancel(&id);
                            }
                        }
                        retry_secs = 2;
                    }
                    changed = wake.changed() => {
                        if changed.is_err() { break; }
                        let next = *wake.borrow_and_update();
                        if !settings.analyze_when_idle && trigger.paused != next.paused
                            && (Trigger { paused: next.paused, ..trigger }) == next
                            && service.upgrade().and_then(|p| p.loudness_settings().ok()).as_ref() == Some(&settings)
                        {
                            trigger = next;
                            continue;
                        }
                        wake.mark_changed();
                        break;
                    }
                }
            }
            if let Some(id) = running {
                jobs.cancel(&id);
            }
        }
    });
}

enum Cost {
    Unsupported,
    Failed,
    Known(bool),
}

impl Cost {
    fn restrict_wifi(self) -> bool {
        !matches!(self, Self::Known(false))
    }
}

#[cfg(any(target_os = "linux", windows, test))]
fn desktop_cost(reading: Result<String, Cost>) -> (Cost, String) {
    let network = match reading {
        Ok(value) => value,
        Err(cost) => return (cost, String::new()),
    };
    let cost = match network.lines().next() {
        Some("u 1" | "u 3" | "Fixed" | "Variable") => Cost::Known(true),
        Some("u 2" | "Unrestricted") => Cost::Known(false),
        Some("u 0" | "u 4" | "Unknown") => Cost::Unsupported,
        _ => Cost::Failed,
    };
    (cost, network)
}

// Bound OS calls, including on servers without a system bus.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
async fn system_value(program: &str, args: &[&str]) -> Result<String, Cost> {
    let mut command = tokio::process::Command::new(program);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    command.args(args).kill_on_drop(true).env("LC_ALL", "C");
    let output = tokio::time::timeout(Duration::from_secs(1), command.output())
        .await
        .ok();
    system_reading(program, output)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn system_reading(
    program: &str,
    output: Option<std::io::Result<std::process::Output>>,
) -> Result<String, Cost> {
    let output = match output {
        Some(Ok(output)) => output,
        Some(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Cost::Unsupported)
        }
        _ => return Err(Cost::Failed),
    };
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        if program == "busctl"
            && (error.contains("No such file or directory")
                || error.contains("was not provided by any .service files"))
        {
            return Err(Cost::Unsupported);
        }
        return Err(Cost::Failed);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(target_os = "linux")]
async fn host_conditions(ahead: bool) -> (Cost, bool, String) {
    let reading = if ahead {
        system_value(
            "busctl",
            &[
                "--system",
                "get-property",
                "org.freedesktop.NetworkManager",
                "/org/freedesktop/NetworkManager",
                "org.freedesktop.NetworkManager",
                "Metered",
                "PrimaryConnection",
            ],
        )
        .await
    } else {
        Err(Cost::Unsupported)
    };
    let (cost, network) = desktop_cost(reading);
    let saver = system_value("powerprofilesctl", &["get"])
        .await
        .is_ok_and(|value| value == "power-saver");
    (cost, saver, network)
}

#[cfg(target_os = "macos")]
async fn host_conditions(ahead: bool) -> (Cost, bool, String) {
    let reading = if ahead {
        system_value("/usr/sbin/scutil", &["--nwi"]).await
    } else {
        Err(Cost::Unsupported)
    };
    let (cost, network) = match reading {
        Ok(network) if !network.is_empty() => (
            // scutil can flag expensive links, but absence of the flag
            // does not confirm an unmetered connection.
            if network.to_lowercase().contains("expensive") {
                Cost::Known(true)
            } else {
                Cost::Unsupported
            },
            network,
        ),
        Ok(_) => (Cost::Failed, String::new()),
        Err(cost) => (cost, String::new()),
    };
    let saver = system_value("/usr/bin/pmset", &["-g"])
        .await
        .unwrap_or_default()
        .lines()
        .any(|line| line.split_whitespace().eq(["lowpowermode", "1"]));
    (cost, saver, network)
}

#[cfg(windows)]
async fn host_conditions(ahead: bool) -> (Cost, bool, String) {
    let reading = if ahead {
        system_value("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command",
        "$p = [Windows.Networking.Connectivity.NetworkInformation,Windows.Networking.Connectivity,ContentType=WindowsRuntime]::GetInternetConnectionProfile(); $p.GetConnectionCost().NetworkCostType; $p.NetworkAdapter.NetworkAdapterId"]).await
    } else {
        Err(Cost::Unsupported)
    };
    let (cost, network) = desktop_cost(reading);
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut [u32; 3]) -> i32;
    }
    let mut status = [0u32; 3];
    // SYSTEM_POWER_STATUS is 12 bytes. The fourth byte is SystemStatusFlag.
    let saver = unsafe { GetSystemPowerStatus(&mut status) } != 0 && status[0] >> 24 != 0;
    (cost, saver, network)
}

#[cfg(target_os = "android")]
async fn host_conditions(_: bool) -> (Cost, bool, String) {
    let (metered, saver, network) = *burrata_core::audio_quality::BACKGROUND.borrow();
    (Cost::Known(metered), saver, network.to_string())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
async fn host_conditions(_: bool) -> (Cost, bool, String) {
    (Cost::Unsupported, false, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Track {
        Track {
            id: format!("jellyfin:{id}"),
            artist: "Test artist".into(),
            album: Some("Test album".into()),
            provider: "jellyfin".into(),
            provider_id: id.into(),
            ..Track::default()
        }
    }

    fn playing() -> State {
        let mut s = State::default();
        s.generation = 1;
        s.recorded = true;
        s.status = "playing".into();
        s.queue = vec![song("first"), song("next"), song("third"), song("third")];
        s
    }

    #[test]
    fn only_real_album_playback_arms_work_and_queue_edits_invalidate_it() {
        let mut s = playing();
        let mut settings = LoudnessSettings::default();
        let original = Trigger::from_state(&s);
        assert!(Album::playing(&s, original, &settings).is_none());
        settings.mode = NormalizationMode::Track;
        assert!(Album::playing(&s, original, &settings).is_none());
        settings.mode = NormalizationMode::Album;
        assert_eq!(
            Album::playing(&s, original, &settings)
                .unwrap()
                .tracks
                .len(),
            3
        );
        settings.analyze_when_idle = true;
        assert!(Album::playing(&s, original, &settings).is_none());
        s.status = "paused".into();
        let paused = Trigger::from_state(&s);
        assert!(Album::playing(&s, paused, &settings).is_some());
        s.recorded = false;
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_none());
        s.recorded = true;
        s.queue_revision += 1;
        assert!(Album::playing(&s, paused, &settings).is_none());
        s.queue[1].album = Some("Another album".into());
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_none());
        s.queue.truncate(1);
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_none());
        s.queue = (0..=MAX_ALBUM_TRACKS)
            .map(|n| song(&n.to_string()))
            .collect();
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_none());
        s.queue.truncate(2);
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_some());
        s.entries = vec!["a".into(), "b".into()];
        s.queue_sources.insert(
            "a".into(),
            QueueSource {
                playlist_id: "playlist".into(),
                occurrence_id: "1".into(),
            },
        );
        assert!(Album::playing(&s, Trigger::from_state(&s), &settings).is_none());
    }

    fn test_acquisition(store: Arc<Store>) -> Arc<AcquisitionManager> {
        let connections = Arc::new(
            burrata_providers::connections::ConnectionManager::with_keyring(
                store.clone(),
                burrata_providers::connections::MemoryCredentialStore::new(),
            ),
        );
        Arc::new(AcquisitionManager::new_for_playback_test(
            store,
            connections,
        ))
    }

    fn import_preferences(
        manager: &crate::backup_manager::BackupManager,
        dir: &Path,
        policy: Option<MeasureOnlineSongs>,
    ) {
        use crate::backup_state::{SettingsArchive, SettingsImportSelection};
        use crate::loudness_manager::SETTINGS_KEY;
        let path = dir.join("settings.json");
        let mut archive = SettingsArchive {
            format: "org.burrata.settings".into(),
            schema_version: 1,
            snapshot_id: uuid::Uuid::new_v4().to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            application: json!({}),
            ..Default::default()
        };
        let mut selection = SettingsImportSelection::default();
        if let Some(policy) = policy {
            archive.preferences.insert(
                SETTINGS_KEY.to_owned(),
                json!({"mode":"album", "measureOnlineSongs":policy}),
            );
            selection.preference_keys.push(SETTINGS_KEY.into());
        } else {
            let key = "burrata.stream-media-analysis-enabled.v1";
            archive.frontend_preferences.insert(key.into(), json!(true));
            selection.frontend_preference_keys.push(key.into());
        }
        std::fs::write(&path, serde_json::to_vec(&archive).unwrap()).unwrap();
        let preview = manager.inspect_settings_path(&path).unwrap();
        manager
            .apply_settings_import(&preview.preview_id, selection)
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn restrictive_import_cancels_active_album_on_metered_connection() {
        use crate::restore_work_policy::{no_enrichment_progress, ResumeAutomaticWork};
        struct TestHost;
        impl crate::host::EngineHost for TestHost {
            fn native_audio_transport(&self) -> Option<Arc<dyn crate::host::NativeAudioTransport>> {
                None
            }
            fn cache_artwork(
                &self,
                _: String,
            ) -> futures_util::future::BoxFuture<'static, Result<String, String>> {
                Box::pin(async { Err("No test artwork".into()) })
            }
        }
        for policy in [
            Some(MeasureOnlineSongs::Played),
            Some(MeasureOnlineSongs::Wifi),
            None,
        ] {
            let data = tempfile::tempdir().unwrap();
            let store = Arc::new(
                crate::storage_open::open_store(&data.path().join("library.sqlite")).unwrap(),
            );
            let history = Arc::new(
                PlaybackHistory::open_with_barrier(
                    &data.path().join("history.sqlite"),
                    store.library_write_barrier(),
                )
                .unwrap(),
            );
            let original = LoudnessSettings {
                mode: NormalizationMode::Album,
                measure_online_songs: MeasureOnlineSongs::Always,
                ..Default::default()
            };
            crate::loudness_manager::save_settings(&store, &original).unwrap();
            let player = PlaybackService::new(
                Arc::new(TestHost),
                crate::RecordingEventSink::new(),
                store.clone(),
                test_acquisition(store.clone()),
                history.clone(),
            )
            .unwrap();
            let manager = crate::backup_manager::BackupManager::with_playback(
                data.path().to_owned(),
                store.clone(),
                history,
                player.clone(),
            );
            let (record, mut calls) = mpsc::unbounded_channel();
            player.album_jobs().record_resolutions.set(record).unwrap();
            if policy.is_none() {
                player
                    .album_jobs()
                    .network
                    .set(watch::channel((true, false, 1)).0)
                    .unwrap();
                player
                    .set_loudness_settings(LoudnessSettings {
                        measure_online_songs: MeasureOnlineSongs::Wifi,
                        ..original.clone()
                    })
                    .unwrap();
            }
            {
                let mut state = player.inner.state.lock().unwrap();
                *state = playing();
                state.status = "paused".into();
                state.queue.push(song("fourth"));
                player.observe_album_queue(&state);
            }
            if policy.is_none() {
                // A metered hour must not launch a system probe every two seconds.
                tokio::time::sleep(Duration::from_secs(3600)).await;
                let probes = player
                    .album_jobs()
                    .probes
                    .load(std::sync::atomic::Ordering::Relaxed);
                // At least one retry must have run on the paused test clock.
                assert!((2..=20).contains(&probes), "{probes} probes");
                assert!(calls.try_recv().is_err());
                // A network callback interrupts the backoff, then cancels
                // the held resolver before the next active polling interval.
                let network = player.album_jobs().network.get().unwrap();
                network.send_replace((false, false, 2));
                let (_, mut held) = tokio::time::timeout(Duration::from_secs(1), calls.recv())
                    .await
                    .unwrap()
                    .unwrap();
                network.send_replace((true, false, 3));
                tokio::time::timeout(Duration::from_secs(1), held.closed())
                    .await
                    .unwrap();
                player.set_loudness_settings(original.clone()).unwrap();
            }
            let (id, mut first) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(id, "jellyfin:third");
            import_preferences(&manager, data.path(), policy);
            if policy.is_none() {
                assert_eq!(player.loudness_settings().unwrap(), original);
            }
            if policy == Some(MeasureOnlineSongs::Wifi) {
                let review = restore_work_policy::state(&store, &no_enrichment_progress).unwrap();
                restore_work_policy::review(
                    &store,
                    ResumeAutomaticWork {
                        revision: review.revision,
                        background_stream_media_analysis: true,
                        ..Default::default()
                    },
                    &no_enrichment_progress,
                )
                .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(1), first.closed())
                .await
                .unwrap();
            // Even a dispatcher that missed the wake must reject its old permission.
            check_album_dispatch(store.clone(), &original, false).await;
            assert!(
                tokio::time::timeout(Duration::from_millis(250), calls.recv())
                    .await
                    .is_err()
            );
        }
    }

    async fn check_album_dispatch(store: Arc<Store>, settings: &LoudnessSettings, approved: bool) {
        let state = playing();
        let trigger = Trigger::from_state(&state);
        let (_sender, wake) = watch::channel(trigger);
        let album = Album::playing(&state, trigger, settings).unwrap();
        let policy = settings.measure_online_songs;
        let mut pending = album.pending(
            &store,
            policy != MeasureOnlineSongs::Played,
            &HashSet::new(),
        );
        let acquisition = test_acquisition(store.clone());
        let jobs = AlbumLoudnessJobs::new();
        let (record, mut calls) = mpsc::unbounded_channel();
        jobs.record_resolutions.set(record).unwrap();
        for metered in [true, false] {
            let conditions = Conditions {
                network: "test".into(),
                paused: false,
                metered,
            };
            let started =
                conditions.start_pending(&store, &jobs, &acquisition, policy, &mut pending, &wake);
            let expected = approved && (!metered || policy == MeasureOnlineSongs::Always);
            assert_eq!(started.is_some(), expected);
            if expected {
                let (id, release) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(id, "jellyfin:third");
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(5), jobs.finished.notified())
                    .await
                    .unwrap();
            }
            assert!(calls.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn importing_only_volume_requires_review_before_album_downloads() {
        use crate::backup_manager::BackupManager;
        use crate::loudness_manager::load_settings;
        use crate::restore_work_policy::{no_enrichment_progress, ResumeAutomaticWork};

        for policy in [
            MeasureOnlineSongs::Always,
            MeasureOnlineSongs::Wifi,
            MeasureOnlineSongs::Played,
        ] {
            let data = tempfile::tempdir().unwrap();
            let db = data.path().join("library.sqlite");
            let store = Arc::new(crate::storage_open::open_store(&db).unwrap());
            // A settings-only review is already open with stream analysis enabled.
            let marker = restore_work_policy::pause_selected_for_settings_import(
                None,
                &[AutomaticWorkKind::BackgroundStreamMediaAnalysis],
            )
            .unwrap()
            .unwrap();
            store
                .set_json_preference(restore_work_policy::PREFERENCE_KEY, &marker)
                .unwrap();
            let initial = restore_work_policy::state(&store, &no_enrichment_progress).unwrap();
            let previous = restore_work_policy::review(
                &store,
                ResumeAutomaticWork {
                    revision: initial.revision,
                    background_stream_media_analysis: true,
                    ..Default::default()
                },
                &no_enrichment_progress,
            )
            .unwrap();
            assert_eq!(
                previous.measure_online_songs,
                Some(MeasureOnlineSongs::Played)
            );
            let history = PlaybackHistory::open_with_barrier(
                &data.path().join("history.sqlite"),
                store.library_write_barrier(),
            )
            .unwrap();
            let manager = BackupManager::new(data.path().to_owned(), store, Arc::new(history));
            import_preferences(&manager, data.path(), Some(policy));
            drop(manager);

            let store = crate::storage_open::open_store(&db).unwrap();
            let settings = load_settings(&store).unwrap();
            assert_eq!(settings.measure_online_songs, policy);
            let ahead = policy != MeasureOnlineSongs::Played;
            let review = restore_work_policy::state(&store, &no_enrichment_progress).unwrap();
            assert_eq!(review.review_required, ahead);
            assert_eq!(review.measure_online_songs, Some(policy));
            assert_eq!(
                restore_work_policy::is_paused(
                    &store,
                    AutomaticWorkKind::BackgroundStreamMediaAnalysis
                ),
                ahead
            );
            let store = Arc::new(store);
            if ahead {
                let stale = ResumeAutomaticWork {
                    revision: previous.revision,
                    background_stream_media_analysis: true,
                    ..Default::default()
                };
                assert!(
                    restore_work_policy::review(&store, stale, &no_enrichment_progress).is_err()
                );
                check_album_dispatch(store.clone(), &settings, false).await;
                restore_work_policy::review(
                    &store,
                    ResumeAutomaticWork {
                        revision: review.revision,
                        ..Default::default()
                    },
                    &no_enrichment_progress,
                )
                .unwrap();
                drop(store);
                let store = Arc::new(crate::storage_open::open_store(&db).unwrap());
                let reopened = restore_work_policy::state(&store, &no_enrichment_progress).unwrap();
                assert!(reopened.snapshot_id.is_none());
                assert!(reopened.reviewed_at.is_some());
                assert_eq!(reopened.measure_online_songs, Some(policy));
                check_album_dispatch(store.clone(), &settings, false).await;
                restore_work_policy::review(
                    &store,
                    ResumeAutomaticWork {
                        revision: reopened.revision,
                        background_stream_media_analysis: true,
                        ..Default::default()
                    },
                    &no_enrichment_progress,
                )
                .unwrap();
                check_album_dispatch(store, &settings, true).await;
            } else {
                check_album_dispatch(store, &settings, false).await;
            }
        }
    }

    #[tokio::test]
    async fn wifi_waits_for_a_reliable_unmetered_reading_after_timeout() {
        let data = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::storage_open::open_store(&data.path().join("library.sqlite")).unwrap());
        let acquisition = test_acquisition(store.clone());
        let jobs = AlbumLoudnessJobs::new();
        let (record, mut calls) = mpsc::unbounded_channel();
        jobs.record_resolutions.set(record).unwrap();
        let (_sender, wake) = watch::channel(Trigger::from_state(&playing()));
        let state = playing();
        let settings = LoudnessSettings {
            mode: NormalizationMode::Album,
            measure_online_songs: MeasureOnlineSongs::Wifi,
            ..Default::default()
        };
        let album = Album::playing(&state, Trigger::from_state(&state), &settings).unwrap();
        crate::loudness_manager::save_settings(&store, &settings).unwrap();
        let mut pending = album.pending(&store, true, &HashSet::new());
        for (program, metered, unmetered) in [
            ("powershell.exe", "Fixed", "Unrestricted"),
            ("busctl", "u 3", "u 2"),
        ] {
            for reading in [
                Err(Cost::Unsupported),
                Ok("Unknown".into()),
                Ok("u 0".into()),
                Ok("u 4".into()),
                system_reading(program, Some(Err(std::io::ErrorKind::NotFound.into()))),
                Ok(metered.to_owned()),
                system_reading(program, None),
            ] {
                let (cost, network) = desktop_cost(reading);
                let conditions = Conditions {
                    network,
                    paused: false,
                    metered: cost.restrict_wifi(),
                };
                assert!(conditions
                    .start_pending(
                        &store,
                        &jobs,
                        &acquisition,
                        settings.measure_online_songs,
                        &mut pending,
                        &wake
                    )
                    .is_none());
                assert!(calls.try_recv().is_err());
            }
            let (cost, network) = desktop_cost(Ok(unmetered.into()));
            let conditions = Conditions {
                network,
                paused: false,
                metered: cost.restrict_wifi(),
            };
            // Wi-Fi disappears after eligibility, before the resolver runs.
            jobs.unmetered_now.get_or_init(|| || false);
            let id = conditions
                .start_pending(
                    &store,
                    &jobs,
                    &acquisition,
                    settings.measure_online_songs,
                    &mut pending,
                    &wake,
                )
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), jobs.finished.notified())
                .await
                .unwrap();
            assert_eq!(jobs.get(&id).unwrap().state, "cancelled");
            assert!(calls.try_recv().is_err());
            for reading in [
                system_reading(program, None),
                Ok(String::new()),
                Err(Cost::Unsupported),
            ] {
                assert!(desktop_cost(reading).0.restrict_wifi());
            }
        }
    }

    #[test]
    fn saved_policy_defaults_to_passive_and_cost_and_saver_gate_the_job() {
        let store = Store::open(
            Path::new(":memory:"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let mut settings: LoudnessSettings =
            serde_json::from_value(json!({"mode":"album"})).unwrap();
        let mut conditions = Conditions {
            network: String::new(),
            paused: false,
            metered: false,
        };
        assert!(!conditions.online(settings.measure_online_songs));
        let mut state = playing();
        let mut local = song("file");
        local.asset_id = Some("registered".into());
        state.queue.push(local);
        let album = Album::playing(&state, Trigger::from_state(&state), &settings).unwrap();
        let ids = |online| {
            album
                .pending(&store, online, &HashSet::new())
                .into_iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(false), ["jellyfin:file"]);
        settings.measure_online_songs = MeasureOnlineSongs::Wifi;
        crate::loudness_manager::save_settings(&store, &settings).unwrap();
        let saved = crate::loudness_manager::load_settings(&store).unwrap();
        assert_eq!(
            serde_json::to_value(&saved).unwrap()["measureOnlineSongs"],
            "wifi"
        );
        assert_eq!(
            ids(conditions.online(saved.measure_online_songs)),
            ["jellyfin:third", "jellyfin:file"]
        );
        conditions.metered = true;
        assert_eq!(
            ids(conditions.online(saved.measure_online_songs)),
            ["jellyfin:file"]
        );
        assert!(conditions.online(MeasureOnlineSongs::Always));
        conditions.paused = true;
        assert!(!conditions.online(MeasureOnlineSongs::Always));
        let download: burrata_core::models::DownloadJob = serde_json::from_value(json!({
            "id":"queued-copy", "track": song("third"), "candidate": Candidate::default(),
            "state":"queued", "progress":0.0, "createdAt":"", "outputProfile":"source"
        }))
        .unwrap();
        store.save_job(&download).unwrap();
        assert_eq!(ids(true), ["jellyfin:file"]);
        store
            .save_job(&burrata_core::models::DownloadJob {
                state: "cancelled".into(),
                ..download
            })
            .unwrap();
        assert_eq!(ids(true), ["jellyfin:third", "jellyfin:file"]);
        store.remember_guest_songs(["jellyfin:third"]).unwrap();
        assert_eq!(ids(true), ["jellyfin:file"]);
        store.remember_guest_songs(["jellyfin:first"]).unwrap();
        assert!(ids(true).is_empty());
    }
}
