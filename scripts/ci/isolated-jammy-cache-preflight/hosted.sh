#!/usr/bin/env bash
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${BURRATA_JAMMY_CACHE_PREFLIGHT_REVIEWED:-}" == 1 &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-populated-startup-held &&
   "${GITHUB_JOB:-}" == isolated-jammy-cache-preflight && "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ && "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" &&
   "${HELD_CACHE_PREFLIGHT_SHA:-}" == "$GITHUB_SHA" && "$(git rev-parse HEAD)" == "$GITHUB_SHA" &&
   "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == X64 ]]
probe="$(cd "$(dirname "$0")" && pwd)"
pins="$(dirname "$probe")/isolated-jammy-closure"
image=docker.io/library/ubuntu@sha256:b682e31336cc8e0a73ed91ab32b7a95e32591c5ff09994490a20accf9b3600f9
[[ "$(df -PB1 "$RUNNER_TEMP" | awk 'NR==2{print $4}')" -ge 4000000000 ]]
timeout --kill-after=10s 90s docker pull --platform linux/amd64 "$image"
[[ "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" == linux/amd64 ]]
name="burrata-jammy-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
[[ "$name" =~ ^burrata-jammy-[0-9]+-1$ ]]
if docker container inspect "$name" >/dev/null 2>&1; then exit 1; fi
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
timeout --kill-after=10s 240s docker run --rm --pull never --name "$name" --platform linux/amd64 \
  --read-only --cap-drop ALL --security-opt no-new-privileges --pids-limit 128 --memory 1g --cpus 2 \
  --tmpfs /tmp:rw,nosuid,nodev,size=32m --tmpfs /scratch:rw,nosuid,nodev,size=384m \
  --mount "type=bind,src=$pins,dst=/pins,readonly" \
  --mount "type=bind,src=$probe,dst=/probe,readonly" \
  --mount type=bind,src=/etc/ssl/certs/ca-certificates.crt,dst=/ubuntu-ca.crt,readonly \
  "$image" /bin/bash /probe/cache-preflight.sh
