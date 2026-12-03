#!/usr/bin/env bash
set -Eeuo pipefail
# Re-run the already reviewed admission and simulation in this same container.
BURRATA_SIGNED_METADATA_RECOVERY=1 source /pins/simulate-in-jammy.sh
trap 'status=$?; printf "ISOLATED_COMPOSITOR_FAILURE stage=%s exit=%s\n" "$stage" "$status" >&2; exit "$status"' ERR
stage=approved-plan-match
(cd /paired && sha256sum --strict -c PAYLOAD.SHA256)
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
stage=consumer-abi
/usr/bin/env -i PATH=/usr/bin:/bin LANG=C python3 -I -B /paired/prefix_abi.py /workspace-build/prefix > /export/prefix-receipt.json
stage=bounded-prefix-archive
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C /workspace-build -cf - prefix |
  gzip -n -c > /export/prefix.tar.gz
chmod 0644 /export/prefix-receipt.json /export/prefix.tar.gz
