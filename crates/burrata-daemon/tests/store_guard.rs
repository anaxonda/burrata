//! The daemon opens its store with the same hooks as the desktop app, so a
//! database written by a newer Burrata is refused rather than migrated.
use burrata_daemon::hooks::store_hooks;
use burrata_store::storage::Store;

#[test]
fn refuses_a_database_from_a_newer_burrata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("burrata.sqlite");
    let latest = store_hooks().latest_library_schema();
    assert!(
        latest < i64::MAX,
        "the daemon must not use the Noop schema bound"
    );
    {
        let store = Store::open(&path, store_hooks()).unwrap();
        store
            .with_backup_connection(|conn| {
                conn.pragma_update(None, "user_version", latest + 1)
                    .map_err(|error| error.to_string())
            })
            .unwrap();
    }
    let error = Store::open(&path, store_hooks()).err().expect("refused");
    assert!(error.to_string().contains("newer Burrata"), "{error}");
}

#[test]
fn reports_the_profile_minimum_reader() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("burrata.sqlite"), store_hooks()).unwrap();
    let reader = store
        .with_backup_connection(|conn| store_hooks().profile_minimum_reader(conn))
        .unwrap();
    assert!(reader.is_some());
}
