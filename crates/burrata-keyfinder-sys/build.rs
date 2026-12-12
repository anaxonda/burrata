use std::path::PathBuf;

/// Build the pinned keyfinder, FFTW and C ABI wrapper as static archives.
/// All three are installed under Cargo's OUT_DIR and linked into the app; no
/// analyzer executable or runtime package is installed on the user's system.
/// The vendored sources stay under `src-tauri/vendor`; paths are relative to
/// this manifest directory.
fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let source = root.join("keyfinder-native");
    let mut config = cmake::Config::new(&source);
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // cmake-rs does not know the NDK toolchain file; hand it over explicitly.
        let ndk = [
            "ANDROID_NDK_HOME",
            "NDK_HOME",
            "ANDROID_NDK_ROOT",
            "ANDROID_NDK",
        ]
        .iter()
        .find_map(|name| std::env::var_os(name))
        .map(PathBuf::from)
        .expect("set NDK_HOME (or ANDROID_NDK_HOME) to build for Android");
        let abi = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64-v8a",
            Ok("x86_64") => "x86_64",
            other => panic!("unsupported Android arch {other:?}"),
        };
        config
            .define(
                "CMAKE_TOOLCHAIN_FILE",
                ndk.join("build/cmake/android.toolchain.cmake"),
            )
            .define("ANDROID_ABI", abi)
            .define("ANDROID_PLATFORM", "android-29");
    }
    let installed = config
        .profile("Release")
        .define("CMAKE_POLICY_VERSION_MINIMUM", "3.5")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_TESTING", "OFF")
        .define("BUILD_TESTS", "OFF")
        .define("ENABLE_FLOAT", "OFF")
        .define("ENABLE_LONG_DOUBLE", "OFF")
        .define("ENABLE_QUAD_PRECISION", "OFF")
        .define("DISABLE_FORTRAN", "ON")
        .define("ENABLE_THREADS", "OFF")
        .define("ENABLE_OPENMP", "OFF")
        .define("CMAKE_POSITION_INDEPENDENT_CODE", "ON")
        .build();

    let lib = installed.join("lib");
    for name in ["burrata_keyfinder_ffi", "keyfinder", "fftw3"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rustc-link-search=native={}", lib.display());
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-link-lib=dylib=stdc++"),
        Ok("macos") => println!("cargo:rustc-link-lib=dylib=c++"),
        Ok("android") => {
            // Passed as a plain -l so the NDK clang driver resolves it from its own sysroot.
            println!("cargo:rustc-link-lib=dylib=c++_static");
            println!("cargo:rustc-link-lib=dylib=c++abi");
        }
        _ => {}
    }
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() == Ok("unix") {
        println!("cargo:rustc-link-lib=dylib=m");
    }

    println!("cargo:rerun-if-changed=keyfinder-native/CMakeLists.txt");
    println!("cargo:rerun-if-changed=keyfinder-native/keyfinder_ffi.cpp");
    println!("cargo:rerun-if-changed=../../src-tauri/vendor/libkeyfinder");
    println!("cargo:rerun-if-changed=../../src-tauri/vendor/fftw");
}
