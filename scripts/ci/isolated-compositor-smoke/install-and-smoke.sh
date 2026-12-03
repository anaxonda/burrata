#!/usr/bin/env bash
set -Eeuo pipefail
# Re-run the already reviewed admission and simulation in this same container.
BURRATA_SIGNED_METADATA_RECOVERY=1 source /pins/simulate-in-jammy.sh
trap 'status=$?; printf "ISOLATED_COMPOSITOR_FAILURE stage=%s exit=%s\n" "$stage" "$status" >&2; exit "$status"' ERR
stage=approved-plan-match
(cd /smoke && sha256sum --strict -c PAYLOAD.SHA256)
(cd /original-smoke && sha256sum --strict -c PAYLOAD.SHA256)
printf '%s  %s\n' 9f61dc697a8f8e75fae90ba76e769f4d675fb942b71910ed801ce755521a99cd /scratch/apt-plan | sha256sum -c -
awk '/^Inst /' /scratch/apt-plan > /scratch/replayed-inst.txt
cmp /smoke/approved-inst.txt /scratch/replayed-inst.txt
stage=approved-cache-binding
apt-get "${apt_opts[@]}" --print-uris --download-only -y --no-remove \
  --no-install-recommends install "${packages[@]}" > /scratch/apt-uris
awk -f /smoke/bind-cache.awk /smoke/signed-cache-map.tsv /scratch/apt-uris > /scratch/verified-copy.tsv
while IFS=$'\t' read -r file size digest; do
  from="/verified-cache/$digest.deb"
  [[ -f "$from" && ! -L "$from" && "$(stat -c %s "$from")" == "$size" ]]
  printf '%s  %s\n' "$digest" "$from" | sha256sum -c -
  cp -- "$from" "/scratch/cache/archives/$file"
done < /scratch/verified-copy.tsv
stage=approved-dependency-install
apt-get "${apt_opts[@]}" -y --no-download --no-remove --no-install-recommends install "${packages[@]}"
stage=exact-final-dpkg
[[ -z "$(dpkg --audit)" ]]
inventory > /scratch/installed.tsv
cmp /smoke/expected-final-dpkg.tsv /scratch/installed.tsv
sha256sum /scratch/installed.tsv
for requested in "${packages[@]}"; do
  [[ "$(dpkg-query -W -f '${Version}' "${requested%%=*}")" == "${requested#*=}" ]]
done

scratch=/workspace-build
here=/original-smoke
stage=weston-configure
mkdir -p "$scratch"
meson setup "$scratch/build" /source --prefix "$scratch/prefix" --libdir lib --wrap-mode=nodownload \
  -Dbackend-headless=true -Dbackend-default=headless -Dbackend-drm=false -Dbackend-rdp=false \
  -Dbackend-wayland=false -Dbackend-x11=false -Drenderer-gl=false -Dxwayland=false \
  -Dsystemd=false -Dremoting=false -Dpipewire=false -Dscreenshare=false \
  -Dshell-desktop=false -Dshell-fullscreen=false -Dshell-ivi=false -Dshell-kiosk=true \
  -Dcolor-management-lcms=false -Dcolor-management-colord=false -Dlauncher-logind=false \
  -Dimage-jpeg=false -Dimage-webp=false -Ddemo-clients=false -Dsimple-clients= -Dtools= \
  -Dresize-pool=false -Dwcap-decode=false -Dtest-gl-renderer=false -Dtest-junit-xml=false
stage=weston-build
ninja -C "$scratch/build" -j2
grep -Fx '#define BUILD_ID "10.0.5"' "$scratch/build/git-version.h"
ninja -C "$scratch/build" install
stage=synthetic-client-build
protocol="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
wayland-scanner client-header "$protocol" "$scratch/xdg-shell-client-protocol.h"
wayland-scanner private-code "$protocol" "$scratch/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I "$scratch" "$here/client.c" "$scratch/xdg-shell-protocol.c" \
  $(pkg-config --cflags --libs wayland-client) -o "$scratch/client"
stage=inert-smoke-tests
PYTHONPATH="$here" python3 -B -m unittest discover -s "$here" -p test_smoke.py -q
stage=synthetic-compositor-sessions
install -d -m 0700 -o nobody -g nogroup /runtime/smoke
export RUNNER_TEMP=/runtime/smoke BURRATA_REVIEWED_SMOKE=1
export BURRATA_SMOKE_LIBDIR="$scratch/prefix/lib"
setpriv --reuid=nobody --regid=nogroup --clear-groups --no-new-privs \
  timeout --kill-after=10s 50s python3 -B "$here/smoke.py" "$scratch/prefix/bin/weston" "$scratch/client"
