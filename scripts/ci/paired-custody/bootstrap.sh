#!/usr/bin/env bash
set -euo pipefail
shopt -s nullglob
archives=("$1"/*.deb)
[[ "${#archives[@]}" == 184 ]]
for package in "${archives[@]}"; do
  timeout --kill-after=3s 60s dpkg-deb --extract "$package" /
done
