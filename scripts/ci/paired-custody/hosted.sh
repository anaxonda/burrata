#!/usr/bin/env bash
set -Eeu -o pipefail
umask 077
stage=workflow-identity
[[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_REPOSITORY:-}" == anaxonda/burrata &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-custody-abi-held &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_JOB:-}" == paired-custody-abi && "${RUNNER_OS:-}" == Linux &&
   "${RUNNER_ARCH:-}" == X64 && "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ &&
   "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" && "${HELD_CUSTODY_SHA:-}" == "$GITHUB_SHA" &&
   "$(git rev-parse HEAD)" == "$GITHUB_SHA" && -z "$(git status --porcelain --untracked-files=no)" ]]
here="$(cd "$(dirname "$0")" && pwd)"
ci="$(dirname "$here")"
smoke="$ci/isolated-compositor-smoke"
scratch=$(mktemp -d "$RUNNER_TEMP/burrata-custody.XXXXXXXX")
result="$RUNNER_TEMP/paired-custody-verdict.json"
name=
finish() {
  local code=$? cleanup=true job=0 identity_failure=
  trap - EXIT
  set +e
  if [[ -n "$name" ]]; then
    if ! docker info --format '{{.ServerVersion}}' >/dev/null 2>&1; then
      cleanup=false
    elif docker container inspect "$name" >/dev/null 2>&1; then
      docker rm -f "$name" >/dev/null 2>&1 || cleanup=false
      if docker container inspect "$name" >/dev/null 2>&1; then cleanup=false; fi
    fi
  fi
  if [[ -r "$scratch/job-id" ]]; then read -r job < "$scratch/job-id"; fi
  if [[ -r "$scratch/job-inventory-failure" ]]; then
    read -r identity_failure < "$scratch/job-inventory-failure"
  fi
  if [[ "$cleanup" == true ]]; then
    if [[ $code == 0 && -s "$scratch/out/runtime.json" && "$job" =~ ^[1-9][0-9]+$ ]]; then
      jq -c --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job" \
        --slurpfile pins "$here/pins.json" \
        '{schemaVersion:1,head:$sha,run:$run,job:$job,cleanup:true,
          producers:{prefix:($pins[0].prefix|{run,job,artifact,head}),
          apps:($pins[0].apps|{run,head,A:{job:.A.job,artifact:.A.artifact.artifact},
          B:{job:.B.job,artifact:.B.artifact.artifact}})}} + .' \
        "$scratch/out/runtime.json" > "$result.tmp" || code=1
    fi
    rm -rf -- "$scratch" || cleanup=false
  fi
  if [[ $code != 0 || "$cleanup" != true || ! -s "$result.tmp" ]]; then
    code=1
    jq -cn --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job" \
      --arg stage "$stage" --argjson cleanup "$cleanup" --arg identity "$identity_failure" \
      '{schemaVersion:1,head:$sha,run:$run,job:$job,status:"incomplete",failedStage:$stage,cleanup:$cleanup} +
       (if $identity == "" then {} else {identityFailure:$identity} end)' > "$result.tmp"
  fi
  if [[ -s "$result.tmp" && $(stat -c %s "$result.tmp") -le 16384 ]]; then
    mv -- "$result.tmp" "$result" || code=1
  else
    code=1
  fi
  exit "$code"
}
trap finish EXIT
stage=payload-integrity
for dir in "$here" "$smoke" "$ci/isolated-jammy-closure"; do
  (cd "$dir" && sha256sum --strict -c PAYLOAD.SHA256)
done
stage=host-resource-admission
[[ "$(df -PB1 "$RUNNER_TEMP" | awk 'NR==2{print $4}')" -ge 6000000000 ]]
docker_root=$(docker info --format '{{.DockerRootDir}}')
[[ -n "$docker_root" ]]
[[ "$(sudo -n df -PB1 "$docker_root" | awk 'NR==2{print $4}')" -ge 6000000000 ]]
stage=exact-hosted-artifacts
python3 -B "$here/acquire_inputs.py" "$scratch"
unset GH_TOKEN
stage=inner-parity-and-maintainer-controls
mkdir -m 0700 "$scratch/staged" "$scratch/out"
timeout --kill-after=5s 160s python3 -B "$here/inspect_inputs.py" "$scratch" "$scratch/staged" > "$scratch/staged/cheap.json"
stage=signed-prefix-archive-intake
timeout --kill-after=10s 735s python3 -B "$smoke/acquire.py" "$smoke/verified-origins.json" "$scratch/verified-cache" \
  "$smoke/signed-cache-map.tsv"
stage=immutable-image
image=docker.io/library/ubuntu@sha256:b682e31336cc8e0a73ed91ab32b7a95e32591c5ff09994490a20accf9b3600f9
timeout --kill-after=10s 90s docker pull --platform linux/amd64 "$image"
[[ "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" == linux/amd64 ]]
candidate="burrata-paired-custody-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
[[ "$candidate" =~ ^burrata-paired-custody-[0-9]+-1$ ]]
if docker container inspect "$candidate" >/dev/null 2>&1; then exit 1; fi
name="$candidate"
stage=extract-only-consumer
timeout --kill-after=15s 1920s docker run --rm --pull never --name "$name" --platform linux/amd64 \
  --security-opt no-new-privileges --pids-limit 128 --memory 3g --cpus 2 \
  --mount "type=bind,src=$ci/isolated-jammy-closure,dst=/pins,readonly" \
  --mount "type=bind,src=$smoke,dst=/smoke,readonly" \
  --mount "type=bind,src=$here,dst=/custody,readonly" \
  --mount "type=bind,src=$scratch/staged,dst=/staged,readonly" \
  --mount "type=bind,src=$scratch/out,dst=/result" \
  --mount "type=bind,src=$scratch/verified-cache,dst=/verified-cache,readonly" \
  --mount type=bind,src=/etc/ssl/certs/ca-certificates.crt,dst=/ubuntu-ca.crt,readonly \
  -e PYTHONPATH=/custody "$image" /bin/bash /custody/inside.sh
stage=container-cleanup
docker info --format '{{.ServerVersion}}' >/dev/null
if docker container inspect "$name" >/dev/null 2>&1; then exit 1; fi
name=
stage=typed-verdict
jq -e '.status=="pass" and .scope=="extract-only-consumer-abi" and .servicesStarted==0
       and .appProcessesStarted==0 and .dpkgStatusUnchanged==true' "$scratch/out/runtime.json" >/dev/null
