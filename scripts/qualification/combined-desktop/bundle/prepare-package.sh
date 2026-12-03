#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_STARTUP_DIAGNOSTIC_APPROVED:-}" == 1 ]]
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
extractor_pending=0
package_can_be_removed() {
  [[ "$extractor_pending" == 0 ]] && {
    [[ "$scope_pending" == 0 ]] ||
      [[ -f "$collection_marker" && ! -L "$collection_marker" &&
         "$(cat -- "$collection_marker")" == collected ]]
  }
}
remove_package_stage() {
  if package_can_be_removed; then
    if mountpoint -q -- "$volume"; then
      sudo umount -- "$volume" || return 1
    fi
    rm -rf --one-file-system -- "$stage"
  else
    printf 'Retained extracted package because extractor or private collection was unconfirmed (%s).\n' "$stage" >&2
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
mkdir "$volume"
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((6 * 1024**3 + EXPANSION_BYTES))"
mount_expansion_volume "$stage/extraction.ext4" "$volume"
require_expansion_headroom "$volume"
python3 -B "$here/release_intake.py" "$archive" "$run" "$artifact" "$stage/verified" "$config" "$here/release-archive-verifier.py" > "$stage/receipt.json"
name="$(jq -er '.appImage' "$stage/receipt.json")"
app="$stage/verified/$name"
custody="$here/custody-receipt.json"
root="$volume/squashfs-root"
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/verify_expanded_payload.py" "$app" "$custody"
offset="$(env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/appimage_custody_offset.py" "$app")"
require_expansion_headroom "$volume"
unit="burrata-expansion-$(cat /proc/sys/kernel/random/uuid).service"
extractor_pending=1
extract_status=0
systemd-run --user --wait --pipe --quiet --collect --unit="$unit" \
  --property=KillMode=control-group --property=RuntimeMaxSec=90 --property=MemoryMax=1024M \
  /usr/bin/bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 --proc /proc --dev /dev \
  --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8 --chdir /out \
  --ro-bind "$app" /fixture.AppImage --bind "$volume" /out \
  /usr/bin/bash -euc '
    (set -o noclobber; printf "%s\n" "$1" > /out/scope-entered)
    exec /usr/bin/unsquashfs -strict-errors -no-wildcards -no-xattrs -no-progress -processors 2 \
      -d /out/squashfs-root -o "$2" /fixture.AppImage
  ' custody "$unit" "$offset" >/dev/null || extract_status=$?
systemctl --user stop "$unit" >/dev/null 2>&1 || true
[[ -f "$volume/scope-entered" && ! -L "$volume/scope-entered" &&
   "$(cat "$volume/scope-entered")" == "$unit" ]] || exit 1
for tick in {1..40}; do
  if state="$(systemctl --user show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
     grep -qx 'LoadState=not-found' <<<"$state" &&
     grep -qx 'ActiveState=inactive' <<<"$state" && grep -qx 'MainPID=0' <<<"$state"; then
    extractor_pending=0
    break
  fi
  sleep .1
done
test "$extractor_pending" = 0
test "$extract_status" = 0 || exit "$extract_status"
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/verify_expanded_payload.py" "$app" "$custody" "$root"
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
if [[ -n "$projected" ]]; then
  jq -ce '.host.packageScratchRemoved = true' <<<"$projected"
fi
exit "$status"
