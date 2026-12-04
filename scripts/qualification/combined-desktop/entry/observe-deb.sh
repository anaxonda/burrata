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
test "$(df -B1 --output=avail /var/tmp | tail -1)" -ge "$((265502406 + 265502244 + 2 * 1024**3 + 6 * 1024**3))"
test "$(df --output=iavail /var/tmp 2>/dev/null | tail -1)" -ge 20000
awk '/^MemAvailable:/ { if ($2 < 5705728) exit 1; found=1 } END { if (!found) exit 1 }' /proc/meminfo
sudo -n true
test "$(findmnt -T /var/tmp -n -o FSTYPE)" = ext4

stage="$(mktemp -d /var/tmp/burrata-deb-extracted.XXXXXX)"
stage_pin="$(python3 -B "$root/stage_scope.py" record "$stage")"
pending=0
fixture_cleanup_pin=
cleanup() {
  if ! python3 -B "$root/stage_scope.py" verify "$stage" "$stage_pin"; then
    printf '%s\n' 'private-stage-identity-unconfirmed; retaining backing' >&2
    return 1
  fi
  if [[ "$pending" == 1 ]]; then
    printf '%s\n' 'private-scope-unconfirmed; retaining DEB startup backing' >&2
    return 1
  fi
  if [[ -n "$fixture_cleanup_pin" ]]; then
    python3 -B "$root/restore-fixture-access.py" restore "$seed" "$fixture_cleanup_pin" || return 1
    fixture_cleanup_pin=
  fi
  python3 -B "$root/stage_scope.py" verify "$stage" "$stage_pin" || return 1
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
mkdir -m 700 "$seed/state/home/tmp" "$stage/probe-pkg"
cp -- "$bundle/pkg-probe.py" "$stage/probe-pkg/probe.py"
chmod 700 "$stage/probe-pkg/probe.py"
touch "$seed/input/mount-control" "$seed/state/mount-control"
mkdir -p "$seed/input/scripts/release"
git -C "$product" show HEAD:scripts/release/smoke-installed.py > "$seed/input/scripts/release/smoke-installed.py"
test "$(sha256sum "$seed/input/scripts/release/smoke-installed.py" | cut -d' ' -f1)" = e32f15667f73d970e929d11abc1ec38302c6566b85fd9637b9fbd0602c9e443c
cp -- "$stage/config.json" "$seed/input/deb-config.json"
cd "$bundle"
cp -- deb_runtime.py observe.py receipt.schema.json startup_diagnostic.py owned_session.py   bootstrap-primitives.py runtime-hash.py mcp-client.py payload_tree.py "$seed/input/"
cp -- "$root/deb_members.py" "$root/deb_zip.py" "$seed/input/"
cp -r -- routes "$seed/input/routes"
python3 -I -B stage_description.py seed "$seed"

confirm_collection() {
  local unit="$1" marker="$2" sample tick
  [[ -f "$marker" && ! -L "$marker" && "$(cat "$marker")" == "$unit" ]] || return 1
  for tick in {1..40}; do
    if sample="$(sudo -n systemctl show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
       grep -qxF 'LoadState=not-found' <<<"$sample" && grep -qxF 'ActiveState=inactive' <<<"$sample" &&
       grep -qxF 'MainPID=0' <<<"$sample" &&
       python3 -B "$root/stage_scope.py" collected "$unit"; then
      return 0
    fi
    sleep .1
  done
  return 1
}
run_scope() {
  local phase="$1" kind="$2" timeout="$3" output="$4" unit status=0
  local readonly="$seed/input:/input $seed/fixture:/fixture"
  if [[ "$phase" == observe ]]; then readonly+=" $stage/out/payload:/pkg"; else readonly+=" $stage/probe-pkg:/pkg"; fi
  unit="burrata-deb-$kind-$(cat /proc/sys/kernel/random/uuid).service"
  pending=1
  sudo -n systemd-run --quiet --wait --pipe --collect --unit="$unit"     --property="User=$(id -u)" --property="Group=$(id -g)"     --property=KillMode=control-group --property=PrivateNetwork=yes --property=PrivateTmp=yes     --property=PrivateDevices=yes --property=ProtectSystem=strict --property=ProtectHome=yes     --property=NoNewPrivileges=yes --property=MemoryMax=2500M --property=RuntimeMaxSec="$timeout"     --property="BindReadOnlyPaths=$readonly"     --property="BindPaths=$seed/state:/state"     --working-directory=/state     /usr/bin/env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME=/state/home     XDG_RUNTIME_DIR=/state/runtime TMPDIR=/state/home/tmp     /usr/bin/python3 -B /input/deb_runtime.py "$phase" "$unit" > "$output" || status=$?
  sudo -n systemctl stop "$unit" >/dev/null 2>&1 || true
  confirm_collection "$unit" "$seed/state/$unit.entered" || return 1
  pending=0
  return "$status"
}
printf '%s\n' 'Verifying harmless private mount/network/runtime probe before DEB transfer.' >&2
run_scope probe probe 30 "$stage/probe.json"
test ! -s "$stage/probe.json"

gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/15783595000/zip" | head -c 265502407 > "$stage/producer.zip"
python3 -B "$root/deb_intake.py" extract "$stage/producer.json" "$stage/artifact.json"   "$stage/producer.zip" "$stage/Burrata_0.1.66_amd64.deb" > "$stage/deb-blob.json"
mkdir -m 700 "$stage/out"
extract_unit="burrata-deb-extract-$(cat /proc/sys/kernel/random/uuid).service"
pending=1
extract_status=0
sudo -n systemd-run --quiet --wait --pipe --collect --unit="$extract_unit" \
  --property="User=$(id -u)" --property="Group=$(id -g)" \
  --property=KillMode=control-group --property=RuntimeMaxSec=90 --property=MemoryMax=1024M \
  --property=PrivateNetwork=yes --property=PrivateTmp=yes --property=PrivateDevices=yes \
  --property=ProtectSystem=strict --property=ProtectHome=yes --property=NoNewPrivileges=yes \
  --property="BindReadOnlyPaths=$stage/Burrata_0.1.66_amd64.deb:/package.deb $stage/deb-blob.json:/package.json $seed/input:/input" \
  --property="BindPaths=$stage/out:/out" /usr/bin/env -i PATH=/usr/bin:/bin LANG=C.UTF-8 \
  /usr/bin/python3 -B /input/deb_members.py /package.deb /package.json "$extract_unit" > "$stage/extracted.json" || extract_status=$?
sudo -n systemctl stop "$extract_unit" >/dev/null 2>&1 || true
confirm_collection "$extract_unit" "$stage/out/scope-entered"
pending=0
test "$extract_status" = 0 || exit "$extract_status"
python3 -B "$bundle/deb_admission.py" stage "$stage/Burrata_0.1.66_amd64.deb" "$stage/extracted.json" "$stage" > "$seed/input/deb-payload.json"
cp -- "$stage/out/payload-tree.json" "$seed/input/payload-tree.json"
printf '%s\n' 'Verified extracted payload, starting startup-only scope.' >&2
run_scope observe startup 105 "$stage/startup.json"
python3 -B "$bundle/deb_finalize.py" "$stage/startup.json" "$stage/config.json"   "$stage/deb-blob.json" "$seed/input/deb-payload.json" > "$stage/provisional.json"
projected="$(cat "$stage/provisional.json")"
cleanup
test ! -e "$stage"
trap - EXIT INT TERM
jq -ce '.host = {probeCollected:true, readerCollected:true, unitCollected:true, packageInstallPerformed:false, payloadScratchRemoved:true, privateScratchRemoved:true}' <<<"$projected"
# Diagnostic publication does not turn unconfirmed inner collection into job success.
if jq -e '.schema == "burrata.extracted-deb-startup-failure.v1"' >/dev/null <<<"$projected"; then
  exit 1
fi
