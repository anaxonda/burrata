#!/usr/bin/env bash
set -Eeuo pipefail
[[ "${BURRATA_PULSE_OFFLINE_BUILD_ADMITTED:-}" == 1 ]]
mode="${1:-build}"
[[ "$#" -le 1 && ( "$mode" == build || "$mode" == role-only || "$mode" == apt-diagnostic ) ]]
export LC_ALL=C
umask 077
stage=base
trap 'printf "PULSE_BUILD_FAILURE stage=%s\n" "$stage" >&2' ERR
. /etc/os-release
[[ "$ID/$VERSION_ID/$(dpkg --print-architecture)" == ubuntu/22.04/amd64 ]]
(cd /pins && sha256sum --strict --quiet -c PAYLOAD.SHA256)
if [[ "$mode" == apt-diagnostic ]]; then
  source /pins/apt-diagnostic.sh
  trap 'status=$?; apt_worker_receipt "$status" "$stage"; exit "$status"' EXIT
fi
inventory() {
  dpkg-query -W -f '${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n' |
    awk -F '\t' 'NF!=4 || $4!="ii " { bad=1 } { print $1 "\t" $2 "\t" $3 } END { exit bad }' |
    sort
}
inventory | cmp /pins/base-dpkg.tsv -
[[ -z "$(dpkg --audit)" ]]
stage=cache
shopt -s nullglob
files=(/intake/cache/*.deb)
[[ "${#files[@]}" == 86 ]]
packages=()
while IFS=$'\t' read -r name size digest package version arch; do
  path="/intake/cache/$name"
  [[ -f "$path" && ! -L "$path" && "$(wc -c < "$path")" == "$size" ]]
  printf '%s  %s\n' "$digest" "$path" | sha256sum --strict --quiet -c -
  [[ "$(dpkg-deb -f "$path" Package)" == "$package" &&
     "$(dpkg-deb -f "$path" Version)" == "$version" &&
     "$(dpkg-deb -f "$path" Architecture)" == "$arch" ]]
  packages+=("$path")
done < /pins/cache.tsv
[[ "${#packages[@]}" == 86 ]]
stage=install-offline
[[ ! -L /usr/sbin/policy-rc.d ]]
printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d
chmod 755 /usr/sbin/policy-rc.d
export DEBIAN_FRONTEND=noninteractive
apt-get --yes --no-download --no-remove --no-install-recommends install "${packages[@]}" > /work/install.log 2>&1
if [[ "$mode" == apt-diagnostic ]]; then stage=final-inventory; fi
inventory | cmp /pins/expected-build-inventory.tsv -
[[ -z "$(dpkg --audit)" ]]
if [[ "$mode" == apt-diagnostic ]]; then
  stage=inventory-verified
  exit 0
fi
stage=role-preflight
# Bound inert output and preserve refusal separately from compilation.
set +e
BURRATA_PULSE_JAMMY_ROLE_ADMITTED=1 bash /pins/role-preflight/run-held.sh 2>&1 |
  head -c 8193 > /work/role-preflight.capture
probe_status=${PIPESTATUS[0]}
set -e
python3 -B /pins/role_receipt.py /work/role-preflight.capture "$probe_status" > /out/role-preflight.json
if [[ "$mode" == role-only ]]; then
  exit 0
fi
if ! python3 -B /pins/role_receipt.py --require-pass /out/role-preflight.json; then
  exit 0
fi
stage=source
mkdir /work/source
python3 -B /pins/verify-build.py source
tar -xzf /intake/pulse.tar.gz -C /work/source --strip-components=1
printf '%s\n' '17.0-134-g77d25a1e6' > /work/source/.tarball-version
for diff in arch-alsa-ucm.patch mige-sink-lifecycle.held.patch mige-pulse-server-hook.held.patch; do
  patch -d /work/source -p1 --batch --forward --fuzz=0 < "/pins/$diff" > /work/patch.log
  if grep -Eiq 'offset|fuzz|FAILED|reject' /work/patch.log; then exit 1; fi
done
python3 -B /pins/verify-build.py patched
stage=build
meson setup /work/build /work/source --prefix=/work/prefix --libdir=lib \
  --wrap-mode=nodownload --auto-features=disabled -Ddaemon=true -Dclient=true \
  -Ddatabase=simple -Dman=false -Dtests=disabled -Dalsa=disabled \
  -Dsystemd=disabled -Dudev=disabled -Doss-output=disabled > /work/configure.log 2>&1
meson compile -C /work/build -j 2 > /work/build.log 2>&1
meson install -C /work/build --no-rebuild > /work/prefix.log 2>&1
stage=product
python3 -B /pins/verify-build.py product > /out/build-product.json
