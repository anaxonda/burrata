#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ "${BURRATA_DEB_STARTUP_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata ]]
[[ "$#" == 4 && "$3" =~ ^[0-9a-f]{64}$ && "$4" =~ ^[0-9a-f]{64}$ ]]
bundle="$(realpath -- "$1")"
template="$(realpath -- "$2")"
root="$(cd -- "$(dirname -- "$0")" && pwd)"
product="${DOWNLOADS_PRODUCT:?exact checkout required}"
[[ "$(git -C "$product" rev-parse HEAD)" == ad043f60dbf4db211c30eed909511eb315ee4752 &&
   "$(git -C "$product" rev-parse 'HEAD^{tree}')" == e4b4d7531e842a2689d1c7307e743abea9296417 ]]
test "$(sha256sum "$bundle/COMPONENTS.sha256" | cut -d' ' -f1)" = "$4"
(cd "$bundle" && sha256sum --check --strict --quiet COMPONENTS.sha256)
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((265502406 + 6 * 1024**3))"
test "$(df --output=iavail /var/tmp 2>/dev/null | tail -1)" -ge 20000
awk '/^MemAvailable:/ { if ($2 < 5705728) exit 1; found=1 } END { if (!found) exit 1 }' /proc/meminfo
sudo -n true
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4

