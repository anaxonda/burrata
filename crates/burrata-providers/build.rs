fn main() {
    // Build-time fallback for `tools::target_triple()` when no `ProviderEnv`
    // has been installed (unit tests, helper binaries). The app installs its own
    // value through `ProviderEnv`, which is the same cargo TARGET.
    println!(
        "cargo:rustc-env=BURRATA_PROVIDERS_TARGET={}",
        std::env::var("TARGET").expect("Cargo target")
    );
}
