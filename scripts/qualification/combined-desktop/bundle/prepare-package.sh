#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_COMBINED_HOSTED_REVIEW_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
[[ "$#" == 5 && "$5" =~ ^[0-9a-f]{64}$ ]]
here="$(cd -- "$(dirname -- "$0")" && pwd)"
(cd "$here" && sha256sum --check --strict COMPONENTS.sha256 >&2)
archive="$(realpath -- "$1")"
run="$(realpath -- "$2")"
artifact="$(realpath -- "$3")"
template="$(realpath -- "$4")"
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((6 * 1024**3))"
stage="$(mktemp -d /var/tmp/burrata-combined-package.XXXXXX)"
trap 'rm -rf -- "$stage"' EXIT
config="$stage/config.json"
python3 -B "$here/materialize_run_pins.py" "$template" "$5" "$config"
product_dir="${DOWNLOADS_PRODUCT:?exact product checkout required}"
test "$(git -C "$product_dir" rev-parse HEAD)" = "$(jq -er '.provenance.productSha' "$config")"
test "$(git -C "$product_dir" rev-parse 'HEAD^{tree}')" = "$(jq -er '.provenance.productTree' "$config")"
config_digest="$(sha256sum "$config" | cut -d' ' -f1)"
python3 -B "$here/release_intake.py" "$archive" "$run" "$artifact" "$stage/verified" "$config" "$here/release-archive-verifier.py" > "$stage/receipt.json"
name="$(jq -er '.appImage' "$stage/receipt.json")"
app="$stage/verified/$name"
chmod u+x -- "$app"
mkdir "$stage/extraction"
timeout 90s bwrap --unshare-all --die-with-parent --ro-bind /usr /usr --ro-bind /lib /lib   --ro-bind /lib64 /lib64 --proc /proc --dev /dev --bind "$stage/extraction" /work   --ro-bind "$app" /fixture.AppImage --chdir /work /fixture.AppImage --appimage-extract >/dev/null
test -d "$stage/extraction/squashfs-root" && test ! -L "$stage/extraction/squashfs-root"
# The runtime may retain its own private state for recovery. This outer package stage is independent.
status=0
bash "$here/private-appimage.sh" "$stage/extraction/squashfs-root" "$config" "$config_digest" > "$stage/projected.json" || status=$?
test "$(wc -c < "$stage/projected.json")" -le 65536
projected="$(cat "$stage/projected.json")"
rm -rf -- "$stage"
test ! -e "$stage"
trap - EXIT
if [[ -n "$projected" ]]; then printf '%s\n' "$projected"; fi
exit "$status"
