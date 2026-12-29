#!/usr/bin/env bash
# Cross-build the Android arm64 ffmpeg helper (shipped as libffmpeg.so in nativeLibraryDir).
# Sources and versions come from scripts/release/locked-tools.json (pinned URL + sha256).
# LGPL-only profile: no --enable-gpl, no --enable-nonfree. TLS via OpenSSL (Apache-2.0, needs version3).
# Usage: scripts/android/build-ffmpeg.sh [--keep]   (needs ANDROID NDK; see ~/projects/.burrata-android-env.sh)
set -euo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
[ -n "${NDK_HOME:-}" ] || { [ -f "$HOME/projects/.burrata-android-env.sh" ] && source "$HOME/projects/.burrata-android-env.sh"; }
: "${NDK_HOME:?set NDK_HOME (NDK 28.2.13676358)}"
tc="$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64"
API=29
export CC="$tc/bin/aarch64-linux-android$API-clang" CXX="$tc/bin/aarch64-linux-android$API-clang++"
export AR="$tc/bin/llvm-ar" RANLIB="$tc/bin/llvm-ranlib" STRIP="$tc/bin/llvm-strip" PATH="$tc/bin:$PATH"
work="${ANDROID_FFMPEG_WORK:-$here/src-tauri/target/android-ffmpeg}"
dl="${ANDROID_FFMPEG_DL:-$here/.cache/android-ffmpeg-src}"
out="$here/android-shell/gen/android/app/src/main/jniLibs/arm64-v8a"
record="$here/android-shell/native/ffmpeg-android.json"
mkdir -p "$work" "$dl" "$out" "$(dirname "$record")"
lock() { python3 -c "import json,sys;d=json.load(open('$here/scripts/release/locked-tools.json'));print(eval(sys.argv[1]))" "$1"; }
fetch() { # name url sha256
  local f="$dl/$(basename "$2")"
  [ -f "$f" ] || curl -fsSL --retry 3 -o "$f" "$2"
  echo "$3  $f" | sha256sum -c - >/dev/null || { echo "checksum mismatch for $1" >&2; exit 1; }
  echo "$f"
}
prefix="$work/prefix"; mkdir -p "$prefix"  # dependency stages are skipped when their .done marker exists (resume after a failed configure)
jobs="$(nproc)"; [ "$jobs" -gt 6 ] && jobs=6
unpack() { rm -rf "$work/$1"; mkdir -p "$work/$1"; tar -xf "$2" -C "$work/$1" --strip-components=1; }

if [ ! -f "$prefix/.done-zlib" ]; then
zl="$(fetch zlib "$(lock "d['zlib']['url']")" "$(lock "d['zlib']['sha256']")")"; unpack zlib "$zl"
( cd "$work/zlib" && CHOST=aarch64-linux-android ./configure --prefix="$prefix" --static >/dev/null && make -j"$jobs" install >/dev/null )
  touch "$prefix/.done-zlib"
fi
if [ ! -f "$prefix/.done-openssl" ]; then
ssl="$(fetch openssl "$(lock "d['openssl']['url']")" "$(lock "d['openssl']['sha256']")")"; unpack openssl "$ssl"
( cd "$work/openssl" && ANDROID_NDK_ROOT="$NDK_HOME" ./Configure android-arm64 -D__ANDROID_API__=$API no-shared no-tests no-docs no-apps no-module --prefix="$prefix" --libdir=lib >/dev/null && make -j"$jobs" build_libs >/dev/null && make install_dev >/dev/null )
  touch "$prefix/.done-openssl"
fi
if [ ! -f "$prefix/.done-lame" ]; then
lm="$(fetch lame "$(lock "d['lame']['url']")" "$(lock "d['lame']['sha256']")")"; unpack lame "$lm"
( cd "$work/lame" && ./configure --host=aarch64-linux-android --prefix="$prefix" --disable-shared --enable-static --disable-frontend --disable-decoder --with-pic >/dev/null && make -j"$jobs" install >/dev/null )
  touch "$prefix/.done-lame"
fi
if [ ! -f "$prefix/.done-opus" ]; then
op="$(fetch opus "$(lock "d['opus']['url']")" "$(lock "d['opus']['sha256']")")"; unpack opus "$op"
( cd "$work/opus" && ./configure --host=aarch64-linux-android --prefix="$prefix" --disable-shared --enable-static --disable-doc --disable-extra-programs --with-pic >/dev/null && make -j"$jobs" install >/dev/null )
  touch "$prefix/.done-opus"
