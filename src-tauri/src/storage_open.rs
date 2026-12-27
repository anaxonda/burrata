//! Production entry points that open the store with the app's hooks installed.
//! The store crate has no default hooks; every production path goes through here.

use crate::store_hooks::AppStoreHooks;
use burrata_store::{startup_phases::Phase, storage::Store};
use std::{path::Path, sync::Arc};

pub fn open_store(path: &Path) -> Result<Store, String> {
    Store::open(path, Arc::new(AppStoreHooks))
}

/// A further connection to the library the app already has open.
pub fn open_store_alongside(path: &Path) -> Result<Store, String> {
    Store::open_alongside(path, Arc::new(AppStoreHooks))
}

pub fn open_store_observed(path: &Path, mark: impl FnMut(Phase)) -> Result<Store, String> {
    Store::open_observed(path, mark, Arc::new(AppStoreHooks))
}
