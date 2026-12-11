//! The backup manager as a handler dependency: the manager itself, the host
//! that restarts the process once a restore is staged, and where backups go
//! when the caller names no file.
use burrata_engine::backup_manager::{BackupManager, RestoreHost};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct BackupService {
    pub manager: Arc<BackupManager>,
    pub host: Arc<dyn RestoreHost>,
    /// Default directory for `create_backup` without a `path`.
    pub default_dir: PathBuf,
}
