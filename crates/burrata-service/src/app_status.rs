//! Facts every `get_app_status` answer carries, on every host: which build is
//! running and whether stopping it now would interrupt something.
use burrata_store::storage::Store;
use serde_json::{json, Value};

/// Counts of downloads and analyses that are still queued or running.
pub fn active_jobs(store: &Store) -> Result<(u64, u64), String> {
    store.with_backup_connection(|connection| {
        let downloads = connection
            .query_row(
                "SELECT COUNT(*) FROM download_jobs WHERE state NOT IN ('completed','failed','interrupted','cancelled')",
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|error| error.to_string())?;
        let analyses = connection
            .query_row(
                "SELECT COUNT(DISTINCT asset_id) FROM asset_analyses WHERE status IN ('queued','running')",
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|error| error.to_string())?;
        Ok((downloads, analyses))
    })
}

/// What else runs in this process, beside the store's download jobs.
#[derive(Default)]
pub struct Work {
    pub backup: bool,
    /// An exchange with a paired device.
    pub syncing: bool,
    /// A guest was served recently.
    pub guests: bool,
    /// A request that changes something is being handled.
    pub writing: bool,
    /// Analyses a worker of this process holds.
    pub analyses: bool,
}

/// Whether a quit would cut work off: the one rule of the app closed to the background and
/// of the daemon. A row left "queued" by a process that is gone is nobody's work, so only
/// downloads (which every start marks interrupted) are asked of the database.
pub fn work_running(store: &Store, work: &Work) -> bool {
    work.backup
        || work.syncing
        || work.guests
        || work.writing
        || work.analyses
        || crate::folder_index::indexing()
        || active_jobs(store).is_ok_and(|(downloads, _)| downloads > 0)
}

/// True while something is playing or loading, or a download or analysis is still running.
pub fn is_busy(playback_status: &str, downloads: u64, analyses: u64) -> bool {
    matches!(playback_status, "playing" | "resolving" | "buffering")
        || downloads > 0
        || analyses > 0
}

/// Adds `version`, `commit` (the build id; `unknown` when the build had none) and `busy`.
pub fn add_build_and_busy(status: &mut Value, version: &str, commit: &str, busy: bool) {
    if let Some(object) = status.as_object_mut() {
        object.insert("version".into(), json!(version));
        object.insert("commit".into(), json!(commit));
        object.insert("busy".into(), json!(busy));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_running_work_counts_and_an_abandoned_row_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("burrata.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let insert = |sql: &'static str| {
            store
                .with_backup_connection(|connection| {
                    connection
                        .execute_batch(&format!("PRAGMA foreign_keys=OFF;{sql}"))
                        .map_err(|error| error.to_string())
                })
                .unwrap();
        };
        assert!(!work_running(&store, &Work::default()));
        for set in [
            |work: &mut Work| work.backup = true,
            |work: &mut Work| work.syncing = true,
            |work: &mut Work| work.guests = true,
            |work: &mut Work| work.writing = true,
            |work: &mut Work| work.analyses = true,
        ] {
            let mut work = Work::default();
            set(&mut work);
            assert!(work_running(&store, &work));
        }
        insert("INSERT INTO download_jobs(id,state,payload) VALUES('j','queued','not json')");
        assert!(work_running(&store, &Work::default()));
        insert("UPDATE download_jobs SET state='interrupted'");
        assert!(!work_running(&store, &Work::default()));
    }

    #[test]
    fn playing_and_loading_and_running_jobs_make_the_app_busy() {
        assert!(is_busy("playing", 0, 0));
        assert!(is_busy("buffering", 0, 0));
        assert!(is_busy("resolving", 0, 0));
        assert!(is_busy("idle", 1, 0));
        assert!(is_busy("paused", 0, 2));
        assert!(!is_busy("idle", 0, 0));
        assert!(!is_busy("paused", 0, 0));
        assert!(!is_busy("failed", 0, 0));
    }

    #[test]
    fn status_carries_version_commit_and_busy() {
        let mut status = json!({"running": true});
        add_build_and_busy(&mut status, "0.1.67", "abc123def456", false);
        assert_eq!(status["version"], "0.1.67");
        assert_eq!(status["commit"], "abc123def456");
        assert_eq!(status["busy"], false);
    }
}