fi
ff="$(fetch ffmpeg "$(lock "d['ffmpeg']['source']['url']")" "$(lock "d['ffmpeg']['source']['sha256']")")"; unpack ffmpeg "$ff"
# Minimal component set: what the daemon/engine/providers actually run ffmpeg for (derived from their ffmpeg
# argument lists): decode of common local/stream audio and artwork, PCM/FLAC/MP3/Opus/AAC/Vorbis/png output,
# lavfi test sources, file/pipe/http(s) I/O, and the loudnorm/pan/aformat/aresample/apad/asetpts/scale filters.
# Also what libfpcalc.so (Chromaprint CLI over the same libav*) decodes with.
FF_DECODERS="flac,mp3,mp3float,mp2,mp2float,aac,aac_latm,alac,vorbis,opus,libopus,wavpack,ape,wmav1,wmav2,wmapro,wmalossless,tta,ac3,eac3,png,mjpeg,bmp,gif,webp,tiff,pcm_s8,pcm_u8,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_f64be,dsd_lsbf,dsd_msbf,dsd_lsbf_planar,dsd_msbf_planar"
FF_ENCODERS="flac,libmp3lame,libopus,aac,vorbis,png,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le"
FF_DEMUXERS="flac,mp3,aac,ac3,eac3,ogg,matroska,mov,wav,aiff,ape,wv,tta,asf,dsf,hls,mpegts,concat,image2,image2pipe,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le,pcm_u8,data,w64,caf,mjpeg,image_png_pipe,image_jpeg_pipe,image_webp_pipe,gif,image_gif_pipe,image_bmp_pipe,ico,image_tiff_pipe"
FF_MUXERS="flac,mp3,ogg,opus,webm,mp4,ipod,adts,wav,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8,null,hash,image2pipe,image2,matroska"
FF_PARSERS="flac,mpegaudio,aac,aac_latm,opus,vorbis,ac3,png,mjpeg,gif,bmp,webp"
FF_PROTOCOLS="file,pipe,fd,http,https,tcp,udp,tls,crypto,data,cache,subfile,concat"
FF_FILTERS="aresample,aformat,anull,anullsrc,anullsink,null,nullsink,nullsrc,sine,aevalsrc,amix,amerge,concat,atrim,trim,asetpts,setpts,apad,volume,pan,channelmap,channelsplit,loudnorm,ebur128,astats,volumedetect,silencedetect,scale,format,asplit,split,aloop"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig" PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"
cfg=(--prefix="$work/ffinst" --enable-cross-compile --target-os=android --arch=aarch64 --cc="$CC" --cxx="$CXX"
  --ar="$AR" --ranlib="$RANLIB" --strip="$STRIP" --pkg-config=pkg-config --pkg-config-flags=--static
  --disable-autodetect --disable-shared --enable-static --enable-version3
  --enable-libmp3lame --enable-libopus --enable-openssl --enable-zlib
  --disable-everything --enable-network --enable-small --enable-indev=lavfi
  --enable-decoder="$FF_DECODERS" --enable-encoder="$FF_ENCODERS" --enable-demuxer="$FF_DEMUXERS" --enable-muxer="$FF_MUXERS"
  --enable-parser="$FF_PARSERS" --enable-protocol="$FF_PROTOCOLS" --enable-filter="$FF_FILTERS"
  --enable-bsf=aac_adtstoasc,extract_extradata,null,opus_metadata
  --enable-pic --disable-doc --disable-ffplay --disable-debug
  --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib -pie -Wl,-z,max-page-size=16384")
( cd "$work/ffmpeg" && ./configure "${cfg[@]}" >"$work/ffmpeg-configure.log" 2>&1 || { tail -30 "$work/ffmpeg-configure.log"; exit 1; }
  # Configure silently ignores unknown names within a comma-separated list.
  for option in "${cfg[@]}"; do
    case "$option" in
      --enable-*=*) kind="${option%%=*}"; kind="${kind#--enable-}" ;;
      *) continue ;;
    esac
    IFS=, read -ra components <<< "${option#*=}"
    for component in "${components[@]}"; do
      if ! grep -Fxq "#define CONFIG_${component^^}_${kind^^} 1" config_components.h; then
        echo "FFmpeg did not enable $kind: $component" >&2
        exit 1
      fi
    done
  done
  make -j"$jobs" ffmpeg ffprobe >/dev/null && make install >/dev/null && cp ffmpeg "$out/libffmpeg.so" && cp ffprobe "$out/libffprobe.so" )
