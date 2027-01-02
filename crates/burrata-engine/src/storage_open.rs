//! Production store opening with the shared host hooks (the same hooks the
//! desktop app and the headless daemon use).
use burrata_store::storage::Store;
use std::{path::Path, sync::Arc};

pub fn open_store(path: &Path) -> Result<Store, String> {
    Store::open(
        path,
        Arc::new(burrata_providers::store_hooks::HostStoreHooks),
    )
}

/// A further connection to the library this process already has open.
pub fn open_store_alongside(path: &Path) -> Result<Store, String> {
    Store::open_alongside(
        path,
        Arc::new(burrata_providers::store_hooks::HostStoreHooks),
    )
}
