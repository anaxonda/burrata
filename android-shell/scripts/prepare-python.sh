#!/usr/bin/env bash
# Fetch the official CPython 3.14 Android build, trim it, build the tiny launcher and lay
# the pieces out for the Android project:
#   gen/android/app/src/main/jniLibs/arm64-v8a/  libpylauncher.so (an executable), libpython3.14.so,
#                                                libssl_python.so, libcrypto_python.so
#   gen/android/app/src/main/assets/pybundle.zip trimmed stdlib + extension modules
# Downloads go to ~/projects/.burrata-android-dl (outside the repo). yt-dlp itself is NOT bundled:
# the app downloads and verifies it at runtime.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
dl="${BURRATA_ANDROID_DL:-$HOME/projects/.burrata-android-dl}"
ndk="${NDK_HOME:-$HOME/Android/Sdk/ndk/28.2.13676358}/toolchains/llvm/prebuilt/linux-x86_64/bin"
ver=3.14.11
tar_name="python-$ver-aarch64-linux-android.tar.gz"
want_sha=7d4ee7897a964d7045a4f0938d19491583a5e747165d69ad25dfa038189e8ab4
# TODO: python.org publishes only a sigstore bundle for this build; verify it with `sigstore verify` before release.
mkdir -p "$dl"
[ -f "$dl/$tar_name" ] || curl -sSfL -o "$dl/$tar_name" "https://www.python.org/ftp/python/$ver/$tar_name"
echo "$want_sha  $dl/$tar_name" | sha256sum -c - >/dev/null
rm -rf "$dl/py" "$dl/stage"; mkdir -p "$dl/py" "$dl/stage/lib"
tar xzf "$dl/$tar_name" -C "$dl/py"
pre="$dl/py/prefix"
std="$dl/stage/lib/python$(echo $ver | cut -d. -f1,2)"
cp -a "$pre/lib/python3.14" "$std"
(cd "$std" && rm -rf test idlelib tkinter ensurepip pydoc_data turtledemo lib2to3 unittest curses dbm venv wsgiref xmlrpc multiprocessing sqlite3 \
  config-* turtle.py site-packages/* __phello__ 2>/dev/null || true
  find . -name __pycache__ -prune -exec rm -rf {} +
  cd lib-dynload && rm -f _ctypes* _asyncio* _interp* _sqlite3* _codecs_[chjk]* _multibytecodec* _testcapi* _test* _xxtestfuzz* xx* _tkinter* _curses* _dbm* _gdbm* readline* _remote_debugging* _lsprof*)
(cd "$dl/stage" && rm -f "$here/gen/android/app/src/main/assets/pybundle.zip" && mkdir -p "$here/gen/android/app/src/main/assets" && zip -qr9 "$here/gen/android/app/src/main/assets/pybundle.zip" lib)
jni="$here/gen/android/app/src/main/jniLibs/arm64-v8a"; mkdir -p "$jni"
for f in libpython3.14.so libssl_python.so libcrypto_python.so; do cp "$pre/lib/$f" "$jni/$f"; "$ndk/llvm-strip" --strip-unneeded "$jni/$f"; done
"$ndk/aarch64-linux-android29-clang" -O2 -fPIE -pie -o "$jni/libpylauncher.so" "$here/scripts/pylauncher.c" -L"$pre/lib" -lpython3.14
"$ndk/llvm-strip" "$jni/libpylauncher.so"
du -sh "$jni" "$here/gen/android/app/src/main/assets/pybundle.zip"
