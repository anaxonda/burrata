//! Bounded synthetic qualification evidence. The native callback only increments a counter.
use serde_json::{json, Value};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

const MAX_EVENTS: u32 = 256;
const MAX_LINE: usize = 2048;
static TRACE: OnceLock<Mutex<(File, u32)>> = OnceLock::new();
static COUNTING: AtomicBool = AtomicBool::new(false);
static ACTIVE_RESTORE: AtomicBool = AtomicBool::new(false);
static SAMPLES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn start(profile: &Path, count_samples: bool) -> io::Result<()> {
    match std::env::var("BURRATA_RECOVERY_QUALIFY_COLLECTOR").as_deref() {
        Ok("1") => (),
        Err(std::env::VarError::NotPresent) => return Ok(()),
        _ => return Err(io::Error::other("invalid Recovery collector control")),
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(profile.join(format!(".recovery-proof-{}.jsonl", std::process::id())))?;
    TRACE
        .set(Mutex::new((file, 0)))
        .map_err(|_| io::Error::other("Recovery trace already started"))?;
    COUNTING.store(count_samples, Ordering::Release);
    Ok(())
}

pub(crate) fn source_sample() {
    if COUNTING.load(Ordering::Relaxed) {
        SAMPLES.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn record(event: &'static str, facts: Value) {
    let Some(trace) = TRACE.get() else {
        return;
    };
    let Ok(mut trace) = trace.lock() else {
        return;
    };
    if trace.1 >= MAX_EVENTS {
        return;
    }
    let Ok(ns) = crate::recovery_witness_linux::monotonic_ns() else {
        return;
    };
    let mut line = json!({
        "event": event,
        "pid": std::process::id(),
        "sequence": trace.1,
        "ns": ns,
        "samples": SAMPLES.load(Ordering::Acquire),
        "facts": facts,
    })
    .to_string();
    line.push('\n');
    trace.1 += 1;
    if line.len() <= MAX_LINE {
        let _ = trace.0.write_all(line.as_bytes());
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum RestoreWorkStage {
    Grant,
    Drain,
    HistoryFreeze,
    FinalPairCommit,
    DraftPublication,
    HelperShutdown,
    PreparedMarker,
    WorkReport,
}

pub(crate) struct RestoreWorkProgress(std::sync::atomic::AtomicU8);

impl RestoreWorkProgress {
    pub(crate) fn new() -> Self {
        Self(std::sync::atomic::AtomicU8::new(
            RestoreWorkStage::Grant as u8,
        ))
    }

    pub(crate) fn enter(&self, stage: RestoreWorkStage) {
        self.0.store(stage as u8, Ordering::Relaxed);
    }

    pub(crate) fn label(&self) -> &'static str {
        match self.0.load(Ordering::Relaxed) {
            stage if stage == RestoreWorkStage::Grant as u8 => "grant",
            stage if stage == RestoreWorkStage::Drain as u8 => "drain",
            stage if stage == RestoreWorkStage::HistoryFreeze as u8 => "history_freeze",
            stage if stage == RestoreWorkStage::FinalPairCommit as u8 => "final_pair_commit",
            stage if stage == RestoreWorkStage::DraftPublication as u8 => "draft_publication",
            stage if stage == RestoreWorkStage::HelperShutdown as u8 => "helper_shutdown",
            stage if stage == RestoreWorkStage::PreparedMarker as u8 => "prepared_marker",
            _ => "work_report",
        }
    }
}

pub(crate) fn staged_intent(profile: &Path, intent: crate::StagedRecoveryRestart) {
    use crate::StagedRecoveryRestart::{Reset, Restore};
    use std::io::Read;
    if TRACE.get().is_none() {
        return;
    }
    let journal = match intent {
        Restore => ".burrata-pending-restore.json",
        Reset => ".burrata-factory-reset.json",
    };
    let phase = File::open(profile.join(journal))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, Value>(file.take(8192)).ok())
        .and_then(|value| match intent {
            Restore => value["phase"].as_str().map(str::to_owned),
            Reset => value["phase"]["state"].as_str().map(str::to_owned),
        });
    record("staged_intent", json!({"intent":intent, "phase":phase}));
}

/// Called by qualified publication after the draft and directory are synced.
/// Qualified drafts never appear at the legacy pending Restore path.
pub(crate) fn qualified_restore_prepared() {
    record(
        "staged_intent",
        json!({
            "intent": crate::StagedRecoveryRestart::Restore,
            "phase": "prepared",
        }),
    );
}

pub(crate) fn frontend_ready(mode: crate::recovery_mode::RecoveryMode) {
    static RECORDED: AtomicBool = AtomicBool::new(false);
    if !RECORDED.swap(true, Ordering::AcqRel) {
        record(
            "interactive",
            json!({"safe": mode == crate::recovery_mode::RecoveryMode::Safe}),
        );
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Queue { track: String },
    SelectSecond,
    Stop,
    Pause,
    Resume,
    RestoreProgress { sample: RestoreProgressSample },
    Seek { entry: String, revision: u64 },
    CreateBackup,
    BackupStatus { job: String },
    Restore,
    Reset,
    Play { entry: String },
    Sample,
    Quit,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum RestoreProgressSample {
    Initial,
    BeforeRestore,
}

pub(crate) fn active_restore_evidence_enabled() -> bool {
    TRACE.get().is_some() && ACTIVE_RESTORE.load(Ordering::Acquire)
}

pub(crate) fn restore_job_accepted(playback: &crate::playback::PlaybackService, job: &str) {
    if active_restore_evidence_enabled() {
        let snapshot = playback.snapshot();
        record(
            "restore_job_accepted",
            json!({
                "job": job,
                "entry": snapshot["entryId"],
                "revision": snapshot["queueRevision"],
                "generation": snapshot["generation"],
                "status": snapshot["status"],
                "engine": snapshot["engine"],
                "position": snapshot["position"],
            }),
        );
    }
}

pub(crate) fn restore_pair_evidence(
    event: &'static str,
    job: &str,
    queue: &Value,
    session: &Value,
    seal: Option<(bool, u64)>,
) {
    use sha2::{Digest, Sha256};
    if !active_restore_evidence_enabled() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&(queue, session)) else {
        return;
    };
    let mut facts = json!({
        "job": job,
        "entry": session["currentEntryId"],
        "revision": session["queueRevision"],
        "position": session["position"],
        "entries": queue["entryIds"],
        "volume": session["volume"],
        "repeat": session["repeat"],
        "shuffle": session["shuffle"],
        "pair": format!("{:x}", Sha256::digest(bytes)),
    });
    if let Some((was_playing, generation)) = seal {
        facts["wasPlaying"] = json!(was_playing);
        facts["generation"] = json!(generation);
    }
    record(event, facts);
}

async fn durable(app: &tauri::AppHandle, mut command: Value) -> Result<Value, String> {
    use tauri::Manager;
    command["awaitDurableCheckpoint"] = json!(true);
    command["durableToken"] = json!(crate::offer_durable_checkpoint_token(app.state())
        .await
        .map_err(|_| "checkpoint_token_offer_failed")?);
    command["durableRequestNonce"] = json!(uuid::Uuid::new_v4().simple().to_string());
    // Initial submission plus at most three same-envelope readbacks.
    for submission in 0..4 {
        let result = crate::submit_durable_checkpoint(app.state(), command.clone()).await?;
        match result["durableCheckpoint"]["status"].as_str() {
            Some("committed") => return Ok(result),
            Some("superseded") => return Err("checkpoint_superseded".into()),
            Some("pending" | "retrying") if submission < 3 => continue,
            Some("pending") => return Err("checkpoint_pending".into()),
            Some("retrying") => return Err("checkpoint_retrying".into()),
            _ => return Err("checkpoint_status_missing".into()),
        }
    }
    unreachable!("bounded durable checkpoint loop returns on its final receipt")
}

fn seek_command(entry: String, revision: u64) -> Value {
    json!({
        "action": "seek",
        "position": 4.0,
        "expectedEntryId": entry,
        "expectedQueueRevision": revision,
    })
}

fn seek_failure(error: &str) -> &'static str {
    match error {
        "Durable seek requires an expected queue entry ID"
        | "Durable seek requires an expected queue revision" => "seek_owner_missing",
        "Durable seek requires a restored paused queue without active output" => {
            "seek_precondition"
        }
        "checkpoint_token_offer_failed" => "seek_token_offer_failed",
        "checkpoint_superseded" => "seek_superseded",
        "checkpoint_pending" => "seek_pending",
        "checkpoint_retrying" => "seek_retrying",
        "checkpoint_status_missing" => "seek_status_missing",
        _ => "seek_rejected",
    }
}

async fn run_action(
    app: &tauri::AppHandle,
    profile: &Path,
    action: Action,
    inventory_evidence: &mut Option<Value>,
) -> Result<Value, String> {
    use tauri::Manager;
    let state = app.state::<crate::AppState>();
    match action {
        Action::Queue { track } => {
            let track = state
                .store
                .get_track(&track)?
                .filter(|track| track.provider == "local" && track.provenance["synthetic"] == true)
                .ok_or("expected registered local synthetic track")?;
            durable(
                app,
                json!({"action":"queue","mode":"replace","tracks":[&track,&track]}),
            )
            .await
        }
        Action::SelectSecond => {
            state
                .playback
                .execute(json!({"action":"select","index":1}))
                .await
        }
        Action::Stop => state.playback.execute(json!({"action":"stop"})).await,
        Action::Pause => state.playback.execute(json!({"action":"pause"})).await,
        Action::Resume => state.playback.execute(json!({"action":"resume"})).await,
        Action::RestoreProgress { sample } => {
            ACTIVE_RESTORE.store(true, Ordering::Release);
            let snapshot = state.playback.snapshot();
            record(
                "restore_progress",
                json!({
                    "sample": sample,
                    "status": snapshot["status"],
                    "engine": snapshot["engine"],
                    "entry": snapshot["entryId"],
                    "revision": snapshot["queueRevision"],
                    "position": snapshot["position"],
                    "generation": snapshot["generation"],
                }),
            );
            Ok(Value::Null)
        }
        Action::Seek { entry, revision } => durable(app, seek_command(entry, revision)).await,
        Action::CreateBackup => {
            let name = profile.join("fixture.burrata-backup");
            let id = state
                .backup_manager
                .start_create(app.clone(), name, false, false)?;
            Ok(json!({"job": id}))
        }
        Action::BackupStatus { job } => Ok(json!(state.backup_manager.status(&job)?.state)),
        Action::Restore => {
            let name = profile.join("fixture.burrata-backup");
            let metadata = std::fs::symlink_metadata(&name).map_err(|err| err.to_string())?;
            if !metadata.is_file() || metadata.len() > (16 << 20) {
                return Err("invalid fixture backup".into());
            }
            let manager = state.backup_manager.clone();
            let preview = tauri::async_runtime::spawn_blocking(move || manager.inspect_path(&name))
                .await
                .map_err(|err| err.to_string())??;
            crate::restore_backup(
                app.state(),
                app.clone(),
                preview.preview_id,
                crate::backup_manager::RestoreRequest {
                    mode: crate::backup_state::RestoreMode::Replace,
                    component_ids: preview
                        .components
                        .into_iter()
                        .map(|component| component.id)
                        .collect(),
                    path_mappings: Vec::new(),
                },
            )
        }
        Action::Reset => {
            crate::factory_reset_with_failure(app.clone(), app.state(), "RESET".into())
                .await
                .map_err(|failure| {
                    if let crate::FactoryResetFailure::ResetInventory(ref refusal) = failure {
                        *inventory_evidence = Some(refusal.evidence());
                    }
                    failure.category().to_owned()
                })?;
            Ok(Value::Null)
        }
        Action::Play { entry } => crate::play_recovered_occurrence(app.state(), entry).await,
        Action::Sample => {
            record("post_play_counter", json!({}));
            Ok(Value::Null)
        }
        Action::Quit => {
            app.exit(0);
            Ok(Value::Null)
        }
    }
}

// A fixed, private file protocol for the disposable runner. Commands are single use.
pub(crate) fn start_actor(app: tauri::AppHandle, profile: std::path::PathBuf) {
    if TRACE.get().is_none() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        use std::io::Read;
        let pid = std::process::id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        for sequence in 0..32 {
            let request = profile.join(format!(".recovery-command-{pid}-{sequence}.json"));
            let response = profile.join(format!(".recovery-result-{pid}-{sequence}.json"));
            let input = loop {
                if std::time::Instant::now() >= deadline {
                    return;
                }
                match OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&request)
                {
                    Ok(file) => break file,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(_) => return,
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            };
            let bytes = (|| {
                if !input.metadata()?.is_file() {
                    return Err(io::Error::other("invalid fixture command file"));
                }
                let mut bytes = Vec::new();
                input.take(2049).read_to_end(&mut bytes)?;
                std::fs::remove_file(request)?;
                if bytes.len() > 2048 {
                    return Err(io::Error::other("fixture command exceeded bound"));
                }
                Ok(bytes)
            })();
            let Ok(bytes) = bytes else {
                return;
            };
            let Ok(action) = serde_json::from_slice(&bytes) else {
                return;
            };
            let is_seek = matches!(&action, Action::Seek { .. });
            let is_reset = matches!(&action, Action::Reset);
            let mut inventory_evidence = None;
            let payload = match run_action(&app, &profile, action, &mut inventory_evidence).await {
                Ok(value) => json!({"status":"ok","value":value}),
                Err(error) if is_seek => json!({"status":"failed","reason":seek_failure(&error)}),
                Err(category) if is_reset => match inventory_evidence {
                    Some(evidence) => {
                        json!({"status":"failed","reason":category,"inventory":evidence})
                    }
                    None => json!({"status":"failed","reason":category}),
                },
                Err(_) => json!({"status":"failed"}),
            };
            let encoded = payload.to_string();
            if encoded.len() > 65536 {
                return;
            }
            let temporary = response.with_extension("tmp");
            let write = || -> io::Result<()> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&temporary)?;
                file.write_all(encoded.as_bytes())?;
                std::fs::rename(&temporary, response)
            };
            if write().is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_seek_forwards_the_observed_owner_and_keeps_failure_categories_bounded() {
        assert!(serde_json::from_value::<Action>(json!({"action":"seek"})).is_err());
        let action: Action =
            serde_json::from_value(json!({"action":"seek","entry":"second","revision":8})).unwrap();
        let Action::Seek { entry, revision } = action else {
            panic!("expected bound fixture seek");
        };
        assert_eq!(
            seek_command(entry, revision),
            json!({
                "action":"seek","position":4.0,"expectedEntryId":"second","expectedQueueRevision":8,
            })
        );
        assert_eq!(seek_failure("checkpoint_superseded"), "seek_superseded");
        assert_eq!(seek_failure("checkpoint_retrying"), "seek_retrying");
        assert_eq!(seek_failure("private runtime diagnostic"), "seek_rejected");
    }
}
