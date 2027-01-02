//! What a player behind a window keeps from other programs and devices.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use std::path::Path;

async fn daemon(dir: &Path, window_access: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = window_access;
    start(config).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_apps_library_admits_no_device_for_one_it_syncs_with() {
    for behind_window in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let daemon = daemon(dir.path(), behind_window).await;
        let sync = daemon.service.ctx.device_sync.clone().unwrap();
        assert_eq!(sync.admits_members(), !behind_window);
        daemon.shutdown().await;
    }
}
