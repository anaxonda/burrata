#!/usr/bin/env bash
set -Eeuo pipefail
source /pins/simulate-in-jammy.sh
trap 'rc=$?; printf "APT_CACHE_PREFLIGHT_FAILURE stage=%s exit=%s\n" "$stage" "$rc" >&2; exit "$rc"' ERR
stage=approved-plan
printf '%s  %s\n' 9f61dc697a8f8e75fae90ba76e769f4d675fb942b71910ed801ce755521a99cd /scratch/apt-plan | sha256sum -c -
stage=probe-payload
(cd /probe && sha256sum --strict -c PAYLOAD.SHA256)
stage=apt-print-uris
apt-get "${apt_opts[@]}" --print-uris --download-only -y --no-remove \
  --no-install-recommends install "${packages[@]}" > /scratch/apt-uris
stage=bind-analysis
verdict=0
awk -f /probe/compare-uri.awk /probe/signed-cache-map.tsv /scratch/apt-uris || verdict=$?
stage=unchanged-dpkg
inventory > /scratch/preflight-final.tsv
cmp /scratch/initial.tsv /scratch/preflight-final.tsv
[[ "$(sha256sum /var/lib/dpkg/status)" == "$status_sha" ]]
printf 'PASS cache preflight left dpkg unchanged\n'
exit "$verdict"
