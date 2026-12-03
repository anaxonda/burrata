#!/usr/bin/env bash
set -euo pipefail
if [[ "${BURRATA_PULSE_JAMMY_ROLE_ADMITTED:-}" != 1 ]]; then
  printf '%s\n' '{"phase":"activation-held","audioStarted":false}'
  exit 1
fi
# The approved hosted parent must bind the exact image, normal security profile,
# external wall clock and scope collection before invoking this inert fixture.
umask 077
. /etc/os-release
[[ "$ID/$VERSION_ID/$(dpkg --print-architecture)" == ubuntu/22.04/amd64 ]]
here="$(cd "$(dirname "$0")" && pwd)"
(cd "$here" && sha256sum --strict --quiet -c PAYLOAD.SHA256)
inventory() {
  dpkg-query -W -f '${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n' |
    LC_ALL=C awk -F '\t' 'NF!=4 || $4!="ii " { bad=1 } { print $1 "\t" $2 "\t" $3 } END { exit bad }' |
    LC_ALL=C sort
}
inventory | cmp "$here/expected-build-inventory.tsv" -
status_before="$(sha256sum /var/lib/dpkg/status)"
archive=/intake/bubblewrap_0.6.1-1ubuntu0.3_amd64.deb
[[ -f "$archive" && ! -L "$archive" && "$(wc -c < "$archive")" == 46314 ]]
printf '%s  %s\n' 706763714e5d19fc7ab2572a6418506e3a4a5d5960e99309707b58117e6b40cb "$archive" |
  sha256sum --strict --quiet -c -
[[ "$(dpkg-deb -f "$archive" Package)" == bubblewrap &&
   "$(dpkg-deb -f "$archive" Version)" == 0.6.1-1ubuntu0.3 &&
   "$(dpkg-deb -f "$archive" Architecture)" == amd64 ]]
stage="$(mktemp -d /work/bw.XXXXXXXX)"
# Outer scope owner removes the stage only after verified container collection.
dpkg-deb -x "$archive" "$stage/unpacked"
binary="$stage/unpacked/usr/bin/bwrap"
[[ -f "$binary" && ! -L "$binary" ]]
install -m 0755 -- "$binary" "$stage/bwrap"
cp -- "$here"/mi_gente_{role_audio_launcher,audio_mount_split,tone_exact_card}.py "$stage/"
timeout --kill-after=3s 30s /usr/bin/python3 -B "$stage/mi_gente_role_audio_launcher.py" --inert-markers
timeout --kill-after=3s 30s /usr/bin/python3 -B "$stage/mi_gente_role_audio_launcher.py" --inert-sockets
inventory | cmp "$here/expected-build-inventory.tsv" -
[[ "$(sha256sum /var/lib/dpkg/status)" == "$status_before" ]]
binary_hash="$(sha256sum "$stage/bwrap")"
binary_hash="${binary_hash%% *}"
[[ "$binary_hash" =~ ^[0-9a-f]{64}$ ]]
printf '{"binarySha256":"%s","packageDatabaseUnchanged":true}\n' "$binary_hash"
