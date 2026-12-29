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

    async fn read(ahead: bool) -> Self {
        let (metered, saver, network) = host_conditions(ahead).await;
        Self {
            network,
            metered,
            paused: saver || crate::stream_analysis::available_mib().is_some_and(|m| m < 512),
        }
    }
}

pub(super) fn listen(service: Weak<PlaybackService>, mut wake: watch::Receiver<Trigger>) {
    burrata_core::rt::spawn(async move {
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
            while !pending.is_empty() {
                if wake.has_changed().unwrap_or(true) {
                    break;
                }
                // Handle completion before probing the system again so a
                // ready successor can use the result immediately.
                if let Some(id) = &running {
                    let Some(job) = jobs.get(id) else { break };
                    if job.state == "cancelled" {
                        break;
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
                    value = Conditions::read(ahead) => value,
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
                if running.is_none() && !conditions.paused {
                    let online = conditions.online(settings.measure_online_songs)
                        && !restore_work_policy::is_paused(
                            &store,
                            AutomaticWorkKind::BackgroundStreamMediaAnalysis,
                        );
                    if let Some(track) = pending.first().filter(|t| online || t.asset_id.is_some())
                    {
                        // A download can start or finish while earlier songs are measured.
                        let mut track = track.clone();
                        if track.asset_id.is_none() {
                            if store.download_pending_for_track(&track.id).unwrap_or(true) {
                                pending.remove(0);
                                continue;
                            }
                            prefer_saved_copy(&store, &mut track);
                        }
                        let tools = store.settings().ok().map(|s| {
                            (
                                burrata_providers::tools::executable(&s.ffmpeg_path, "ffmpeg"),
                                burrata_providers::tools::executable(&s.ffprobe_path, "ffprobe"),
                            )
                        });
                        if wake.has_changed().unwrap_or(true) {
                            break;
                        }
                        running = jobs
                            .start_batch(
                                store.clone(),
                                acquisition.clone(),
                                vec![track],
                                tools,
                                true,
                            )
                            .ok()
                            .map(|job| job.job_id);
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = jobs.finished.notified() => {}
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

// Probe only the playback host. A desktop without a cost API defaults to
// unmetered. Bound OS calls, including on servers without a system bus.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
async fn system_value(program: &str, args: &[&str]) -> String {
    let mut command = tokio::process::Command::new(program);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    command.args(args).kill_on_drop(true).env("LC_ALL", "C");
    tokio::time::timeout(Duration::from_secs(1), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
async fn host_conditions(ahead: bool) -> (bool, bool, String) {
    let network = if ahead {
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
        String::new()
    };
    let metered = matches!(network.lines().next(), Some("u 1" | "u 3"));
    let saver = system_value("powerprofilesctl", &["get"]).await == "power-saver";
    (metered, saver, network)
}

#[cfg(target_os = "macos")]
async fn host_conditions(ahead: bool) -> (bool, bool, String) {
    let network = if ahead {
        system_value("/usr/sbin/scutil", &["--nwi"]).await
    } else {
        String::new()
    };
    let metered = network.to_lowercase().contains("expensive");
    let saver = system_value("/usr/bin/pmset", &["-g"])
        .await
        .lines()
        .any(|line| line.split_whitespace().eq(["lowpowermode", "1"]));
    (metered, saver, network)
}

#[cfg(windows)]
async fn host_conditions(ahead: bool) -> (bool, bool, String) {
    let network = if ahead {
        system_value("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command",
        "$p = [Windows.Networking.Connectivity.NetworkInformation,Windows.Networking.Connectivity,ContentType=WindowsRuntime]::GetInternetConnectionProfile(); $p.GetConnectionCost().NetworkCostType; $p.NetworkAdapter.NetworkAdapterId"]).await
    } else {
        String::new()
    };
    let cost = network
        .split_whitespace()
        .any(|cost| matches!(cost, "Fixed" | "Variable"));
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
async fn host_conditions(_: bool) -> (bool, bool, String) {
    let (metered, saver, network) = burrata_core::audio_quality::background_conditions();
    (metered, saver, network.to_string())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
async fn host_conditions(_: bool) -> (bool, bool, String) {
    (false, false, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Track {
        Track {
            id: id.into(),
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
        assert_eq!(ids(false), ["file"]);
        settings.measure_online_songs = MeasureOnlineSongs::Wifi;
        crate::loudness_manager::save_settings(&store, &settings).unwrap();
        let saved = crate::loudness_manager::load_settings(&store).unwrap();
        assert_eq!(
            serde_json::to_value(&saved).unwrap()["measureOnlineSongs"],
            "wifi"
        );
        assert_eq!(
            ids(conditions.online(saved.measure_online_songs)),
            ["third", "file"]
        );
        conditions.metered = true;
        assert_eq!(ids(conditions.online(saved.measure_online_songs)), ["file"]);
        assert!(conditions.online(MeasureOnlineSongs::Always));
        conditions.paused = true;
        assert!(!conditions.online(MeasureOnlineSongs::Always));
        let download: burrata_core::models::DownloadJob = serde_json::from_value(json!({
            "id":"queued-copy", "track": song("third"), "candidate": Candidate::default(),
            "state":"queued", "progress":0.0, "createdAt":"", "outputProfile":"source"
        }))
        .unwrap();
        store.save_job(&download).unwrap();
        assert_eq!(ids(true), ["file"]);
        store
            .save_job(&burrata_core::models::DownloadJob {
                state: "cancelled".into(),
                ..download
            })
            .unwrap();
        assert_eq!(ids(true), ["third", "file"]);
        store.remember_guest_songs(["third"]).unwrap();
        assert_eq!(ids(true), ["file"]);
        store.remember_guest_songs(["first"]).unwrap();
        assert!(ids(true).is_empty());
    }
}
