#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
[[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_REPOSITORY:-}" == anaxonda/burrata &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-stock-abi-held &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_JOB:-}" == paired-custody-abi && "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" &&
   "${HELD_CUSTODY_SHA:-}" == "$GITHUB_SHA" && "$(git rev-parse HEAD)" == "$GITHUB_SHA" &&
   -z "$(git status --porcelain --untracked-files=no)" ]]
here="$(cd "$(dirname "$0")" && pwd)"
stage=stock-image
scratch=$(mktemp -d "$RUNNER_TEMP/burrata-stock-abi.XXXXXXXX")
result="$RUNNER_TEMP/paired-custody-verdict.json"
[[ ! -e "$result" && ! -L "$result" && ! -e "$result.tmp" && ! -L "$result.tmp" ]]
prefix_root=/workspace-build
prefix="$prefix_root/prefix"
owner=
mounted=false
token=$GH_TOKEN
unset GH_TOKEN
finish() {
  local code=$? cleanup=true job=0 receipt_sha
  trap - EXIT
  set +e
  unset token
  if [[ -n "$owner" ]]; then
    if [[ "$(stat -c '%d:%i' -- "$prefix_root")" != "$owner" || -L "$prefix_root" ]]; then
      cleanup=false
    elif [[ "$mounted" == true ]] && ! sudo -n umount -- "$prefix"; then
      cleanup=false
    elif findmnt --mountpoint "$prefix" >/dev/null || ! rm -rf -- "$prefix_root"; then
      cleanup=false
    fi
  fi
  if [[ -r "$scratch/job-id" ]]; then read -r job < "$scratch/job-id"; fi
  if [[ "$code" == 0 && "$cleanup" == true && -s "$scratch/pass.json" ]]; then
    jq -c --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job"       '. + {schemaVersion:1,head:$sha,run:$run,job:$job,cleanup:true}' "$scratch/pass.json" > "$result.tmp" || code=1
  fi
  rm -rf -- "$scratch" || cleanup=false
  if [[ "$code" != 0 || "$cleanup" != true || ! -s "$result.tmp" ]]; then
    code=1
    jq -cn --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job"       --arg stage "$stage" --argjson cleanup "$cleanup"       '{schemaVersion:1,head:$sha,run:$run,job:$job,status:"incomplete",failedStage:$stage,cleanup:$cleanup}' > "$result.tmp"
  fi
  if ! [[ -f "$result.tmp" && ! -L "$result.tmp" && -s "$result.tmp" &&
          $(stat -c %s "$result.tmp") -le 16384 ]] ||
     ! jq -e --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job" \
          '.head==$sha and .run==$run and .job==$job' "$result.tmp" >/dev/null ||
     ! receipt_sha=$(sha256sum < "$result.tmp") ||
     ! mv -T -- "$result.tmp" "$result" ||
     ! [[ -f "$result" && ! -L "$result" && -s "$result" &&
          $(stat -c %s "$result") -le 16384 ]] ||
     ! printf '%s  %s\n' "${receipt_sha%% *}" "$result" | sha256sum --status -c - ||
     ! jq -e --arg sha "$GITHUB_SHA" --argjson run "$GITHUB_RUN_ID" --argjson job "$job" --argjson code "$code" \
          '.head==$sha and .run==$run and .job==$job and
           (if $code==0 then .status=="pass" and .cleanup==true else .status=="incomplete" end)' \
          "$result" >/dev/null; then
    code=1
  fi
  exit "$code"
}
trap finish EXIT
(cd "$here" && sha256sum --strict -c PAYLOAD.SHA256)
python3 -B "$here/stock-runtime.py" runner
stage=stock-host-admission
[[ ! -e "$prefix_root" && ! -L "$prefix_root" ]]
[[ "$(df -PB1 "$RUNNER_TEMP" | awk 'NR==2{print $4}')" -ge 6000000000 ]]
GH_TOKEN=$token python3 -B "$here/acquire_inputs.py" "$scratch" identity
stage=stock-prerequisites
sudo apt-get update
sudo apt-get install -y build-essential cmake curl dbus-x11 file gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav libasound2-dev libdbus-1-dev libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev nasm patchelf perl pulseaudio pulseaudio-utils rpm libfuse2 xvfb
stage=passive-environment
[[ ! -e /etc/ld.so.preload && ! -L /etc/ld.so.preload ]]
python3 -B "$here/stock-runtime.py" environment > "$scratch/environment.json"
sudo -n mkdir -m 0700 -- "$prefix_root"
owner=$(stat -c '%d:%i' -- "$prefix_root")
sudo -n chown "$(id -u):$(id -g)" "$prefix_root"
mkdir -m 0700 -- "$prefix" "$scratch/staged"
stage=weston-custody-and-abi
GH_TOKEN=$token python3 -B "$here/acquire_inputs.py" "$scratch" prefix
timeout --kill-after=5s 120s python3 -B "$here/stock-runtime.py" prefix "$scratch" "$scratch/staged"
sudo -n mount --bind "$prefix" "$prefix"
mounted=true
sudo -n mount -o remount,bind,ro "$prefix"
findmnt -n -o OPTIONS --mountpoint "$prefix" | grep -Eq '(^|,)ro(,|$)'
stage=arm-custody-and-abi
GH_TOKEN=$token python3 -B "$here/acquire_inputs.py" "$scratch" apps
unset token
timeout --kill-after=5s 240s python3 -B "$here/stock-runtime.py" apps "$scratch" "$scratch/staged" > "$scratch/arms.json"
stage=environment-postflight
python3 -B "$here/stock-runtime.py" environment | cmp - "$scratch/environment.json"
jq -c --slurpfile environment "$scratch/environment.json" --slurpfile pins "$here/pins.json"   '. + {status:"pass",scope:"stock-passive-consumer-abi",runtime:$environment[0],
    prefixArtifact:$pins[0].prefix.artifact,prefixReceiptSha256:$pins[0].prefix.receiptSha256,
    armArtifacts:{A:$pins[0].apps.A.artifact.artifact,B:$pins[0].apps.B.artifact.artifact},
    prefixLoaderMatch:true,dpkgStatusUnchanged:true,appProcessesStarted:0,compositorProcessesStarted:0}'   "$scratch/arms.json" > "$scratch/pass.json"
