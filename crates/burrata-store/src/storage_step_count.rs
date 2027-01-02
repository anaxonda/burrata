//! Test-only: how much SQLite does for a piece of work, without timing noise.
use super::Store;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

impl Store {
    /// SQLite virtual-machine steps, in hundreds, that `work` costs on every
    /// connection of the store.
    pub fn steps_for_test(&self, work: impl FnOnce()) -> u64 {
        let count = Arc::new(AtomicU64::new(0));
        let watch = |handler: Option<Arc<AtomicU64>>| {
            let connections = std::iter::once(&self.connection).chain(self.read_connections.iter());
            for connection in connections {
                let connection = connection.lock().unwrap();
                match handler.clone() {
                    Some(count) => connection.progress_handler(
                        100,
                        Some(move || {
                            count.fetch_add(1, Ordering::Relaxed);
                            false
                        }),
                    ),
                    None => connection.progress_handler(0, None::<fn() -> bool>),
                }
            }
        };
        watch(Some(count.clone()));
        work();
        watch(None);
        count.load(Ordering::Relaxed)
    }
}
