//! Production store opening with the shared host hooks (the same hooks the
//! desktop app and the headless daemon use).
use burrata_store::storage::Store;
use std::{path::Path, sync::Arc};

pub fn open_store(path: &Path) -> Result<Store, String> {
    let store = Store::open(
        path,
        Arc::new(burrata_providers::store_hooks::HostStoreHooks),
    )?;
    store.run_startup_maintenance();
    Ok(store)
}
