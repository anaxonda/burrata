#!/usr/bin/env bash
# Bundle the corresponding source for the LGPL/GPL helpers shipped in the Android APK:
# the pinned upstream tarballs (checksum-verified against scripts/release/locked-tools.json),
# the exact build scripts and record, and a notices file. Ship the result beside every APK.
# Usage: scripts/android/package-corresponding-source.sh OUT_DIR
set -euo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:?usage: package-corresponding-source.sh OUT_DIR}"; mkdir -p "$out/sources"
dl="${ANDROID_FFMPEG_DL:-$here/.cache/android-ffmpeg-src}"
python3 - "$here" "$dl" "$out" <<'PY'
import hashlib, json, pathlib, shutil, subprocess, sys
here, dl, out = map(pathlib.Path, sys.argv[1:4])
lock = json.loads((here / "scripts/release/locked-tools.json").read_text())
items = {"ffmpeg": lock["ffmpeg"]["source"], **{k: lock[k] for k in ("zlib", "openssl", "lame", "opus")},
         "chromaprint": {**lock["fpcalc"], "url": lock["fpcalc"]["upstream"]}}
notices = ["Burrata Android helper sources", ""]
for name, spec in items.items():
    url = spec["url"]; want = spec["sha256"]; f = dl / url.rsplit("/", 1)[1]
    target = out / "sources" / f.name
    if f.is_file():
        shutil.copy2(f, target)
    else:
        subprocess.run(["curl", "-fsSL", "--retry", "3", "--output", str(target), url], check=True)
    digest = hashlib.sha256()
    with target.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != want:
        raise SystemExit(f"checksum mismatch for {f.name}")
    notices.append(f"{name} {spec.get('version', lock['ffmpeg']['version'])}: {f.name} sha256 {want} license {spec.get('license', 'LGPL-2.1-or-later (see FFmpeg legal)')}")
notices += ["", "FFmpeg is built LGPL v3 or later (no --enable-gpl, no --enable-nonfree) as the static executables",
            "libffmpeg.so and libffprobe.so. To relink with a modified library, rebuild with scripts/android/build-ffmpeg.sh",
            "after replacing the tarball in the download directory and re-run the Android build."]
(out / "NOTICES.txt").write_text("\n".join(notices) + "\n")
PY
# libburrata-recognize.so: Burrata's own recognizer (GPL-3.0-or-later) with the vendored SongRec fingerprint
# algorithm (GPL-3.0, see src-tauri/recognizer/vendor/songrec/SOURCES.md). Its complete source and the lockfile
# that pins every crates.io dependency go beside the APK.
tar -C "$here/src-tauri" --exclude=target -czf "$out/sources/burrata-recognizer-source.tar.gz" recognizer
cp "$here/scripts/android/build-recognizer.sh" "$out/"
cat >> "$out/NOTICES.txt" <<'TXT'

libburrata-recognize.so is Burrata's song recognizer, licensed GPL-3.0-or-later, containing the SongRec
fingerprint algorithm (GPL-3.0). Its complete source, with Cargo.lock pinning every dependency, is
sources/burrata-recognizer-source.tar.gz. To rebuild: scripts/android/build-recognizer.sh.
TXT
cp "$here/scripts/android/build-ffmpeg.sh" "$here/android-shell/native/ffmpeg-android.json" \
   "$here/android-shell/native/fpcalc_android.cpp" "$here/scripts/release/locked-tools.json" "$out/"
echo "corresponding source written to $out"
