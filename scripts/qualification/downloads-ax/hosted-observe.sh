#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
scripts="$(cd -- "$(dirname -- "$0")" && pwd)"
[[ "$#" == 4 ]]
package="$(realpath -- "$1")"
receipt="$(realpath -- "$2")"
artifact="$(realpath -- "$3")"
artifact_id="$4"
python3 -I -B "$scripts/provenance.py" verify "$receipt" "$package" "$artifact" "$GITHUB_RUN_ID" "$artifact_id" "$GITHUB_SHA"
# Check runner capabilities before extracting the package.
for dependency in bwrap systemctl sudo timeout findmnt; do
  command -v "$dependency" >/dev/null
done
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((6 * 1024**3))"
uid="$(id -u)"
test "$uid" -ne 0
export XDG_RUNTIME_DIR="/run/user/$uid"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
started_user_unit=0
user_unit="user@$uid.service"
stage=
cleanup=1
finish() {
  if [[ "$cleanup" == 1 && -n "$stage" ]]; then rm -rf -- "$stage"; fi
  if [[ "$started_user_unit" == 1 ]]; then sudo -n systemctl stop "$user_unit"; fi
}
trap finish EXIT
if ! systemctl --user show-environment >/dev/null 2>&1; then
  # Only take ownership if this dedicated runner had no user manager.
  if sudo -n systemctl is-active --quiet "$user_unit"; then
    echo "Hosted user manager exists but its bus is inaccessible." >&2
    exit 1
  fi
  started_user_unit=1
  sudo -n systemctl start "$user_unit"
fi
systemctl --user show-environment >/dev/null
test -x /lib64/ld-linux-x86-64.so.2
bwrap --unshare-all --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 /usr/bin/true
stage="$(mktemp -d /var/tmp/burrata-hosted-downloads-ax.XXXXXX)"
timeout 90s bwrap --unshare-all --die-with-parent --ro-bind /usr /usr --ro-bind /lib /lib   --ro-bind /lib64 /lib64 --proc /proc --dev /dev --bind "$stage" /work   --ro-bind "$package" /fixture.AppImage --chdir /work /fixture.AppImage --appimage-extract >/dev/null
test -d "$stage/squashfs-root" && test ! -L "$stage/squashfs-root"
mv -- "$stage/squashfs-root" "$stage/payload"
chmod 700 "$stage/payload"
python3 -I -B "$scripts/provenance.py" members "$stage/payload" "$receipt" "$artifact_id" > "$stage/pins.json"
pin_digest="$(sha256sum "$stage/pins.json" | cut -d' ' -f1)"
cleanup=0
set +e
bash "$scripts/private-appimage.sh" --review-approved-held-downloads-description "$stage/pins.json" "$pin_digest"   > "$stage/observer.json" 2> "$stage/observer.log"
status=$?
set -e
grep -Fxq 'Owned transient unit collected and disk stage removed.' "$stage/observer.log"
cleanup=1
typed_receipt="$(python3 -I -B "$scripts/provenance.py" project "$stage/observer.json" "$stage/pins.json" "$receipt" "$status")"
rm -rf -- "$stage"
test ! -e "$stage"
stage=
finish
trap - EXIT
printf '%s\n' "$typed_receipt"
exit "$status"
