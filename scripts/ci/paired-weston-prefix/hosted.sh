#!/usr/bin/env bash
set -Eeuo pipefail
stage=workflow-identity
trap 'code=$?; printf "ISOLATED_COMPOSITOR_HOST_FAILURE stage=%s exit=%s\n" "$stage" "$code" >&2; exit "$code"' ERR
[[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_REPOSITORY:-}" == anaxonda/burrata &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-weston-prefix-held &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_JOB:-}" == paired-weston-prefix && "${RUNNER_OS:-}" == Linux &&
   "${RUNNER_ARCH:-}" == X64 && "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ &&
   "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" && "${HELD_PREFIX_SHA:-}" == "$GITHUB_SHA" &&
   "$(git rev-parse HEAD)" == "$GITHUB_SHA" && -z "$(git status --porcelain --untracked-files=no)" ]]
here="$(cd "$(dirname "$0")" && pwd)"
ci="$(dirname "$here")"
smoke="$ci/isolated-compositor-smoke"
stage=payload-hashes
for dir in "$here" "$smoke" "$ci/isolated-jammy-closure" "$ci/startup-compositor-smoke"; do
  (cd "$dir" && sha256sum --strict -c PAYLOAD.SHA256)
done
stage=host-disk
[[ "$(df -PB1 "$RUNNER_TEMP" | awk 'NR==2{print $4}')" -ge 6000000000 ]]
docker_root=$(docker info --format '{{.DockerRootDir}}')
[[ -n "$docker_root" ]]
docker_free=$(sudo -n df -PB1 "$docker_root" | awk 'NR==2{print $4}')
[[ "$docker_free" -ge 6000000000 ]]

stage=host-source
scratch=$(mktemp -d -- "$RUNNER_TEMP/burrata-isolated-smoke.XXXXXXXX")
name=
cleanup() {
  local code=$?
  trap - EXIT
  if [[ -n "$name" ]] && docker container inspect "$name" >/dev/null 2>&1; then
    docker rm -f "$name" >/dev/null || code=1
  fi
  rm -rf -- "$scratch" || code=1
  exit "$code"
}
trap cleanup EXIT
commit=2e543aef219b3efc80ce23660fcce64cbcfaed41
curl --fail --silent --show-error --location --max-time 45 --max-filesize 5000000 \
  "https://codeload.github.com/wayland-mirror/weston/tar.gz/$commit" -o "$scratch/weston.tar.gz"
printf '%s  %s\n' 7d4537530ed131ae06cf693d81bdc8746ae5ef0b3e4c531dd2e8401bb897f62e \
  "$scratch/weston.tar.gz" | sha256sum -c -
mkdir "$scratch/src"
tar -xzf "$scratch/weston.tar.gz" -C "$scratch/src" --strip-components=1
export GIT_CEILING_DIRECTORIES="$scratch"
if git -C "$scratch/src" rev-parse --is-inside-work-tree >/dev/null 2>&1; then false; fi
for patch in "$ci/startup-compositor-smoke/weston-held-frame.patch" \
             "$ci/startup-compositor-smoke/smoke-observers.patch" \
             "$smoke/weston-screenshooter-header.held.patch" \
             "$smoke/weston-early-packet-diagnostic.held.patch" \
             "$smoke/weston-output-clock.held.patch" \
             "$here/weston-paired-clock.held.patch"; do
  git -C "$scratch/src" apply --check --whitespace=error "$patch"
  git -C "$scratch/src" apply --whitespace=error "$patch"
done

stage=verified-archive-acquisition
timeout --kill-after=10s 735s python3 -B "$smoke/acquire.py" \
  "$smoke/verified-origins.json" "$scratch/verified-cache"
chmod 0755 "$scratch/verified-cache"

stage=immutable-image
image=docker.io/library/ubuntu@sha256:b682e31336cc8e0a73ed91ab32b7a95e32591c5ff09994490a20accf9b3600f9
timeout --kill-after=10s 90s docker pull --platform linux/amd64 "$image"
[[ "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" == linux/amd64 ]]
candidate="burrata-paired-prefix-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
[[ "$candidate" =~ ^burrata-paired-prefix-[0-9]+-1$ ]]
if docker container inspect "$candidate" >/dev/null 2>&1; then false; fi
name="$candidate"
stage=isolated-prefix-container
export_dir="$scratch/export"
mkdir -m 0700 "$export_dir"
timeout --kill-after=15s 1920s docker run --rm --pull never --name "$name" --platform linux/amd64 \
  --security-opt no-new-privileges --pids-limit 256 --memory 3g --cpus 2 \
  --tmpfs /runtime:rw,nosuid,nodev,size=64m \
  --mount "type=bind,src=$ci/isolated-jammy-closure,dst=/pins,readonly" \
  --mount "type=bind,src=$ci/startup-compositor-smoke,dst=/original-smoke,readonly" \
  --mount "type=bind,src=$smoke,dst=/smoke,readonly" \
  --mount "type=bind,src=$here,dst=/paired,readonly" \
  --mount "type=bind,src=$export_dir,dst=/export" \
  --mount "type=bind,src=$scratch/verified-cache,dst=/verified-cache,readonly" \
  --mount "type=bind,src=$scratch/src,dst=/source,readonly" \
  --mount type=bind,src=/etc/ssl/certs/ca-certificates.crt,dst=/ubuntu-ca.crt,readonly \
  "$image" /bin/bash /paired/install-and-export.sh
stage=container-teardown
if docker container inspect "$name" >/dev/null 2>&1; then false; fi
docker info --format '{{.ServerVersion}}' >/dev/null
stage=bounded-prefix-publication
output="$RUNNER_TEMP/paired-weston-prefix"
[[ ! -e "$output" ]]
[[ $(find "$export_dir" -mindepth 1 -maxdepth 1 -type f | wc -l) == 2 ]]
for file in prefix.tar.gz prefix-receipt.json; do
  [[ -f "$export_dir/$file" && ! -L "$export_dir/$file" ]]
done
[[ $(stat -c %s "$export_dir/prefix.tar.gz") -le 33554432 ]]
[[ $(stat -c %s "$export_dir/prefix-receipt.json") -le 131072 ]]
mkdir -m 0700 "$output"
install -m 0600 "$export_dir/prefix.tar.gz" "$export_dir/prefix-receipt.json" "$output/"
(cd "$output" && sha256sum prefix.tar.gz prefix-receipt.json)
printf 'PASS isolated prefix container removed\n'