stage="$(mktemp -d /var/tmp/burrata-deb-startup.XXXXXX)"
pending=0
installed_removed=0
fixture_cleanup_pin=
remove_package() {
  local status
  if [[ -e "$stage/install-begun" ]]; then
    test "$(cat "$stage/install-begun")" = burrata || return 1
    sudo -n dpkg --purge burrata >&2 || return 1
  fi
  status="$(dpkg-query -W -f='${db:Status-Status}' burrata 2>/dev/null || true)"
  [[ "$status" == "" || "$status" == not-installed ]] || return 1
  installed_removed=1
}
cleanup() {
  if [[ "$pending" == 1 ]]; then
    printf '%s\n' 'private-scope-unconfirmed; retaining DEB startup backing' >&2
    return 1
  fi
  if [[ "$installed_removed" != 1 ]]; then
    remove_package || return 1
  fi
  if [[ -n "$fixture_cleanup_pin" ]]; then
    python3 -B "$root/restore-fixture-access.py" restore "$seed" "$fixture_cleanup_pin" || return 1
    fixture_cleanup_pin=
  fi
  rm -rf --one-file-system -- "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

gh api "repos/$GITHUB_REPOSITORY/actions/runs/47217375084" > "$stage/producer.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15783595000" > "$stage/artifact.json"
python3 -B "$root/deb_intake.py" metadata "$stage/producer.json" "$stage/artifact.json"
gh api "repos/$GITHUB_REPOSITORY/actions/runs/47232335790" > "$stage/custody-run.json"
gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15785374416" > "$stage/custody-artifact.json"
python3 -B "$bundle/deb_admission.py" custody-metadata "$stage/custody-run.json" "$stage/custody-artifact.json"
python3 -B "$bundle/deb_admission.py" config "$template" "$3" > "$stage/config.json"

# Existing populated seed, including the same inert actor fixture data, with no actor invocation.
seed="$stage/seed"
mkdir -m 700 "$seed"
export DOWNLOADS_PRODUCT="$product"
python3 -B "$bundle/fixture-host.py" seed "$seed"
for seeder in history_seed search_seed musicbrainz_artist_seed playlist_seed; do
  python3 -B "$bundle/$seeder.py" "$seed" "$stage/config.json"
done
python3 -B "$bundle/track_info_seed.py" append "$seed" "$stage/config.json"
fixture_cleanup_pin="$(python3 -B "$root/restore-fixture-access.py" record "$seed")"
mkdir -m 700 "$seed/input" "$seed/state"/{home,state,runtime}
mkdir -m 700 "$seed/state/home/tmp"
touch "$seed/input/mount-control" "$seed/state/mount-control"
mkdir -p "$seed/input/scripts/release"
git -C "$product" show HEAD:scripts/release/smoke-installed.py > "$seed/input/scripts/release/smoke-installed.py"
test "$(sha256sum "$seed/input/scripts/release/smoke-installed.py" | cut -d' ' -f1)" = e32f15667f73d970e929d11abc1ec38302c6566b85fd9637b9fbd0602c9e443c
cp -- "$stage/config.json" "$seed/input/deb-config.json"
cd "$bundle"
cp -- deb_runtime.py observe.py receipt.schema.json startup_diagnostic.py owned_session.py   bootstrap-primitives.py runtime-hash.py mcp-client.py "$seed/input/"
cp -r -- routes "$seed/input/routes"
python3 -I -B stage_description.py seed "$seed"

confirm_collection() {
  local unit="$1" sample tick
  [[ -f "$seed/state/$unit.entered" && ! -L "$seed/state/$unit.entered" &&
     "$(cat "$seed/state/$unit.entered")" == "$unit" ]] || return 1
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
run_scope() {
  local phase="$1" kind="$2" timeout="$3" output="$4" unit status=0
  unit="burrata-deb-$kind-$(cat /proc/sys/kernel/random/uuid).service"
  pending=1
  sudo -n systemd-run --quiet --wait --pipe --collect --unit="$unit"     --property="User=$(id -u)" --property="Group=$(id -g)"     --property=KillMode=control-group --property=PrivateNetwork=yes --property=PrivateTmp=yes     --property=PrivateDevices=yes --property=ProtectSystem=strict --property=ProtectHome=yes     --property=NoNewPrivileges=yes --property=MemoryMax=2500M --property=RuntimeMaxSec="$timeout"     --property="BindReadOnlyPaths=$seed/input:/input $seed/fixture:/fixture"     --property="BindPaths=$seed/state:/state"     --working-directory=/state     /usr/bin/env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME=/state/home     XDG_RUNTIME_DIR=/state/runtime TMPDIR=/state/home/tmp     /usr/bin/python3 -B /input/deb_runtime.py "$phase" "$unit" > "$output" || status=$?
  sudo -n systemctl stop "$unit" >/dev/null 2>&1 || true
  confirm_collection "$unit" || return 1
  pending=0
  return "$status"
}
printf '%s\n' 'Verifying harmless private mount/network/runtime probe before DEB transfer.' >&2
run_scope probe probe 15 "$stage/probe.json"
test ! -s "$stage/probe.json"

gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15783595000/zip" | head -c 265502407 > "$stage/producer.zip"
python3 -B "$root/deb_intake.py" extract "$stage/producer.json" "$stage/artifact.json"   "$stage/producer.zip" "$stage/Burrata_0.1.66_amd64.deb" > "$stage/deb-blob.json"
env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME="$seed/state/home" /usr/bin/python3 -B "$bundle/deb_admission.py" install   "$stage/Burrata_0.1.66_amd64.deb" "$seed/input/scripts/release/smoke-installed.py" "$stage" > "$seed/input/deb-installed.json"
printf '%s\n' 'Verified installed package, starting startup-only scope.' >&2
run_scope observe startup 105 "$stage/startup.json"
python3 -B "$bundle/deb_finalize.py" "$stage/startup.json" "$stage/config.json"   "$stage/deb-blob.json" "$seed/input/deb-installed.json" > "$stage/provisional.json"
projected="$(cat "$stage/provisional.json")"
cleanup
test ! -e "$stage"
trap - EXIT INT TERM
jq -ce '.host = {probeCollected:true, unitCollected:true, packageRemoved:true, privateScratchRemoved:true}' <<<"$projected"
# Diagnostic publication does not turn unconfirmed inner collection into job success.
if jq -e '.schema == "burrata.deb-startup-failure.v1"' >/dev/null <<<"$projected"; then
  exit 1
fi
