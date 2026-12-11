//! Dependent-crate tests must never reach the developer's real ~/Music.
//! The engine's `cfg(test)` guard only covers its own tests; the daemon's
//! dev-dependency enables `test-isolation` instead.

#[test]
fn daemon_tests_never_consult_the_real_home_music_directory() {
    let dirs = burrata_engine::playlist_files::effective_directories(
        &burrata_core::models::Settings::default(),
    );
    assert!(
        dirs.is_empty(),
        "real Music root leaked into tests: {dirs:?}"
    );
}
