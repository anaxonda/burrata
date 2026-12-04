#!/usr/bin/env bash
set -Eeuo pipefail
stage=payload
trap 'result=$?; printf "CUSTODY_RUNTIME_FAILURE stage=%s exit=%s\n" "$stage" "$result" >&2; exit "$result"' ERR
(cd /custody && sha256sum --strict -c PAYLOAD.SHA256)
BURRATA_SIGNED_METADATA_RECOVERY=1 source /pins/simulate-in-jammy.sh
trap 'result=$?; printf "CUSTODY_RUNTIME_FAILURE stage=%s exit=%s\n" "$stage" "$result" >&2; exit "$result"' ERR
stage=signed-prefix-dependencies
printf '%s  %s\n' 9f61dc697a8f8e75fae90ba76e769f4d675fb942b71910ed801ce755521a99cd /scratch/apt-plan | sha256sum -c -
awk '/^Inst /' /scratch/apt-plan > /scratch/replayed-inst.txt
cmp /smoke/approved-inst.txt /scratch/replayed-inst.txt
apt-get "${apt_opts[@]}" --print-uris --download-only -y --no-remove --no-install-recommends \
  install "${packages[@]}" > /scratch/apt-uris
awk -f /smoke/bind-cache.awk /smoke/signed-cache-map.tsv /scratch/apt-uris > /scratch/verified-copy.tsv
while IFS=$'\t' read -r file size digest; do
  from="/verified-cache/$digest.deb"
  [[ -f "$from" && ! -L "$from" && "$(stat -c %s "$from")" == "$size" ]]
  printf '%s  %s\n' "$digest" "$from" | sha256sum -c -
  cp -- "$from" "/scratch/cache/archives/$file"
done < /scratch/verified-copy.tsv
stage=verified-prefix-extraction
mkdir -p /workspace-build/prefix
# The immutable base has APT but no Python yet. Each signed closure DEB is
# extracted without hooks inside runtime-bootstrap before invoking the verifier.
bash /custody/bootstrap.sh /scratch/cache/archives /scratch/verified-copy.tsv
python3 -B -c 'from pathlib import Path; import json; from custody import extract_prefix; p=Path("/staged"); extract_prefix(p/"prefix.tar.gz", Path("/workspace-build/prefix"), json.loads((p/"prefix-receipt.json").read_bytes()))'
stage=signed-consumer-plan-and-abi
python3 -B /custody/runtime.py /staged "${apt_opts[@]}" > /result/runtime.json
