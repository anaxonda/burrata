#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_COMBINED_HOSTED_REVIEW_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
[[ "$#" == 5 && "$5" =~ ^[0-9a-f]{64}$ ]]
here="$(cd -- "$(dirname -- "$0")" && pwd)"
(cd "$here" && sha256sum --check --strict COMPONENTS.sha256 >&2)
source "$here/expansion_volume.sh"
archive="$(realpath -- "$1")"
run="$(realpath -- "$2")"
artifact="$(realpath -- "$3")"
template="$(realpath -- "$4")"
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((6 * 1024**3 + EXPANSION_BYTES))"
stage="$(mktemp -d /var/tmp/burrata-combined-package.XXXXXX)"
collection_marker="$stage/collection-confirmed"
volume="$stage/extraction"
scope_pending=0
package_can_be_removed() {
  [[ "$scope_pending" == 0 ]] ||
    [[ -f "$collection_marker" && ! -L "$collection_marker" &&
       "$(cat -- "$collection_marker")" == collected ]]
}
remove_package_stage() {
  if package_can_be_removed; then
    if mountpoint -q -- "$volume"; then
      sudo umount -- "$volume" || return 1
    fi
    rm -rf --one-file-system -- "$stage"
  else
    printf 'Retained extracted package because private collection was unconfirmed (%s).\n' "$stage" >&2
  fi
}
trap remove_package_stage EXIT
trap 'exit 130' INT TERM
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
mkdir "$volume"
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((6 * 1024**3 + EXPANSION_BYTES))"
mount_expansion_volume "$stage/extraction.ext4" "$volume"
timeout 90s bwrap --unshare-all --die-with-parent --clearenv --setenv PATH /usr/bin --setenv LANG C.UTF-8 --ro-bind /usr /usr --ro-bind /lib /lib   --ro-bind /lib64 /lib64 --proc /proc --dev /dev --bind "$stage/extraction" /work   --ro-bind "$app" /fixture.AppImage --chdir /work /fixture.AppImage --appimage-extract >/dev/null
test -d "$stage/extraction/squashfs-root" && test ! -L "$stage/extraction/squashfs-root"
# Preserve the /pkg backing directory from this point until the host confirms collection.
scope_pending=1
status=0
bash "$here/private-appimage.sh" "$stage/extraction/squashfs-root" "$config" "$config_digest" "$collection_marker" > "$stage/projected.json" || status=$?
package_can_be_removed || exit 1
test "$(wc -c < "$stage/projected.json")" -le 65536
projected="$(cat "$stage/projected.json")"
remove_package_stage
test ! -e "$stage"
trap - EXIT INT TERM
if [[ -n "$projected" ]]; then printf '%s\n' "$projected"; fi
exit "$status"
