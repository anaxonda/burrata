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
    Pause,
    Seek,
    CreateBackup,
    BackupStatus { job: String },
    Restore,
    Reset,
    Play { entry: String },
    Sample,
    Quit,
}

async fn durable(app: &tauri::AppHandle, mut command: Value) -> Result<Value, String> {
    use tauri::Manager;
    command["awaitDurableCheckpoint"] = json!(true);
    command["durableToken"] = json!(crate::offer_durable_checkpoint_token(app.state()).await?);
    command["durableRequestNonce"] = json!(uuid::Uuid::new_v4().simple().to_string());
    let mut result = crate::submit_durable_checkpoint(app.state(), command.clone()).await?;
    // Retry the same envelope and token, without applying the action twice.
    for _ in 0..3 {
        if result["durableCheckpoint"]["status"] == "committed" {
            return Ok(result);
        }
        result = crate::submit_durable_checkpoint(app.state(), command.clone()).await?;
    }
    Err("synthetic checkpoint did not commit".into())
}

async fn run_action(
    app: &tauri::AppHandle,
    profile: &Path,
    action: Action,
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
        Action::Pause => state.playback.execute(json!({"action":"pause"})).await,
        Action::Seek => durable(app, json!({"action":"seek","position":4.0})).await,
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
            crate::factory_reset(app.clone(), app.state(), "RESET".into()).await?;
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
            let payload = match run_action(&app, &profile, action).await {
                Ok(value) => json!({"status":"ok","value":value}),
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
