//! Destination-local review gate for automatic work restored from a backup.
//! The policy lives in `burrata_engine::restore_work_policy`; this wrapper
//! supplies the app-side playlist enrichment progress.
use crate::storage::Store;
pub use burrata_engine::restore_work_policy::*;

pub fn state(store: &Store) -> Result<RestoreWorkPolicyState, String> {
    burrata_engine::restore_work_policy::state(store, &crate::playlist_enrichment::progress)
}

pub fn panel(store: &Store) -> Result<RestoreWorkPolicyState, String> {
    burrata_engine::restore_work_policy::panel(store, &crate::playlist_enrichment::progress)
}

pub fn review(
    store: &Store,
    resume: ResumeAutomaticWork,
) -> Result<RestoreWorkPolicyState, String> {
    burrata_engine::restore_work_policy::review(
        store,
        resume,
        &crate::playlist_enrichment::progress,
    )
}

pub fn pause_all_after_restore(
    store: &Store,
    snapshot_id: &str,
) -> Result<RestoreWorkPolicyState, String> {
    burrata_engine::restore_work_policy::pause_all_after_restore(
        store,
        snapshot_id,
        &crate::playlist_enrichment::progress,
    )
}
