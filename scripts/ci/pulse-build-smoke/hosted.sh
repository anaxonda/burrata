#!/usr/bin/env bash
set -euo pipefail
mode="${1:-build}"
[[ "$#" -le 1 ]]
case "$mode" in
  build) branch=codex-pulse-build-smoke-held; job=pulse-build-smoke; receipt=pulse-build-smoke-receipt.json ;;
  role-only) branch=codex-pulse-role-only-held; job=pulse-role-only; receipt=pulse-role-only-receipt.json ;;
  apt-diagnostic) branch=codex-pulse-apt-stage-diagnostic-held; job=pulse-apt-stage-diagnostic; receipt=pulse-apt-stage-diagnostic-receipt.json ;;
  *) exit 1 ;;
esac
[[ "${GITHUB_ACTIONS:-}" == true && "${BURRATA_PULSE_BUILD_REVIEWED:-}" == 1 &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch &&
   "${GITHUB_REF:-}" == "refs/heads/$branch" && "${GITHUB_JOB:-}" == "$job" &&
   "${GITHUB_RUN_ATTEMPT:-}" == 1 && "${GITHUB_RUN_ID:-}" =~ ^[0-9]+$ &&
   "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ && "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" &&
   "${PULSE_EXPECTED_SHA:-}" == "$GITHUB_SHA" && "$(git rev-parse HEAD)" == "$GITHUB_SHA" &&
   "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == X64 ]]
umask 077
pins="$(cd "$(dirname "$0")" && pwd)"
(cd "$pins" && sha256sum --strict --quiet -c PAYLOAD.SHA256)
[[ "$(df -PB1 "$RUNNER_TEMP" | awk 'NR==2{print $4}')" -ge 8000000000 ]]
image=docker.io/library/ubuntu@sha256:b682e31336cc8e0a73ed91ab32b7a95e32591c5ff09994490a20accf9b3600f9
timeout --kill-after=10s 90s docker pull --platform linux/amd64 "$image" >/dev/null
[[ "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" == linux/amd64 ]]
name="burrata-pulse-build-${GITHUB_RUN_ID}-1"
scratch="$(mktemp -d "$RUNNER_TEMP/burrata-pulse.XXXXXXXX")"
cid=
create_attempted=false
collect() {
  if [[ -z "$cid" ]]; then
    if [[ "$create_attempted" == false ]]; then return 0; fi
    local discovered
    discovered="$(timeout --kill-after=3s 10s docker ps -aq --no-trunc \
      --filter "name=^/$name$" --filter "label=burrata.pulse.custody=$GITHUB_RUN_ID-1")" || return
    [[ "$discovered" =~ ^[0-9a-f]{64}$ ]] || return 1
    cid="$discovered"
  fi
  timeout --kill-after=3s 15s docker rm -f "$cid" >/dev/null || return
  local remaining
  remaining="$(timeout --kill-after=3s 10s docker ps -aq --no-trunc --filter "id=$cid")" || return
  [[ -z "$remaining" ]] || return 1
  cid=
  create_attempted=false
}
finish() {
  if collect; then
    rm -rf -- "$scratch"
  else
    echo 'Pulse exact container collection unverified; retained private scratch' >&2
    exit 1
  fi
}
trap finish EXIT
trap 'exit 1' INT TERM
mkdir "$scratch/intake" "$scratch/out"
timeout --kill-after=10s 240s python3 -B "$pins/acquire.py" "$scratch/intake" "$mode"
[[ -z "$(docker ps -aq --filter "name=^/$name$")" ]]
create_attempted=true
timeout --kill-after=3s 15s docker create --cidfile "$scratch/cid" \
  --pull never --name "$name" --label "burrata.pulse.custody=$GITHUB_RUN_ID-1" --platform linux/amd64 \
  --network none --security-opt no-new-privileges --pids-limit 256 --memory 3g --memory-swap 3g --cpus 2 \
  --tmpfs /tmp:rw,nosuid,nodev,size=64m --tmpfs /work:rw,nosuid,nodev,exec,size=4g \
  --mount "type=bind,src=$pins,dst=/pins,readonly" \
  --mount "type=bind,src=$scratch/intake,dst=/intake,readonly" \
  --mount "type=bind,src=$scratch/out,dst=/out" \
  --env BURRATA_PULSE_OFFLINE_BUILD_ADMITTED=1 "$image" /bin/bash /pins/build.sh "$mode" >/dev/null
candidate="$(cat "$scratch/cid")"
[[ "$candidate" =~ ^[0-9a-f]{64}$ && "$(docker inspect --format '{{.Id}} {{.Name}}' "$candidate")" == "$candidate /$name" ]]
cid="$candidate"
profile="$(timeout --kill-after=3s 10s docker inspect --format '{{.HostConfig.NetworkMode}}|{{.HostConfig.Privileged}}|{{json .HostConfig.CapAdd}}|{{json .HostConfig.SecurityOpt}}|{{.HostConfig.PidsLimit}}|{{.HostConfig.Memory}}|{{.HostConfig.MemorySwap}}|{{.HostConfig.NanoCpus}}|{{len .HostConfig.Devices}}' "$cid")"
case "$profile" in
  'none|false|null|["no-new-privileges"]|256|3221225472|3221225472|2000000000|0'|  'none|false|[]|["no-new-privileges"]|256|3221225472|3221225472|2000000000|0') ;;
  *) exit 1 ;;
esac
if [[ "$mode" == apt-diagnostic ]]; then
  set +e
  timeout --kill-after=10s 900s docker start -a "$cid" 2>&1 | head -c 16385 > "$scratch/capture"
  attach_statuses=("${PIPESTATUS[@]}")
  set -e
  state="$(timeout --kill-after=3s 10s docker inspect --format '{{.State.Status}}|{{.State.ExitCode}}' "$cid" || true)"
  worker_status=unverified
  if [[ "${attach_statuses[1]}" == 0 && "$state" == "exited|${attach_statuses[0]}" &&
        "$(wc -c < "$scratch/capture")" -le 16384 ]]; then
    worker_status="${attach_statuses[0]}"
  fi
  collect
  [[ ! -e "$scratch/intake/pulse.tar.gz" && ! -e "$scratch/out/role-preflight.json" &&
     ! -e "$scratch/out/build-product.json" ]]
  python3 -B "$pins/apt-stage-result.py" "$scratch/out/apt-stage.json" "$worker_status" \
    "$GITHUB_SHA" "$GITHUB_RUN_ID" > "$scratch/receipt"
  mv -- "$scratch/receipt" "$RUNNER_TEMP/$receipt"
  exit 0
fi
timeout --kill-after=10s 900s docker start -a "$cid" 2>&1 | head -c 16385 > "$scratch/capture"
[[ "$(wc -c < "$scratch/capture")" -le 16384 ]]
collect
if [[ "$mode" == role-only ]]; then
  [[ ! -e "$scratch/out/build-product.json" && ! -e "$scratch/intake/pulse.tar.gz" ]]
  python3 -B "$pins/role-only-result.py" "$scratch/out/role-preflight.json" "$GITHUB_SHA" "$GITHUB_RUN_ID" > "$scratch/receipt"
else
  python3 -B "$pins/held-smoke.py" "$scratch/out/build-product.json" "$scratch/out/role-preflight.json" "$GITHUB_SHA" "$GITHUB_RUN_ID" > "$scratch/receipt"
fi
mv -- "$scratch/receipt" "$RUNNER_TEMP/$receipt"
