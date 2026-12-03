#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_DESKTOP_EXPANSION_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata ]]
[[ "$#" == 2 && "$2" =~ ^[0-9a-f]{64}$ ]]
pins="$(realpath -- "$1")"
test "$(wc -c < "$pins")" -le 8192
test "$(sha256sum "$pins" | cut -d' ' -f1)" = "$2"
ref=refs/heads/codex2-combined-desktop-expansion-held
[[ "${GITHUB_REF:-}" == "$ref" &&
   "${GITHUB_WORKFLOW_REF:-}" == "anaxonda/burrata/.github/workflows/ci.yml@$ref" &&
   "${GITHUB_WORKFLOW_SHA:-}" == "${GITHUB_SHA:-}" &&
   "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ ]]
package_id="$(jq -er '.archive.id | tostring | select(test("^[1-9][0-9]{0,18}$"))' "$pins")"
smoke_id="$(jq -er '.smoke.id | tostring | select(test("^[1-9][0-9]{0,18}$"))' "$pins")"
test "$package_id" != "$smoke_id"
test "$(jq -er .custodyHead "$pins")" = "$GITHUB_SHA"
here="$(cd -- "$(dirname -- "$0")" && pwd)"
(cd "$here" && sha256sum --check --strict --quiet COMPONENTS.sha256)
source "$here/expansion_volume.sh"
test -x /usr/bin/unsquashfs
test -x /usr/sbin/mkfs.ext4
sudo -n true
systemctl --user show-environment >/dev/null
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
stage="$(mktemp -d /var/tmp/burrata-desktop-expansion.XXXXXX)"
volume="$stage/volume"
reference="$stage/original-volume"
retained=0
cleanup() {
  if [[ "$retained" == 1 ]]; then
    printf 'Retained custody backing because exact unit collection was unconfirmed (%s).\n' "$stage" >&2
    return
  fi
  if mountpoint -q -- "$reference"; then sudo umount -- "$reference" || return 1; fi
  if mountpoint -q -- "$volume"; then sudo umount -- "$volume" || return 1; fi
  rm -rf --one-file-system -- "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
gh api "repos/$GITHUB_REPOSITORY/actions/runs/47191042340" > "$stage/run.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$package_id" > "$stage/image-meta.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$smoke_id" > "$stage/smoke-meta.json"
PYTHONPATH="$here" /usr/bin/python3 -B - "$stage" "$pins" "$package_id" "$smoke_id" <<'PY'
import json
from pathlib import Path
import sys
from custody_archive import check_metadata, check_run, MAX_IMAGE, MAX_SMOKE_ZIP
stage=Path(sys.argv[1])
expected=json.loads(Path(sys.argv[2]).read_bytes())
check_run(json.loads((stage/"run.json").read_bytes()))
for file,prefix,expected_id,limit in (
    ("image","burrata-linux-x64",sys.argv[3],4*1024**3),
    ("smoke","smoke-evidence-linux-x64",sys.argv[4],MAX_SMOKE_ZIP),
):
    value=json.loads((stage/f"{file}-meta.json").read_bytes())
    if str(value["id"])!=expected_id:
        raise ValueError("Requested artifact ID differs")
    size,digest=check_metadata(value,prefix,limit)
    reviewed=expected["archive" if file=="image" else "smoke"]
    if reviewed != {"id":value["id"], "size":size, "sha256":digest}:
        raise ValueError("Reviewed transport size or digest differs")
    (stage/f"{file}.size").write_text(str(size))
PY
image_size="$(cat "$stage/image.size")"
smoke_size="$(cat "$stage/smoke.size")"
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((image_size + smoke_size + EXPANSION_BYTES * 2 + 4 * 1024**3))"
gh api --allow-escape-sequences "repos/$GITHUB_REPOSITORY/actions/artifacts/$package_id/zip" | head -c "$((image_size + 1))" > "$stage/image.zip"
gh api --allow-escape-sequences "repos/$GITHUB_REPOSITORY/actions/artifacts/$smoke_id/zip" | head -c "$((smoke_size + 1))" > "$stage/smoke.zip"
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/custody_archive.py" \
  "$stage/image.zip" "$stage/smoke.zip" "$stage/run.json" "$stage/image-meta.json" "$stage/smoke-meta.json" \
  "$stage/verified.AppImage" > "$stage/pending.json"
test "$(jq -er '.appImageSha256' "$stage/pending.json")" = 08d617642582c16833eb7ee4a2ced19ea09ff7b9d9dd74ba2e5a237f72ccf44f
test "$(sha256sum "$here/custody-receipt.json" | cut -d' ' -f1)" = 415af23c8bfedb557d237729de4de5eae8da817c8fe07a41e922439d4a2b9fca
jq -ce .members "$here/custody-receipt.json" > "$stage/members.json"
offset="$(env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/appimage_custody_offset.py" "$stage/verified.AppImage")"
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((EXPANSION_BYTES + 4 * 1024**3))"
mkdir "$reference"
(
  source "$here/historical_volume.sh"
  mount_expansion_volume "$stage/original.ext4" "$reference"
  env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/expansion_inventory.py" stat "$reference" > "$stage/original.json"
)
sudo umount -- "$reference"
rm -- "$stage/original.ext4"
mkdir "$volume"
mount_expansion_volume "$stage/expansion.ext4" "$volume"
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/expansion_inventory.py" stat "$volume" > "$stage/before.json"
unit="burrata-expansion-$(cat /proc/sys/kernel/random/uuid).service"
retained=1
status=0
systemd-run --user --wait --pipe --quiet --collect --unit="$unit" \
  --property=KillMode=control-group --property=RuntimeMaxSec=90 --property=MemoryMax=1024M \
  /usr/bin/bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 --proc /proc --dev /dev \
  --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8 --chdir /out \
  --ro-bind "$stage/verified.AppImage" /fixture.AppImage --bind "$volume" /out \
  /usr/bin/bash -euc '
    (set -o noclobber; printf "%s\n" "$1" > /out/scope-entered)
    exec /usr/bin/unsquashfs -strict-errors -no-wildcards -no-xattrs -no-progress -processors 2 \
      -d /out/extracted -o "$2" /fixture.AppImage
  ' custody "$unit" "$offset" >/dev/null || status=$?
systemctl --user stop "$unit" >/dev/null 2>&1 || true
[[ -f "$volume/scope-entered" && ! -L "$volume/scope-entered" &&
   "$(cat "$volume/scope-entered")" == "$unit" ]] || exit 1
for tick in {1..40}; do
  if state="$(systemctl --user show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
     grep -qx 'LoadState=not-found' <<<"$state" &&
     grep -qx 'ActiveState=inactive' <<<"$state" && grep -qx 'MainPID=0' <<<"$state"; then
    retained=0
    break
  fi
  sleep .1
done
test "$retained" = 0
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/expansion_inventory.py" stat "$volume" > "$stage/after.json"
projected="$(env -i PATH=/usr/bin:/bin LANG=C.UTF-8 /usr/bin/python3 -B "$here/expansion_inventory.py" project \
  "$volume/extracted" "$stage/verified.AppImage" "$stage/pending.json" \
  "$stage/before.json" "$stage/after.json" "$stage/members.json" "$stage/original.json" "$status")"
cleanup
test ! -e "$stage"
trap - EXIT INT TERM
printf '%s\n' "$projected"
if [[ "$status" == 0 ]] && [[ "$(jq -er .verdict <<<"$projected")" != measured ]]; then
  exit 1
fi
exit "$status"
