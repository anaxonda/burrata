#!/usr/bin/env bash
set -euo pipefail
shopt -s nullglob
archives=("$1"/*.deb)
[[ "${#archives[@]}" == 184 ]]
declare -A expected
while IFS=$'\t' read -r name size digest; do
  [[ -z "${expected[$name]+set}" && "$digest" =~ ^[0-9a-f]{64}$ ]]
  [[ "$(stat -c %s "$1/$name")" == "$size" ]]
  expected[$name]=$digest
done < "$2"
[[ "${#expected[@]}" == 184 ]]
for package in "${archives[@]}"; do
  bash /custody/extract-runtime.sh / "$package" "${expected[${package##*/}]}"
done
