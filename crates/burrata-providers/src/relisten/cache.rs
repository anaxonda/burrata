use super::{LiveError, Result};
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;

type Entry<V> = Arc<OnceCell<(Instant, Result<Arc<V>>)>>;

/// Bounded cache of projected public metadata. Equal requests share a fill.
pub(super) struct Cache<K, V> {
    entries: Mutex<HashMap<K, Entry<V>>>,
    capacity: usize,
    ttl: Duration,
}

impl<K: Clone + Eq + Hash, V> Cache<K, V> {
    pub(super) fn new(capacity: usize, ttl_seconds: u64) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            capacity,
            ttl: Duration::from_secs(ttl_seconds),
        }
    }

    pub(super) async fn get(
        &self,
        key: K,
        load: impl std::future::Future<Output = Result<V>>,
    ) -> Result<Arc<V>> {
        let entry = {
            let mut entries = self.entries.lock().unwrap();
            entries.retain(|_, entry| {
                entry.get().is_none_or(|(created, result)| {
                    created.elapsed()
                        < if result.is_ok() {
                            self.ttl
                        } else {
                            Duration::from_secs(2)
                        }
                })
            });
            if let Some(entry) = entries.get(&key) {
                entry.clone()
            } else {
                if entries.len() == self.capacity {
                    // An inactive empty cell can remain after cancellation.
                    entries
                        .retain(|_, entry| entry.get().is_some() || Arc::strong_count(entry) > 1);
                }
                if entries.len() == self.capacity {
                    let oldest = entries
                        .iter()
                        .filter_map(|(key, entry)| entry.get().map(|(time, _)| (key, *time)))
                        .min_by_key(|(_, time)| *time)
                        .map(|(key, _)| key.clone());
                    let Some(oldest) = oldest else {
                        return Err(LiveError::Busy);
                    };
                    entries.remove(&oldest);
                }
                let entry = Arc::new(OnceCell::new());
                entries.insert(key, entry.clone());
                entry
            }
        };
        let (_, result) = entry
            .get_or_init(|| async {
                let result = load.await.map(Arc::new);
                (Instant::now(), result)
            })
            .await;
        result.clone()
    }
}
