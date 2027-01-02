//! The window's tools for settings, backups, reset and upgrades (group B).
use burrata_engine::playback::PlaybackService;
use burrata_service::{handlers::RestoredHost, BoxFuture};
use serde_json::Value;
use std::sync::Arc;

pub(crate) struct DaemonRestored {
    pub playback: Arc<PlaybackService>,
}

impl RestoredHost for DaemonRestored {
    fn migrate_native_playback<'a>(
        &'a self,
        legacy: Value,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(self.playback.migrate_native_playback(legacy))
    }
}
