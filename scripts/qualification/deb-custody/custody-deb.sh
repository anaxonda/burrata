#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_DEB_CUSTODY_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata ]]
ref=refs/heads/codex2-ad043f60-deb-custody-held
[[ "${GITHUB_REF:-}" == "$ref" &&
   "${GITHUB_WORKFLOW_REF:-}" == "anaxonda/burrata/.github/workflows/ci.yml@$ref" &&
   "${GITHUB_WORKFLOW_SHA:-}" == "${GITHUB_SHA:-}" && "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ ]]
[[ "$#" == 2 && "$2" =~ ^[0-9a-f]{64}$ ]]
request="$(realpath -- "$1")"
test "$(wc -c < "$request")" -le 4096
test "$(sha256sum "$request" | cut -d' ' -f1)" = "$2"
here="$(cd -- "$(dirname -- "$0")" && pwd)"
(cd "$here" && sha256sum --check --strict --quiet COMPONENTS.sha256)
python3 -B "$here/custody_projection.py" request "$request" "$GITHUB_SHA"
test "$(git rev-parse HEAD^)" = 7308f3e4fc7e2e48c74d9b9871b6be62a4d67317
test "$(gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/main" --jq .object.sha)" = 7308f3e4fc7e2e48c74d9b9871b6be62a4d67317
test -x /usr/bin/dpkg-deb
sudo -n true
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((4 * 1024**3 + 265502406 + 400 * 1024**2))"

stage="$(mktemp -d /var/tmp/burrata-deb-custody.XXXXXX)"
pending=0
remove_stage() {
  if [[ "$pending" == 1 ]]; then
    printf '%s\n' 'DEB custody scope unconfirmed; retaining private backing' >&2
    return 1
  fi
  rm -rf --one-file-system -- "$stage"
}
trap remove_stage EXIT
trap 'exit 130' INT TERM
mkdir -m 700 "$stage/out"
gh api "repos/$GITHUB_REPOSITORY/actions/runs/47217375084" > "$stage/producer.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15783595000" > "$stage/archive.json"
python3 -B "$here/deb_intake.py" metadata "$stage/producer.json" "$stage/archive.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15783595000/zip" | head -c 265502407 > "$stage/producer.zip"
python3 -B "$here/deb_intake.py" extract "$stage/producer.json" "$stage/archive.json"   "$stage/producer.zip" "$stage/verified.deb" > "$stage/deb-member.json"
unit="burrata-deb-custody-$(cat /proc/sys/kernel/random/uuid).service"
pending=1
status=0
sudo -n systemd-run --quiet --wait --pipe --collect --unit="$unit"   --property="User=$(id -u)" --property="Group=$(id -g)" --property=KillMode=control-group   --property=RuntimeMaxSec=90 --property=MemoryMax=1024M   --property=PrivateNetwork=yes --property=PrivateTmp=yes --property=PrivateDevices=yes   --property=ProtectSystem=strict --property=ProtectHome=yes --property=NoNewPrivileges=yes   --property="BindReadOnlyPaths=$stage/verified.deb:/package.deb $stage/deb-member.json:/package.json $here:/input"   --property="BindPaths=$stage/out:/out"   /usr/bin/env -i PATH=/usr/bin:/bin LANG=C.UTF-8   /usr/bin/python3 -B /input/deb_members.py /package.deb /package.json "$unit" > "$stage/projection.json" || status=$?
sudo -n systemctl stop "$unit" >/dev/null 2>&1 || true
confirm_collection() {
  local sample tick
  [[ -f "$stage/out/scope-entered" && ! -L "$stage/out/scope-entered" &&
     "$(cat "$stage/out/scope-entered")" == "$unit" ]] || return 1
  for tick in {1..40}; do
    if sample="$(sudo -n systemctl show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
       grep -qxF 'LoadState=not-found' <<<"$sample" && grep -qxF 'ActiveState=inactive' <<<"$sample" &&
       grep -qxF 'MainPID=0' <<<"$sample"; then
      return 0
    fi
    sleep .1
  done
  return 1
}
confirm_collection || exit 1
pending=0
test "$status" = 0 || exit "$status"
projected="$(python3 -B "$here/custody_projection.py" projection "$stage/projection.json" "$stage/deb-member.json")"
remove_stage
test ! -e "$stage"
trap - EXIT INT TERM
jq -ce '.scope = {kind:"hosted-owned-deb-stream",collected:true,scratchRemoved:true}' <<<"$projected"
