#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_STARTUP_DIAGNOSTIC_APPROVED:-}" == 1 ]]
[[ "${BURRATA_COMBINED_HOSTED_REVIEW_APPROVED:-}" == 1 &&
   "${BURRATA_DESCRIPTION_HELD_REVIEW_APPROVED:-}" == 1 &&
   "${GITHUB_ACTIONS:-}" == true && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
[[ "$#" == 4 && "$3" =~ ^[0-9a-f]{64}$ && "$4" =~ ^[0-9a-f]{64}$ ]]
bundle="$(realpath -- "$1")"
template="$(realpath -- "$2")"
template_digest="$3"
manifest_digest="$4"
test "$(sha256sum "$bundle/COMPONENTS.sha256" | cut -d' ' -f1)" = "$manifest_digest"
(cd "$bundle" && sha256sum --check --strict --quiet COMPONENTS.sha256)
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
stage="$(mktemp -d /var/tmp/burrata-observer-transfer.XXXXXX)"
trap 'rm -rf -- "$stage"' EXIT
python3 -B "$bundle/materialize_run_pins.py" "$template" "$template_digest" "$stage/pins.json"
product_dir="${DOWNLOADS_PRODUCT:?exact independent checkout required}"
test "$(git -C "$product_dir" rev-parse HEAD)" = ad043f60dbf4db211c30eed909511eb315ee4752
test "$(git -C "$product_dir" rev-parse 'HEAD^{tree}')" = e4b4d7531e842a2689d1c7307e743abea9296417
pin="$stage/pins.json"
artifact="$(jq -er '.provenance.artifactId | tostring | select(test("^[1-9][0-9]{0,18}$"))' "$pin")"
archive_size="$(jq -er '.provenance.zipBytes | tostring | select(test("^[1-9][0-9]{0,11}$"))' "$pin")"
minimum="$((archive_size + 6 * 1024**3 + 1610612736))"
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$minimum"
test -x /usr/bin/weston-info
test -x /usr/sbin/mkfs.ext4
sudo -n true
test -x /lib64/ld-linux-x86-64.so.2
bwrap --unshare-all --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 /usr/bin/true
gh api "repos/$GITHUB_REPOSITORY/actions/runs/47217375084" > "$stage/run.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$artifact" > "$stage/artifact.json"
python3 -B "$(dirname -- "$0")/transfer_admission.py" "$pin" "$stage/run.json" "$stage/artifact.json"
# Transfer uses the one numeric artifact endpoint from the reviewed template.
# The private launcher runs without the Actions token.
gh api --allow-escape-sequences "repos/$GITHUB_REPOSITORY/actions/artifacts/$artifact/zip" | head -c "$((archive_size + 1))" > "$stage/package.zip"
test "$(stat -c %s "$stage/package.zip")" = "$archive_size"
test "$(sha256sum "$stage/package.zip" | cut -d' ' -f1)" = "$(jq -er '.provenance.zipSha256' "$pin")"
status=0
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME="$HOME" \
  XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}" \
  DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=/run/user/$(id -u)/bus}" \
  GITHUB_ACTIONS=true GITHUB_EVENT_NAME=workflow_dispatch GITHUB_RUN_ATTEMPT=1 \
  GITHUB_REPOSITORY="$GITHUB_REPOSITORY" GITHUB_SHA="$GITHUB_SHA" GITHUB_RUN_ID="$GITHUB_RUN_ID" \
  GITHUB_WORKFLOW_SHA="$GITHUB_WORKFLOW_SHA" GITHUB_WORKFLOW_REF="$GITHUB_WORKFLOW_REF" \
  BURRATA_COMBINED_HOSTED_REVIEW_APPROVED=1 BURRATA_DESCRIPTION_HELD_REVIEW_APPROVED=1 \
  BURRATA_STARTUP_DIAGNOSTIC_APPROVED=1 \
  DOWNLOADS_PRODUCT="$product_dir" \
  bash "$bundle/prepare-package.sh" "$stage/package.zip" "$stage/run.json" "$stage/artifact.json" \
  "$template" "$template_digest" > "$stage/projected.json" || status=$?
test "$(wc -c < "$stage/projected.json")" -le 65536
result="$(cat "$stage/projected.json")"
rm -rf -- "$stage"
test ! -e "$stage"
trap - EXIT
if [[ -n "$result" ]]; then printf '%s\n' "$result"; fi
exit "$status"
