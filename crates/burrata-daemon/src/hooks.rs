//! Store hooks for the daemon: the same implementation as the desktop app
//! (`burrata_providers::store_hooks`). The daemon therefore refuses a database
//! written by a newer Burrata exactly like the app and reports the profile's
//! minimum reader version.
use burrata_providers::store_hooks::HostStoreHooks;
use burrata_store::hooks::StoreHooks;
use std::sync::Arc;

pub fn store_hooks() -> Arc<dyn StoreHooks> {
    Arc::new(HostStoreHooks)
}
