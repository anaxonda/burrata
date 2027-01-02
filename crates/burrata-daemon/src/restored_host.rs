//! What the window's settings, backup and reset tools (group B) need from the daemon.
use burrata_engine::autotag::AutoTagger;
use burrata_service::handlers::RestoredHost;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct DaemonRestored {
    pub data_dir: PathBuf,
    pub autotag: Arc<AutoTagger>,
}

impl RestoredHost for DaemonRestored {
    fn profile_dir(&self) -> &Path {
        &self.data_dir
    }

    fn resume_autotag(&self) -> Result<(), String> {
        self.autotag.resume_restored_work().map(|_| ())
    }
}
