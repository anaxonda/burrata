# Android app: third-party components and LGPL compliance

The Android APK ships these helpers as native libraries in `lib/arm64-v8a` (Android 10+ only lets an app
execute files from its native library directory, so executables are named `lib<name>.so`).

| Library file | Component | Version | License |
| --- | --- | --- | --- |
| `libffmpeg.so`, `libffprobe.so` | FFmpeg (static executables) | 8.1.3 | LGPL v3 or later (built without `--enable-gpl` and `--enable-nonfree`; `--enable-version3` because of OpenSSL) |
| (inside ffmpeg) | LAME (MP3 encoder) | 3.100 | LGPL-2.0-or-later |
| (inside ffmpeg) | Opus | 1.6.1 | BSD-3-Clause |
| (inside ffmpeg) | OpenSSL | 3.5.9 | Apache-2.0 |
| (inside ffmpeg) | zlib | 1.3.2 | zlib License |
| `libfpcalc.so` | Chromaprint (fpcalc CLI over the same libav*) | 1.5.1 | LGPL-2.1 (its own code MIT) |
| `libpython3.14.so`, `libpylauncher.so`, `libssl_python.so`, `libcrypto_python.so`, `assets/pybundle.zip` | CPython (official Android build) | 3.14.11 | PSF-2.0 (OpenSSL: Apache-2.0) |
| downloaded at runtime, `files/youtube-support/` | yt-dlp (official zipapp) | latest release | Unlicense, with bundled-library notices |

## FFmpeg build

`scripts/android/build-ffmpeg.sh` builds everything reproducibly with NDK 28.2.13676358 (API 29, aarch64):

- Every source tarball is pinned by URL and SHA-256 in `scripts/release/locked-tools.json` and verified before use.
- FFmpeg is configured with `--disable-everything` and enables only the decoders, encoders, demuxers, muxers,
  parsers, protocols and filters Burrata invokes (the lists are at the top of the script; they were derived
  from the ffmpeg arguments in `crates/burrata-engine`, `crates/burrata-providers` and `src-tauri`).
  Network access is limited to the `http`, `https`, `tcp`, `tls` and `crypto` protocols.
- The exact configure line and the build's license line are recorded in `android-shell/native/ffmpeg-android.json`;
  the script refuses to finish unless FFmpeg reports an LGPL-only license.
- `scripts/android/check-apk-inventory.py` checks the APK's native libraries against that record.

## LGPL obligations

- The FFmpeg, LAME and Chromaprint sources are available to anyone who receives the APK:
  `scripts/android/package-corresponding-source.sh OUT_DIR` collects the pinned upstream tarballs, the build scripts
  and a notices file; publish its output next to every APK release.
- The helpers are separate executables the app starts as child processes (not linked into the Rust library), and they
  are ordinary files in the APK, so users can replace them: rebuild with `build-ffmpeg.sh` and re-sign, or
  sideload your own build.
- FFmpeg's license text and the notices for the bundled libraries ship in the in-app about screen and in
  the corresponding-source bundle.
- FFmpeg is used unmodified (upstream release tarball, no patches).

## Beat This! small0

Bundled float model from [Beat This!](https://github.com/CPJKU/beat_this), JKU Linz. Inference uses tract 0.23.12 (MIT or Apache-2.0).

MIT License

Copyright (c) 2024 Institute of Computational Perception, JKU Linz, Austria

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