"$STRIP" --strip-unneeded "$out/libffmpeg.so" "$out/libffprobe.so"

# --- libfpcalc.so: Chromaprint (pinned, LGPL/MIT) + a small CLI against the same libav* build ---
cpv="$(lock "d['fpcalc']['version']")"
cp_tar="$(fetch chromaprint "$(lock "d['fpcalc']['upstream']")" "$(lock "d['fpcalc']['sha256']")")"; unpack chromaprint "$cp_tar"
cmake -S "$work/chromaprint" -B "$work/chromaprint-build" -G "Unix Makefiles" \
  -DCMAKE_TOOLCHAIN_FILE="$NDK_HOME/build/cmake/android.toolchain.cmake" -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-$API \
  -DCMAKE_BUILD_TYPE=Release -DBUILD_TOOLS=OFF -DBUILD_TESTS=OFF -DBUILD_SHARED_LIBS=OFF -DFFT_LIB=kissfft -DKISSFFT_SOURCE_DIR="$work/chromaprint/src/3rdparty/kissfft" \
  -DCMAKE_INSTALL_PREFIX="$work/cpinst" >"$work/chromaprint-configure.log" 2>&1 || { tail -20 "$work/chromaprint-configure.log"; exit 1; }
cmake --build "$work/chromaprint-build" -j"$jobs" --target install >/dev/null
export PKG_CONFIG_PATH="$work/ffinst/lib/pkgconfig:$prefix/lib/pkgconfig"
"$CXX" -O2 -std=c++17 -fPIE -pie -static-libstdc++ -Wl,-z,max-page-size=16384 \
  -I"$work/cpinst/include" $(pkg-config --static --cflags libavformat libavcodec libswresample libavutil) \
  "$here/android-shell/native/fpcalc_android.cpp" -o "$out/libfpcalc.so" \
  -L"$work/cpinst/lib" -lchromaprint $(pkg-config --static --libs libavformat libavcodec libswresample libavutil) -lm
"$STRIP" --strip-unneeded "$out/libfpcalc.so"
license="$(grep -E "^License:" "$work/ffmpeg-configure.log" | head -1 || true)"
case "$license" in "License: LGPL"*) ;; *) echo "unexpected license (must be LGPL-only): $license" >&2; exit 1;; esac
sum() { sha256sum "$1" | cut -d' ' -f1; }
python3 - "$record" "$license" "$(sum "$out/libffmpeg.so")" "$(sum "$out/libffprobe.so")" "$(stat -c %s "$out/libffmpeg.so")" <<'PY'
import json,sys
lock=json.load(open("scripts/release/locked-tools.json")) if False else None
rec,license,sha_ff,sha_fp,size=sys.argv[1:6]
import pathlib
d=json.load(open(str(pathlib.Path(rec).parents[2]/"scripts/release/locked-tools.json")))
json.dump({"target":"aarch64-linux-android","api":29,"ffmpeg":{"version":d["ffmpeg"]["version"],"sourceSha256":d["ffmpeg"]["source"]["sha256"],"binarySha256":sha_ff,"bytes":int(size),"license":license or "LGPL (version3, no gpl/nonfree)"},
 "ffprobeBinarySha256":sha_fp,"dependencies":{k:{"version":d[k]["version"],"sha256":d[k]["sha256"],"license":d[k]["license"]} for k in("zlib","openssl","lame","opus")},
 "configure":"--disable-everything --disable-autodetect --enable-version3 --enable-libmp3lame --enable-libopus --enable-openssl --enable-zlib plus the minimal component lists in scripts/android/build-ffmpeg.sh (no --enable-gpl, no --enable-nonfree)"},open(rec,"w"),indent=2)
PY
echo "built: $out/libffmpeg.so ($(stat -c %s "$out/libffmpeg.so") bytes); $license"
[ "${1:-}" = "--keep" ] || rm -rf "$work"
