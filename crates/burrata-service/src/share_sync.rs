//! Keeps the Soulseek share folder in step with the library.
//!
//! The share is a folder of hard links (see `burrata_providers::soulseek_share`). Any change to a
//! library file (a download import, a retag that replaces the file, a relocate, a delete) writes
//! `local_assets`, which the store's change feed records. A small background task per store
//! watches that revision and, a few seconds after the changes stop, syncs the links. While
//! sharing is off it sleeps until the choice is saved.
use burrata_providers::soulseek_share;
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::sync::watch;

pub const SHARE_PREFERENCE: &str = "soulseekShare";
const TICK: Duration = Duration::from_secs(5);

/// The saved choice: `off`, `library` or `chosen` plus the chosen library track ids.
pub fn config(store: &Store) -> Result<(String, Vec<String>), String> {
    let stored = store
        .get_json_preference(SHARE_PREFERENCE)?
        .unwrap_or_else(|| json!({}));
    let mode = match stored["mode"].as_str() {
        Some(mode @ ("library" | "chosen")) => mode.to_owned(),
        _ => "off".to_owned(),
    };
    let ids = stored["trackIds"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok((mode, ids))
}

pub fn save(store: &Store, mode: &str, ids: &[String]) -> Result<(), String> {
    store.set_json_preference(SHARE_PREFERENCE, &json!({"mode": mode, "trackIds": ids}))?;
    SAVED.send_modify(|saves| *saves += 1);
    Ok(())
}

/// Counts saved choices, to wake a refresher that has nothing to share.
static SAVED: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::Sender::new(0));

pub fn music_directory(store: &Store) -> Result<PathBuf, String> {
    let settings = store.settings()?;
    if settings.music_directory.trim().is_empty() {
        return Err("Set a music folder first".into());
    }
    Ok(PathBuf::from(settings.music_directory))
}

/// The (library file, name in the share) pairs for a mode.
pub fn wanted_links(
    store: &Store,
    music: &Path,
    mode: &str,
    ids: &[String],
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    if mode == "off" {
        return Ok(vec![]);
    }
    let chosen: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    Ok(store
        .list_assets()?
        .into_iter()
        .filter(|asset| {
            mode == "library"
                || chosen.contains(asset.recording_id.as_str())
                || chosen.contains(asset.id.as_str())
        })
        .filter_map(|asset| {
            let path = PathBuf::from(&asset.path);
            soulseek_share::share_name(music, &asset.id, &path).map(|name| (path, name))
        })
        .collect())
}

/// Bring the links in line with the saved choice. `None` when sharing is off.
pub fn sync_now(store: &Store) -> Result<Option<soulseek_share::ShareSync>, String> {
    let (mode, ids) = config(store)?;
    if mode == "off" {
        return Ok(None);
    }
    let music = music_directory(store)?;
    let wanted = wanted_links(store, &music, &mode, &ids)?;
    soulseek_share::sync_share_farm(&soulseek_share::farm_path(&music), &wanted).map(Some)
}

fn revision(store: &Store) -> Option<u64> {
    let page = serde_json::to_value(store.automation_changes(u64::MAX - 1, 1).ok()?).ok()?;
    page["currentRevision"].as_u64()
}

static STARTED: Mutex<Vec<Weak<Store>>> = Mutex::new(Vec::new());

/// Start the refresher for this store once. Cheap to call on every tool call.
pub fn ensure_started(store: &Arc<Store>) {
    let Ok(mut started) = STARTED.lock() else {
        return;
    };
    started.retain(|weak| weak.strong_count() > 0);
    if started.iter().any(|weak| {
        weak.upgrade()
            .is_some_and(|other| Arc::ptr_eq(&other, store))
    }) {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    started.push(Arc::downgrade(store));
    runtime.spawn(run(Arc::downgrade(store)));
}

async fn run(weak: Weak<Store>) {
    let mut seen: Option<u64> = None;
    let mut dirty = true; // one sync at start-up
    let mut saved = SAVED.subscribe();
    loop {
        // While nothing is shared there is nothing to look for until the choice changes.
        saved.borrow_and_update();
        let Some(store) = weak.upgrade() else { return };
        let off = tokio::task::spawn_blocking(
            move || matches!(config(&store), Ok((mode, _)) if mode == "off"),
        )
        .await
        .unwrap_or(false);
        if off {
            if saved.changed().await.is_err() {
                return;
            }
            seen = None;
            dirty = true;
        }
        tokio::time::sleep(TICK).await;
        let Some(store) = weak.upgrade() else { return };
        let current = {
            let store = store.clone();
            tokio::task::spawn_blocking(move || revision(&store))
                .await
                .ok()
                .flatten()
        };
        match (seen, current) {
            (Some(old), Some(new)) if old != new => {
                // Still changing: wait for a quiet tick before linking.
                dirty = true;
                seen = Some(new);
            }
            (None, Some(new)) => seen = Some(new),
            _ if dirty => {
                dirty = false;
                let _ = tokio::task::spawn_blocking(move || sync_now(&store)).await;
            }
            _ => {}
        }
    }
}

/// What the share looks like to a client: the saved choice and how many links exist.
pub fn status_json(store: &Store) -> Result<Value, String> {
    let (mode, ids) = config(store)?;
    Ok(json!({"mode": mode, "chosen": ids}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_refresher_resting_while_nothing_is_shared_wakes_when_sharing_is_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let music = directory.path().join("music");
        std::fs::create_dir(&music).unwrap();
        let hooks = Arc::new(burrata_store::hooks::NoopStoreHooks);
        let path = directory.path().join("library.sqlite");
        let store = Arc::new(Store::open(&path, hooks).unwrap());
        let mut settings = store.settings().unwrap();
        settings.music_directory = music.to_string_lossy().into_owned();
        store.save_settings(&settings).unwrap();
        ensure_started(&store);
        tokio::time::sleep(TICK * 10).await;
        let farm = soulseek_share::farm_path(&music);
        assert!(!farm.exists());

        save(&store, "library", &[]).unwrap();
        for _ in 0..20 {
            tokio::time::sleep(TICK).await;
            if farm.exists() {
                return;
            }
        }
        panic!("the share folder was not made");
    }
}
