#!/usr/bin/env bash
# Cross-build Burrata's own song recognizer (src-tauri/recognizer, GPL-3.0-or-later, with the vendored SongRec
# fingerprint algorithm) for Android arm64 and place it as libburrata-recognize.so in nativeLibraryDir.
# Needs the Android env (scripts/dev/android-run sets it): NDK_HOME, CARGO_HOME/RUSTUP_HOME with the
# aarch64-linux-android target.
set -euo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
ndk_bin="${NDK_HOME:?NDK_HOME is not set}/toolchains/llvm/prebuilt/linux-x86_64/bin"
out="$here/android-shell/gen/android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$out"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$ndk_bin/aarch64-linux-android29-clang"
export CC_aarch64_linux_android="$ndk_bin/aarch64-linux-android29-clang"
export AR_aarch64_linux_android="$ndk_bin/llvm-ar"
"$here/scripts/dev/heavy" cargo build --release --locked \
  --manifest-path "$here/src-tauri/recognizer/Cargo.toml" \
  --target aarch64-linux-android --target-dir "$here/src-tauri/target/recognizer-android"
cp "$here/src-tauri/target/recognizer-android/aarch64-linux-android/release/burrata-recognize" "$out/libburrata-recognize.so"
"$ndk_bin/llvm-strip" --strip-unneeded "$out/libburrata-recognize.so"
echo "built: $out/libburrata-recognize.so ($(stat -c %s "$out/libburrata-recognize.so") bytes)"
